use super::{codec::*, filter::Bitmap};
use flist_walker::entry::Entry;
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};

const ROWS: usize = 4096;
#[derive(Debug, Clone, Copy)]
pub enum Mode {
    Dict,
    Bitmap,
    Adaptive,
}

fn short(dst: &mut Vec<u8>, n: usize) {
    dst.extend_from_slice(&u16::try_from(n).unwrap().to_le_bytes());
}
fn read_short(src: &mut &[u8]) -> usize {
    u16::from_le_bytes(take(src, 2).try_into().unwrap()).into()
}

// Keep input order, including across parallel blocks, for score ties.
fn dictionary(paths: &[&[u8]]) -> Vec<u8> {
    let mut ids = HashMap::new();
    let (mut dirs, mut rows) = (Vec::new(), Vec::new());
    for p in paths {
        let end = p.iter().rposition(|&c| c == b'/').map_or(0, |i| i + 1);
        let (dir, name) = p.split_at(end);
        let next = ids.len();
        let id = *ids.entry(dir).or_insert_with(|| {
            short(&mut dirs, dir.len());
            dirs.extend_from_slice(dir);
            next
        });
        short(&mut rows, id);
        short(&mut rows, name.len());
        rows.extend_from_slice(name);
    }
    let mut dst = Vec::new();
    short(&mut dst, ids.len());
    dst.extend(dirs);
    dst.extend(rows);
    pack(&dst)
}

fn front(paths: &[&[u8]]) -> Vec<u8> {
    let mut dst = Vec::new();
    let mut prev: &[u8] = &[];
    for (i, &path) in paths.iter().enumerate() {
        let n = if i % 32 == 0 {
            0
        } else {
            prev.iter().zip(path).take_while(|(a, b)| a == b).count()
        };
        short(&mut dst, n);
        short(&mut dst, path.len() - n);
        dst.extend_from_slice(&path[n..]);
        prev = path;
    }
    pack(&dst)
}

pub struct Image {
    pub bytes: Vec<u8>,
    pub front_blocks: usize,
    pub layers: [usize; 3],
}

pub fn build(root: &Path, entries: &[Entry], mode: Mode, source: &[u8]) -> Image {
    let mut bytes = Sha256::digest(source).to_vec();
    let mut front_blocks = 0;
    let mut layers = [0; 3];
    for chunk in entries.chunks(ROWS) {
        let paths: Vec<_> = chunk
            .iter()
            .map(|e| e.path.strip_prefix(root).unwrap().as_os_str().as_bytes())
            .collect();
        let mut payload = dictionary(&paths);
        let mut use_front = false;
        if matches!(mode, Mode::Adaptive) {
            let alt = front(&paths);
            if alt.len() < payload.len() {
                payload = alt;
                front_blocks += 1;
                use_front = true;
            }
        }
        let mut mid = &payload[4..];
        layers[number(&mut mid).min(2)] += 1;
        put(&mut bytes, paths.len());
        bytes.push(use_front.into());
        let map = if matches!(mode, Mode::Dict) {
            Vec::new()
        } else {
            let mut bits = Bitmap::new(paths.len());
            for (i, p) in paths.iter().enumerate() {
                bits.add(i, std::str::from_utf8(p).unwrap());
            }
            pack(
                &bits
                    .0
                    .iter()
                    .flat_map(|n| n.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
        };
        for data in [map, payload] {
            put(&mut bytes, data.len());
            bytes.extend(data);
        }
    }
    Image {
        bytes,
        front_blocks,
        layers,
    }
}

struct Block<'a> {
    rows: usize,
    front: bool,
    bitmap: &'a [u8],
    paths: &'a [u8],
}

impl Block<'_> {
    fn entries(&self, root: &Path, q: &str) -> Vec<Entry> {
        let masks = if self.bitmap.is_empty() {
            vec![u64::MAX; self.rows.div_ceil(64)]
        } else {
            let bytes = unpack(self.bitmap);
            Bitmap(
                bytes
                    .chunks_exact(8)
                    .map(|w| u64::from_le_bytes(w.try_into().unwrap()))
                    .collect(),
            )
            .filter(q)
        };
        if masks.iter().all(|&x| x == 0) {
            return Vec::new();
        }
        let raw = unpack(self.paths);
        let mut src = raw.as_slice();
        let mut dirs = Vec::new();
        if !self.front {
            for _ in 0..read_short(&mut src) {
                let n = read_short(&mut src);
                dirs.push(take(&mut src, n));
            }
        }
        let mut buf = Vec::new();
        let mut out = Vec::new();
        for i in 0..self.rows {
            let key = read_short(&mut src);
            let size = read_short(&mut src);
            let suffix = take(&mut src, size);
            let keep = masks[i / 64] & (1 << (i % 64)) != 0;
            if self.front {
                buf.truncate(key);
            } else if keep {
                buf.clear();
                buf.extend_from_slice(dirs[key]);
            } else {
                continue;
            }
            buf.extend_from_slice(suffix);
            if keep {
                out.push(Entry::unknown(root.join(OsStr::from_bytes(&buf))));
            }
        }
        out
    }
}

// No external caches: the harness pins a digest of its own image before
// writing. Check it before trusting any lengths or invoking libcompression.
pub fn load(
    root: &Path,
    source: &[u8],
    bytes: &[u8],
    expected: &[u8; 32],
    q: &str,
) -> Option<Vec<Entry>> {
    if &<[u8; 32]>::from(Sha256::digest(bytes)) != expected
        || !bytes.starts_with(&Sha256::digest(source))
    {
        return None;
    }
    let mut src = &bytes[32..];
    let mut blocks = Vec::new();
    while !src.is_empty() {
        let rows = number(&mut src);
        let front = take(&mut src, 1)[0] != 0;
        let mut field = || {
            let n = number(&mut src);
            take(&mut src, n)
        };
        blocks.push(Block {
            rows,
            front,
            bitmap: field(),
            paths: field(),
        });
    }
    Some(
        blocks
            .par_iter()
            .map(|b| b.entries(root, q))
            .collect::<Vec<_>>()
            .into_iter()
            .flatten()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_front_rows_keep_predecessor_bytes_including_split_utf8() {
        let paths: Vec<_> = (0..70)
            .map(|i| format!("資料/{}-{i:03}.rs", if i % 2 == 0 { "あ" } else { "い" }))
            .collect();
        let refs: Vec<_> = paths.iter().map(String::as_bytes).collect();
        let mut map = Bitmap::new(paths.len());
        for (i, s) in paths.iter().enumerate() {
            map.add(i, s);
        }
        let block = Block {
            rows: paths.len(),
            front: true,
            bitmap: &pack(
                &map.0
                    .iter()
                    .flat_map(|n| n.to_le_bytes())
                    .collect::<Vec<_>>(),
            ),
            paths: &front(&refs),
        };
        let root = Path::new("/test");
        let got = block.entries(root, "9");
        let want: Vec<_> = paths
            .iter()
            .filter(|s| s.contains('9'))
            .map(|s| Entry::unknown(root.join(s)))
            .collect();
        assert_eq!(got, want);
    }
}

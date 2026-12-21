//! Experimental read paths for a share with no reliable per-file generation.
//! The deliberately mismatched FWLIST08 tag keeps trial images out of production reads.
//! Here a test-only image in a temporary profile carries a full content digest.
use super::*;
use crate::indexer::{apply_filelist_hierarchy_overrides, filelist_reader::probe_text};
use anyhow::{ensure, Context, Result};
use std::io::{self, Cursor, SeekFrom};
use std::time::SystemTime;

mod measure;
mod tests;

fn fixture(dirs: usize) -> String {
    fixture_with_prefix(dirs, "")
}

fn fixture_with_prefix(dirs: usize, prefix: &str) -> String {
    let mut body = String::with_capacity(dirs * 32000);
    for d in 0..dirs {
        let rows = server_probe::rows(d, 999, d % 100 == 0);
        if prefix.is_empty() {
            body.push_str(&rows);
        } else {
            for row in rows.split_inclusive('\n') {
                body.push_str(prefix);
                body.push_str(row);
            }
        }
    }
    let hash: String = Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("#@FlistWalker AutoUpdate=true\n#@FlistWalker UpdateInterval=24h\n#@FlistWalker BodySHA256={hash}\n{body}")
}

// Model an image produced at creation or after a complete, verified peer read.
// Never write to the application's profile or take the header hash on faith.
fn seed(list: &Path, bytes: &[u8]) -> Result<()> {
    ensure!(TEST_DIR.with(|d| d.borrow().is_some()) && NO_VERSION.get());
    ensure!((MIN..=MAX).contains(&bytes.len()));
    let (path, key) = slot(list).context("no test slot")?;
    let image = build(list, key, bytes, &|| false, None)
        .map_err(|reason| anyhow::anyhow!("not cacheable: {reason:?}"))?;
    let image = image
        .finish(Stamp::Generation(Sha256::digest(bytes).into()), &|| false)
        .unwrap();
    prepare_store(&path).context("no test cache directory")?;
    store_image(&path, &image, &|| false).context("cannot save test image")
}

#[derive(Debug, PartialEq)]
struct Observation {
    len: usize,
    modified: SystemTime,
    id: (u64, u64),
}

impl Observation {
    fn of(file: &fs::File) -> Result<Self> {
        let meta = file.metadata()?;
        let len = usize::try_from(meta.len())?;
        ensure!(meta.is_file() && len <= MAX, "outside probe budget");
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(windows)]
        let id = {
            let (volume, index) =
                crate::ui_model::windows_file_identity(file).context("no identity")?;
            (volume.into(), index)
        };
        Ok(Self {
            len,
            modified: meta.modified()?,
            id,
        })
    }
}

struct Source<'a> {
    path: &'a Path,
    file: fs::File,
    before: Observation,
    bytes: usize,
    // Idealized content identifier from an independent authority, before/after decode.
    proof: [Option<[u8; 32]>; 2],
    on_read: Option<Box<dyn FnMut(usize) -> io::Result<()> + 'a>>,
}

impl<'a> Source<'a> {
    fn open(path: &'a Path) -> Result<Self> {
        let file = fs::File::open(path)?;
        Ok(Self {
            path,
            before: Observation::of(&file)?,
            file,
            bytes: 0,
            proof: [None; 2],
            on_read: None,
        })
    }

    fn snapshot(
        &mut self,
        hash: bool,
        cancel: &(impl Fn() -> bool + Sync),
    ) -> Result<(Vec<u8>, [u8; 32])> {
        let mut digest = Sha256::new();
        ensure!(!cancel(), "canceled");
        let mut data = vec![0; self.before.len];
        for chunk in data.chunks_mut(CHUNK) {
            ensure!(!cancel(), "canceled");
            self.read_exact(chunk)?;
            if hash {
                digest.update(&*chunk);
            }
        }
        ensure!(self.read(&mut [0])? == 0, "source grew");
        Ok((data, digest.finalize().into()))
    }

    fn digest_only(&mut self, cancel: &impl Fn() -> bool) -> Result<[u8; 32]> {
        let mut digest = Sha256::new();
        let mut scratch = [0; CHUNK];
        let mut left = self.before.len;
        while left > 0 {
            ensure!(!cancel(), "canceled");
            let chunk = &mut scratch[..left.min(CHUNK)];
            self.read_exact(chunk)?;
            digest.update(&*chunk);
            left -= chunk.len();
        }
        ensure!(self.read(&mut [0])? == 0, "source grew");
        Ok(digest.finalize().into())
    }
}

impl Read for Source<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        self.bytes += n;
        if let Some(hook) = &mut self.on_read {
            hook(self.bytes)?;
        }
        Ok(n)
    }
}

impl Seek for Source<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Buffered,
    Serial,
    Streaming,
    Overlap,
    StreamingOverlap,
    Directory,
    Proof,
}

struct Output {
    paths: Vec<PathBuf>,
    total: usize,
    reused: bool,
}

fn probe(
    source: &mut Source<'_>,
    mode: Mode,
    query: Option<&str>,
    cancel: &(impl Fn() -> bool + Sync),
) -> Result<Output> {
    let list = source.path;
    let root = list.parent().unwrap();
    ensure!(!cancel(), "canceled");
    CACHE_BYTES.set(0);
    let (mut paths, projected, reused) = if mode == Mode::Text {
        (probe_text(&mut *source, list, root, cancel)?, None, false)
    } else {
        let (text, hit) = candidate(source, mode, query, cancel)?;
        ensure!(!cancel(), "canceled");
        match hit {
            Some(hit) => {
                drop(text);
                let mut paths = Vec::with_capacity(hit.row_count());
                for path in hit.paths(root) {
                    ensure!(!cancel(), "canceled");
                    paths.push(path);
                }
                (paths, hit.projected_total, true)
            }
            None => (
                probe_text(Cursor::new(text), list, root, cancel)?,
                None,
                false,
            ),
        }
    };
    if projected.is_none() {
        apply_filelist_hierarchy_overrides(list, root, &mut paths, true, true, cancel)?;
    }
    // A different handle/name, length or mtime is grounds for rejecting a race.
    // Equal metadata is *never* the authority for reuse.
    ensure!(
        !cancel() && Observation::of(&fs::File::open(list)?)? == source.before && !cancel(),
        "source changed or canceled"
    );
    Ok(Output {
        total: projected.unwrap_or(paths.len()),
        paths,
        reused,
    })
}

fn candidate(
    source: &mut Source<'_>,
    mode: Mode,
    query: Option<&str>,
    cancel: &(impl Fn() -> bool + Sync),
) -> Result<(Vec<u8>, Option<Hit>)> {
    let size = source.before.len;
    let cached = (mode != Mode::Buffered)
        .then(|| Cache::read_index(source.path, size, cancel))
        .flatten();
    let Some(index) = cached else {
        return Ok((source.snapshot(false, cancel)?.0, None));
    };
    let expected = match index.stamp {
        Stamp::Generation(v) | Stamp::Content(v) => v,
    };
    if matches!(mode, Mode::Streaming | Mode::StreamingOverlap) {
        let hit = if mode == Mode::StreamingOverlap {
            overlap(source, index, query, false, cancel)?.1
        } else if source.digest_only(cancel)? == expected {
            index.decode(size, query, cancel)
        } else {
            None
        };
        if hit.is_some() {
            return Ok((Vec::new(), hit));
        }
        ensure!(!cancel(), "canceled");
        source.rewind()?;
        return Ok((source.snapshot(false, cancel)?.0, None));
    }
    if mode == Mode::Proof && source.proof[0] == Some(expected) {
        if let Some(hit) = index.decode(size, query, cancel) {
            if source.proof[1] == Some(expected) {
                return Ok((Vec::new(), Some(hit)));
            }
        }
        return Ok((source.snapshot(false, cancel)?.0, None));
    }
    if mode == Mode::Overlap {
        return overlap(source, index, query, true, cancel);
    }
    let (data, digest) = source.snapshot(true, cancel)?;
    let hit = if expected != digest {
        None
    } else if mode == Mode::Directory {
        select_from_text(index, &data, query, cancel)
    } else {
        index.decode(size, query, cancel)
    };
    Ok((data, hit))
}

// One speculative decoder owns the local handle and cannot publish.
// On remote failure stop it and join before propagating any error.
fn overlap(
    source: &mut Source<'_>,
    index: Cache,
    query: Option<&str>,
    retain: bool,
    cancel: &(impl Fn() -> bool + Sync),
) -> Result<(Vec<u8>, Option<Hit>)> {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let size = source.before.len;
    let expected = match index.stamp {
        Stamp::Generation(v) | Stamp::Content(v) => v,
    };
    let stop = AtomicBool::new(false);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let canceled = || stop.load(Relaxed) || cancel() || std::time::Instant::now() >= deadline;
    std::thread::scope(|s| {
        let task = std::thread::Builder::new()
            .name("share-probe-decode".into())
            .spawn_scoped(s, || {
                (index.decode(size, query, &canceled), CACHE_BYTES.get())
            })?;
        let snapshot = if retain {
            source.snapshot(true, cancel)
        } else {
            source.digest_only(cancel).map(|hash| (Vec::new(), hash))
        };
        if !matches!(&snapshot, Ok((_, digest)) if *digest == expected) {
            stop.store(true, Relaxed);
        }
        let (hit, bytes) = task
            .join()
            .map_err(|_| anyhow::anyhow!("share decoder failed"))?;
        CACHE_BYTES.set(CACHE_BYTES.get() + bytes);
        let (data, digest) = snapshot?;
        Ok((data, hit.filter(|_| digest == expected)))
    })
}

// We just paid for all the source bytes. Can we skip reading *and* decoding
// the local path frames, and apply only the verified index to that buffer?
fn select_from_text(
    mut index: Cache,
    data: &[u8],
    query: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> Option<Hit> {
    index.payload?;
    let (mut hit, frames, _) = index.parse(data.len(), ReadMode::Rows(query), cancel)?;
    let body = data.get(index.prefix.len()..)?;
    for frame in frames {
        if cancel() {
            return None;
        }
        let input = body.get(frame.raw_start..frame.raw_start + frame.block.len)?;
        let mut rows = input.strip_suffix(b"\n")?.split(|&b| b == b'\n');
        let mut part = frame.block.prepare();
        for i in 0..frame.block.count {
            frame
                .block
                .select(&mut part, hit.portable, i, rows.next()?, 0)?;
        }
        if rows.next().is_some() {
            return None;
        }
        frame.block.compact_selection(&mut part);
        hit.append_block(part, ReadMode::Rows(query));
    }
    Some(hit)
}

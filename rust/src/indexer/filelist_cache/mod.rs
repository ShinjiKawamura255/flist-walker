//! A disposable, private accelerator for canonical writer output. Never
//! discover FileLists through cache files or publish a partially decoded hit.
mod codec;
mod paths;
mod version;

use crate::path_bitmap::{Bitmap, BLOCK};
use codec::{number, pack, put, take, unpack};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAGIC: &[u8] = b"FWLIST04";
const MANAGED: &[u8] = b"FWLIST05";
const MIN: usize = 256 * 1024;
const MAX: usize = 64 * 1024 * 1024;
const MAX_ROWS: usize = 1_200_000;
const CHUNK: usize = 64 * 1024;
const BLOCK_BYTES: usize = 40 * 1024;

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub(super) static NO_VERSION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static SOURCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn with_test_dir(path: &Path, f: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_DIR.set(None);
            NO_VERSION.set(false);
        }
    }
    let _reset = Reset;
    TEST_DIR.set(Some(path.to_owned()));
    f();
}

#[cfg(test)]
pub(super) fn location(list: &Path) -> Option<PathBuf> {
    slot(list).map(|(path, _)| path)
}

fn slot(list: &Path) -> Option<(PathBuf, [u8; 32])> {
    #[cfg(test)]
    let dir = TEST_DIR.with(|d| d.borrow().clone())?;
    #[cfg(not(test))]
    let dir = crate::runtime_config::settings_base_dir()?.join("filelist-cache");
    if !dir.is_absolute() {
        return None;
    }
    let canonical = list.canonicalize().ok()?;
    // Self-reference detection depends on the list's own spelling.
    if canonical.file_name() != list.file_name() {
        return None;
    }
    let key = Sha256::digest(canonical.as_os_str().as_encoded_bytes());
    // Fixed slots bound disk use without directory scans or a cleanup task.
    Some((dir.join(format!("{:02x}.bin", key[0] % 8)), key.into()))
}

fn private(dir: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or memory preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return false;
        }
    }
    true
}

fn checksum(bytes: &[u8], cancel: &impl Fn() -> bool) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    for part in bytes.chunks(CHUNK) {
        if cancel() {
            return None;
        }
        hash.update(part);
    }
    Some(hash.finalize().into())
}

fn encode(list: &Path, key: [u8; 32], text: &[u8], cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    let prefix = super::auto::metadata_len(text);
    if prefix > 4096 {
        return None;
    }
    let mut bytes = if prefix == 0 { MAGIC } else { MANAGED }.to_vec();
    put(&mut bytes, text.len());
    bytes.extend(key);
    let stamp = bytes.len();
    bytes.extend([0; 32]);
    // The writer deduplicates entries, but an embedded newline in a Unix
    // filename could still produce duplicate logical lines.
    let mut seen = std::collections::HashSet::new();
    if prefix > 0 {
        if !super::auto::cacheable(text) {
            return None;
        }
        put(&mut bytes, prefix);
        bytes.extend(&text[..prefix]);
    }
    let nested_flag = bytes.len();
    bytes.push(0);
    let mut rest = &text[prefix..];
    let mut rows = Vec::with_capacity(BLOCK);
    while !rest.is_empty() {
        if cancel() {
            return None;
        }
        rows.clear();
        let mut len = 0;
        while !rest.is_empty() && rows.len() < BLOCK {
            let end = rest[..rest.len().min(4097)]
                .iter()
                .position(|&b| b == b'\n')?;
            if len + end + 1 > BLOCK_BYTES {
                break;
            }
            let line = std::str::from_utf8(&rest[..end]).ok()?;
            if !paths::plain(line) || !seen.insert(line) || seen.len() > MAX_ROWS {
                return None;
            }
            if matches!(
                line.rsplit(std::path::MAIN_SEPARATOR).next(),
                Some("FileList.txt" | "filelist.txt")
            ) && list.file_name()? != line
            {
                bytes[nested_flag] = 1;
            }
            rows.push(line);
            len += end + 1;
            rest = &rest[end + 1..];
        }
        let mut bits = Bitmap::new(rows.len());
        for (i, line) in rows.iter().enumerate() {
            bits.add(i, line.as_bytes());
        }
        put(&mut bytes, rows.len());
        put(&mut bytes, len);
        let (front, packed) = paths::encode(&rows);
        bytes.push(front.into());
        bytes.extend(pack(&bits.encode()));
        bytes.extend(packed);
        if bytes.len() + 32 >= text.len() {
            return None;
        }
    }
    // Hashing the planned bytes alone would risk binding stale content to
    // a newer file if an editor saved between the root commit and publish.
    let (mut source, before) = version::open(list, text.len())?;
    let mut buf = [0; CHUNK];
    for part in text.chunks(CHUNK) {
        if cancel() {
            return None;
        }
        #[cfg(test)]
        SOURCE_READS.set(SOURCE_READS.get() + 1);
        source.read_exact(&mut buf[..part.len()]).ok()?;
        if &buf[..part.len()] != part {
            return None;
        }
    }
    drop(source);
    if version::observe(list, text.len())? != before {
        return None;
    }
    bytes[stamp..stamp + 32].copy_from_slice(&before);
    bytes.extend(checksum(&bytes, cancel)?);
    Some(bytes)
}

pub(super) fn can_publish(list: &Path, len: usize) -> bool {
    (MIN..=MAX).contains(&len) && version::observe(list, len).is_some()
}

pub(super) fn publish(list: &Path, text: &[u8], cancel: &impl Fn() -> bool) -> Option<()> {
    if !(MIN..=MAX).contains(&text.len()) || cancel() {
        return None;
    }
    let (path, key) = slot(list)?;
    let bytes = encode(list, key, text, cancel)?;
    let dir = path.parent()?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir).ok()?;
    if !private(dir) || cancel() {
        return None;
    }
    crate::fs_atomic::write_bytes_atomic(&path, &bytes).ok()
}

// A single compact allocation, rather than keeping an extra PathBuf for
// every entry while streaming to the GUI. Ranges are checked UTF-8 lines.
pub(super) struct Hit {
    text: String,
    ranges: Vec<std::ops::Range<u32>>,
    pub(super) projected_total: Option<usize>,
}
impl Hit {
    pub(super) fn paths<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.ranges.iter().map(move |r| {
            let relative = &self.text[r.start as usize..r.end as usize];
            let mut path = PathBuf::with_capacity(root.as_os_str().len() + 1 + relative.len());
            path.push(root);
            path.push(relative);
            path
        })
    }
}

fn read(path: &Path, len: usize, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    let mut file = fs::File::open(path).ok()?;
    #[cfg(test)]
    if path.extension() != Some(std::ffi::OsStr::new("bin")) {
        SOURCE_READS.set(SOURCE_READS.get() + 1);
    }
    let mut data = Vec::with_capacity(len);
    let mut buf = [0; CHUNK];
    loop {
        if cancel() {
            return None;
        }
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            return (data.len() == len).then_some(data);
        }
        if n > len - data.len() {
            return None;
        }
        data.extend_from_slice(&buf[..n]);
    }
}

fn decode(
    mut src: &[u8],
    size: usize,
    query: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> Option<Hit> {
    // Never project a list before its nested overrides have been applied.
    let query = match take(&mut src, 1)? {
        [0] => query,
        [1] => None,
        _ => return None,
    };
    let mut text = String::with_capacity(if query.is_some() { 0 } else { size });
    let mut ranges = Vec::new();
    let mut total = 0;
    let mut offset = 0usize;
    while !src.is_empty() {
        if cancel() {
            return None;
        }
        let n = number(&mut src)?;
        if !(1..=BLOCK).contains(&n) || total + n > MAX_ROWS {
            return None;
        }
        let block_len = number(&mut src)?;
        if block_len > BLOCK_BYTES || block_len < n * 2 || offset + block_len > size {
            return None;
        }
        let front = match take(&mut src, 1)? {
            [0] => false,
            [1] => true,
            _ => return None,
        };
        let masks = if let Some(q) = query {
            let bits = unpack(&mut src)?;
            Bitmap::decode(&bits, n)?.masks(q).collect::<Vec<_>>()
        } else {
            codec::skip(&mut src)?;
            vec![u64::MAX; n.div_ceil(64)]
        };
        if masks.iter().all(|&word| word == 0) {
            codec::skip(&mut src)?;
            total += n;
            offset += block_len;
            continue;
        }
        let start = offset;
        paths::decode(&unpack(&mut src)?, n, front, |i, path| {
            offset += path.len() + 1;
            if offset - start > block_len {
                return None;
            }
            if masks[i / 64] & (1 << (i % 64)) != 0 {
                let path = std::str::from_utf8(path).ok()?;
                if !paths::safe_relative(path) {
                    return None;
                }
                let begin = text.len();
                text.push_str(path);
                ranges.push(begin as u32..text.len() as u32);
            }
            Some(())
        })?;
        if offset - start != block_len {
            return None;
        }
        total += n;
    }
    if offset != size || cancel() {
        return None;
    }
    Some(Hit {
        text,
        ranges,
        projected_total: query.map(|_| total),
    })
}

fn checked_bytes(
    list: &Path,
    size: usize,
    cancel: &impl Fn() -> bool,
) -> Option<(Vec<u8>, usize, usize, [u8; 32])> {
    if !(MIN..=MAX).contains(&size) {
        return None;
    }
    let (path, key) = slot(list)?;
    if !private(path.parent()?) {
        return None;
    }
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() >= size as u64 {
        return None;
    }
    let bytes = read(&path, meta.len() as usize, cancel)?;
    let (body, tag) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
    let mut src = body;
    let magic = take(&mut src, MAGIC.len())?;
    if (magic != MAGIC && magic != MANAGED)
        || number(&mut src)? != size
        || take(&mut src, 32)? != key
        || checksum(body, cancel)? != tag
    {
        return None;
    }
    let expected: [u8; 32] = take(&mut src, 32)?.try_into().ok()?;
    if expected != version::observe(list, size)? {
        return None;
    }
    let prefix = if magic == MANAGED {
        number(&mut src)?
    } else {
        0
    };
    if prefix > 4096 || prefix > size {
        return None;
    }
    let start = body.len() - src.len();
    take(&mut src, prefix)?;
    Some((bytes, start, prefix, expected))
}

pub(super) fn header(list: &Path, size: usize, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    let (bytes, start, prefix, _) = checked_bytes(list, size, cancel)?;
    Some(bytes[start..start + prefix].to_vec())
}

fn try_load(list: &Path, root: &Path, q: Option<&str>, cancel: &impl Fn() -> bool) -> Option<Hit> {
    if list.parent() != Some(root) {
        return None;
    }
    let size = usize::try_from(fs::metadata(list).ok()?.len()).ok()?;
    let (bytes, start, prefix, expected) = checked_bytes(list, size, cancel)?;
    let hit = decode(
        &bytes[start + prefix..bytes.len() - 32],
        size - prefix,
        q.filter(|q| crate::path_bitmap::supported(q)),
        cancel,
    )?;
    // Reopen by name to also detect an atomic replacement during decoding.
    (expected == version::observe(list, size)?).then_some(hit)
}

pub(super) fn load(
    list: &Path,
    root: &Path,
    q: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Option<Hit>> {
    let hit = try_load(list, root, q, cancel);
    if cancel() {
        anyhow::bail!("superseded");
    }
    Ok(hit)
}

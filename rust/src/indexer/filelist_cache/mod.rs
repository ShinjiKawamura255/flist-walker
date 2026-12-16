//! A disposable, private accelerator for canonical writer output. Never
//! discover FileLists through cache files or publish a partially decoded hit.
mod codec;
mod paths;
mod reader;
mod version;

use crate::japanese_bitmap::JapaneseBitmap;
use crate::path_bitmap::{Bitmap, BLOCK};
use codec::{number, pack, put, take, unpack};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const INDEXED: &[u8] = b"FWLIST06";
const MAGIC: &[u8] = b"FWLIST04";
const MANAGED: &[u8] = b"FWLIST05";
const MIN: usize = 256 * 1024;
pub(super) const MAX: usize = 128 * 1024 * 1024;
pub(super) const MAX_ROWS: usize = 3_000_000;
const CHUNK: usize = 64 * 1024;
const BLOCK_BYTES: usize = 40 * 1024;

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub(super) static NO_VERSION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static CACHE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SOURCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::indexer) static REUSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn with_test_dir<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_DIR.set(None);
            NO_VERSION.set(false);
        }
    }
    let _reset = Reset;
    TEST_DIR.set(Some(path.to_owned()));
    f()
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

fn block_limit(body_len: usize) -> usize {
    1 + MAX_ROWS / BLOCK + body_len / (BLOCK_BYTES - 4097)
}

struct Span {
    start: usize,
    len: usize,
    count: usize,
    index: std::ops::Range<usize>,
    packed: std::ops::Range<usize>,
}

#[derive(Default)]
pub(super) struct Reuse {
    index: Vec<u8>,
    data: Vec<u8>,
    spans: std::collections::VecDeque<Span>,
}

pub(super) fn prepare_reuse(
    list: &Path,
    original: &[u8],
    changes: &super::auto::refresh::Changes,
    cancel: &impl Fn() -> bool,
) -> Option<Reuse> {
    reader::Cache::open(list, original.len(), cancel)?.reuse(original, changes, cancel)
}

struct Image {
    bytes: Vec<u8>,
    frames: Vec<u8>,
    stamp: usize,
}

fn build(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Option<Image> {
    let prefix = super::auto::metadata_len(text);
    if prefix > 4096 {
        return None;
    }
    // FWLIST06: header + block directory + directory digest, then independently
    // hashed path frames in FileList order. No absolute seek offsets on disk.
    let mut bytes = INDEXED.to_vec();
    put(&mut bytes, 0);
    let mut frames = Vec::new();
    put(&mut bytes, text.len());
    bytes.extend(key);
    let stamp = bytes.len();
    bytes.extend([0; 32]);
    // The writer deduplicates entries, but an embedded newline in a Unix
    // filename could still produce duplicate logical lines.
    // A completed full enumeration has already checked uniqueness per directory.
    // Manual creation and peer imports still validate all rows.
    let mut seen = reuse.is_none().then(std::collections::HashSet::new);
    let mut reuse = reuse.unwrap_or_default();
    let mut count = 0;
    put(&mut bytes, prefix);
    if prefix > 0 {
        if !super::auto::cacheable(text) {
            return None;
        }
        bytes.extend(&text[..prefix]);
    }
    let nested_flag = bytes.len();
    bytes.push(0);
    let mut rest = &text[prefix..];
    let mut rows = Vec::with_capacity(BLOCK);
    let mut remaining = block_limit(rest.len());
    while !rest.is_empty() {
        if cancel() {
            return None;
        }
        if remaining == 0 {
            // Repeated tiny edits can fragment blocks. Compact via a full build.
            return if seen.is_none() {
                build(list, key, text, cancel, None)
            } else {
                None
            };
        }
        remaining -= 1;
        let pos = text.len() - prefix - rest.len();
        let next = reuse
            .spans
            .front()
            .map_or(rest.len(), |s| s.start.saturating_sub(pos));
        if next == 0 {
            let span = reuse.spans.pop_front()?;
            if span.start != pos {
                return None;
            }
            bytes.extend_from_slice(&reuse.index[span.index]);
            frames.extend_from_slice(&reuse.data[span.packed]);
            count += span.count;
            if count > MAX_ROWS || bytes.len() + 32 + frames.len() >= text.len() {
                return None;
            }
            rest = rest.get(span.len..)?;
            #[cfg(test)]
            REUSED.set(REUSED.get() + 1);
            continue;
        }
        rows.clear();
        let mut len = 0;
        while !rest.is_empty() && rows.len() < BLOCK && len < next {
            let end = rest[..rest.len().min(4097)]
                .iter()
                .position(|&b| b == b'\n')?;
            if len + end + 1 > BLOCK_BYTES {
                break;
            }
            let line = std::str::from_utf8(&rest[..end]).ok()?;
            count += 1;
            if !paths::plain(line)
                || seen.as_mut().is_some_and(|set| !set.insert(line))
                || count > MAX_ROWS
            {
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
        let mut japanese = None;
        for (i, line) in rows.iter().enumerate() {
            bits.add(i, line.as_bytes());
            if !line.is_ascii() {
                japanese
                    .get_or_insert_with(|| JapaneseBitmap::new(rows.len()))
                    .add(i, line);
            }
        }
        put(&mut bytes, rows.len());
        put(&mut bytes, len);
        let (front, packed) = paths::encode(&rows);
        bytes.push(front.into());
        bytes.extend(pack(&bits.encode()));
        if let Some(map) = japanese.filter(|m| m.summary.iter().any(|&b| b != 0)) {
            bytes.push(1);
            bytes.extend(map.summary);
            bytes.extend(pack(&map.planes));
        } else {
            bytes.push(0);
        }
        put(&mut bytes, packed.len());
        bytes.extend(Sha256::digest(&packed));
        frames.extend(packed);
        if bytes.len() + 32 + frames.len() >= text.len() {
            return None;
        }
    }
    Some(Image {
        bytes,
        frames,
        stamp,
    })
}

fn encode(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Option<Vec<u8>> {
    let image = build(list, key, text, cancel, reuse)?;
    seal(list, text, image, cancel)
}

fn seal(list: &Path, text: &[u8], image: Image, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    let Image {
        mut bytes,
        frames,
        stamp,
    } = image;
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
    let index_len = u32::try_from(bytes.len()).ok()?;
    bytes[8..12].copy_from_slice(&index_len.to_le_bytes());
    bytes.extend(checksum(&bytes, cancel)?);
    bytes.reserve_exact(frames.len());
    for chunk in frames.chunks(CHUNK) {
        if cancel() {
            return None;
        }
        bytes.extend_from_slice(chunk);
    }
    Some(bytes)
}

pub(super) fn can_publish(list: &Path, len: usize) -> bool {
    (MIN..=MAX).contains(&len) && version::observe(list, len).is_some()
}

pub(super) fn publish(list: &Path, text: &[u8], cancel: &impl Fn() -> bool) -> Option<()> {
    publish_with(list, text, cancel, None)
}

pub(super) fn publish_with(
    list: &Path,
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Option<()> {
    if !(MIN..=MAX).contains(&text.len()) || cancel() {
        return None;
    }
    if reuse.is_some() {
        #[cfg(target_os = "linux")]
        version::wait_after_replace(list, cancel);
        if cancel() || !can_publish(list, text.len()) {
            return None;
        }
    }
    let (path, key) = slot(list)?;
    let bytes = encode(list, key, text, cancel, reuse)?;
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

pub(super) fn header(list: &Path, size: usize, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    reader::Cache::open(list, size, cancel)?.header(list, size)
}

fn try_load(list: &Path, root: &Path, q: Option<&str>, cancel: &impl Fn() -> bool) -> Option<Hit> {
    if list.parent() != Some(root) {
        return None;
    }
    let size = usize::try_from(fs::metadata(list).ok()?.len()).ok()?;
    let cache = reader::Cache::open(list, size, cancel)?;
    let expected = cache.expected;
    let hit = cache.decode(size, q, cancel)?;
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

#[cfg(test)]
pub(in crate::indexer) mod server_probe;

#[cfg(test)]
#[test]
fn tc_241_cache_scale() {
    assert!(std::hint::black_box(MAX_ROWS) >= 3_000_000);
    assert!(std::hint::black_box(MAX) >= 128 * 1024 * 1024);
}

//! A disposable, private accelerator for canonical writer output. Never
//! discover FileLists through cache files or publish a partially decoded hit.
mod codec;
mod encoder;
mod paths;
mod reader;
mod version;

use crate::path_bitmap::BLOCK;
use encoder::{build, Image};
pub(super) use paths::safe_relative;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

// The even versions use a filesystem generation, the odd ones a full
// content digest (FWLIST05 predates this convention).
const INDEXED: &[u8; 8] = b"FWLIST08";
const CONTENT: &[u8; 8] = b"FWLIST09";
const INLINE_INDEXED: &[u8; 8] = b"FWLIST06";
const INLINE_CONTENT: &[u8; 8] = b"FWLIST07";

// Bound each section before allocation, independently of compression ratio.
// 128 MiB + at most 7 extra bytes per path, and 18 + 8 bitmap bytes
// per row rounded to 64-row groups, plus block and checksum overhead.
const MAX_DIRECTORY: usize = 1024 * 1024;
const MAX_PATHS: usize = 160 * 1024 * 1024;
const MAX_ASCII: usize = 64 * 1024 * 1024;
const MAX_JAPANESE: usize = 32 * 1024 * 1024;
const MAX_IMAGE: usize = MAX_DIRECTORY + MAX_PATHS + MAX_ASCII + MAX_JAPANESE;
const SECTION_HEADER: usize = 4 + 2 * (4 + 32);
const MAGIC: &[u8] = b"FWLIST04";
const MANAGED: &[u8] = b"FWLIST05";

// Keep the on-disk tag and its meaning together. Only a generation can
// authorize a zero-byte read, including when inspecting shared settings.
#[derive(Clone, Copy)]
enum Stamp {
    Generation([u8; 32]),
    Content([u8; 32]),
}

const MIN: usize = 256 * 1024;
pub(super) const MAX: usize = 128 * 1024 * 1024;
pub(super) const MAX_ROWS: usize = 3_000_000;
const CHUNK: usize = 64 * 1024;
const BLOCK_BYTES: usize = 40 * 1024;

// Directory flags. Older readers reject unknown values and parse the original.
const NESTED: u8 = 1;
const LOGICAL_ROWS: u8 = 2;

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub(super) static NO_VERSION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static SLOT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CACHE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SCANNED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SOURCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(in crate::indexer) static REUSED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
// Independently locate the three section boundaries in test images.
#[cfg(test)]
pub(super) fn test_sections(image: &[u8]) -> [std::ops::Range<usize>; 3] {
    let field =
        |start: usize| u32::from_le_bytes(image[start..start + 4].try_into().unwrap()) as usize;
    let paths = field(8) + 32;
    let ascii = paths + field(80);
    let japanese = ascii + field(84);
    let end = japanese + field(120);
    assert_eq!(end, image.len());
    [paths..ascii, ascii..japanese, japanese..end]
}

#[cfg(test)]
pub(crate) fn test_cached_paths(list: &Path, root: &Path) -> Vec<PathBuf> {
    load(list, root, None, &|| false)
        .unwrap()
        .expect("expected cache hit")
        .paths(root)
        .collect()
}

#[cfg(test)]
pub(crate) fn worker_test_cache() -> impl FnOnce() {
    let dir = TEST_DIR.with(|d| d.borrow().clone());
    move || TEST_DIR.set(dir)
}

#[cfg(test)]
pub(crate) fn with_test_dir<T>(path: &Path, f: impl FnOnce() -> T) -> T {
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
    #[cfg(test)]
    SLOT_LOOKUPS.set(SLOT_LOOKUPS.get() + 1);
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

pub(super) fn matches_content(text: &[u8], digest: [u8; 32], cancel: &impl Fn() -> bool) -> bool {
    checksum(text, cancel) == Some(digest)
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
    ascii: std::ops::Range<usize>,
    japanese: std::ops::Range<usize>,
}

#[derive(Default)]
pub(super) struct Reuse {
    index: Vec<u8>,
    data: Vec<u8>,
    ascii: Vec<u8>,
    japanese: Vec<u8>,
    spans: std::collections::VecDeque<Span>,
}

pub(super) fn prepare_reuse(
    list: &Path,
    original: &[u8],
    changes: &super::auto::refresh::Changes,
    cancel: &impl Fn() -> bool,
) -> Option<Reuse> {
    reader::Cache::read_index(list, original.len(), cancel)?.reuse(list, original, changes, cancel)
}

fn seal(list: &Path, text: &[u8], image: Image, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    // Hashing the planned bytes alone would risk binding stale content to
    // a newer file if an editor saved between the root commit and publish.
    let (mut source, before) = version::open(list, text.len())?;
    let mut remaining = text;
    scan(&mut source, text.len(), cancel, |chunk| {
        remaining = remaining.strip_prefix(chunk)?;
        Some(())
    })?;
    if version::open(list, text.len())?.1 != before {
        return None;
    }
    let stamp = match before {
        version::Observation::Generation(value) => Stamp::Generation(value),
        version::Observation::Identity(_) => Stamp::Content(checksum(text, cancel)?),
    };
    image.finish(stamp, cancel)
}

// Bounded even when a writer grows the list. Check EOF before accepting a pass.
fn scan(
    file: &mut fs::File,
    mut left: usize,
    cancel: &impl Fn() -> bool,
    mut consume: impl FnMut(&[u8]) -> Option<()>,
) -> Option<()> {
    #[cfg(test)]
    SOURCE_READS.set(SOURCE_READS.get() + 1);
    let mut buf = [0; CHUNK];
    while left != 0 {
        if cancel() {
            return None;
        }
        let chunk = &mut buf[..left.min(CHUNK)];
        file.read_exact(chunk).ok()?;
        #[cfg(test)]
        SCANNED_BYTES.set(SCANNED_BYTES.get() + chunk.len());
        consume(chunk)?;
        left -= chunk.len();
    }
    (!cancel() && file.read(&mut [0]).ok()? == 0).then_some(())
}

#[cfg(test)]
pub(super) fn can_publish(list: &Path, len: usize) -> bool {
    (MIN..=MAX).contains(&len) && version::observe(list, len).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheSkip {
    TooSmall,
    TooLarge,
    SourceUnavailable,
    Storage,
    UnsupportedRows,
    UnsupportedRow(usize),
    DuplicateRow(usize),
    TooManyRows,
    CacheLimit,
    Verification,
    Canceled,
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
    publish_detailed(list, text, cancel, reuse).ok()
}

pub(super) fn publish_detailed(
    list: &Path,
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Result<(), CacheSkip> {
    use CacheSkip::*;
    if text.len() < MIN {
        return Err(TooSmall);
    }
    if text.len() > MAX {
        return Err(TooLarge);
    }
    if cancel() {
        return Err(Canceled);
    }
    // Reject unreadable or unidentifiable sources before compression.
    // seal checks the committed bytes again after encoding.
    #[cfg(target_os = "linux")]
    version::wait_after_replace(list, cancel);
    if cancel() {
        return Err(Canceled);
    }
    version::open(list, text.len()).ok_or(SourceUnavailable)?;
    let (path, key) = slot(list).ok_or(Storage)?;
    prepare_store(&path).ok_or(Storage)?;
    let image = build(list, key, text, cancel, reuse)?;
    let bytes = seal(list, text, image, cancel).ok_or_else(|| {
        if cancel() {
            Canceled
        } else {
            Verification
        }
    })?;
    store_image(&path, &bytes, cancel).ok_or_else(|| if cancel() { Canceled } else { Storage })
}

fn prepare_store(path: &Path) -> Option<()> {
    let dir = path.parent()?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir).ok()?;
    private(dir).then_some(())
}

fn store_image(path: &Path, bytes: &[u8], cancel: &impl Fn() -> bool) -> Option<()> {
    if !private(path.parent()?) || cancel() {
        return None;
    }
    crate::fs_atomic::write_bytes_atomic(path, bytes).ok()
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

pub(super) enum PolicyHint {
    VerifiedHeader(Vec<u8>),
    // Can suppress a repeat build only after independent policy validation.
    ContentDigest([u8; 32]),
}

pub(super) fn policy_hint(
    list: &Path,
    size: usize,
    cancel: &impl Fn() -> bool,
) -> Option<PolicyHint> {
    reader::Cache::read_index(list, size, cancel)?.policy_hint(list, size)
}

pub(super) enum Lookup {
    Cached(Hit),
    // A failed content match already spent one pass. Validate and parse this
    // bounded second pass in memory rather than fetching the list a third time.
    Text(Vec<u8>),
}

pub(super) fn lookup(
    list: &Path,
    root: &Path,
    q: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Option<Lookup>> {
    let result = (|| {
        if list.parent() != Some(root) || cancel() {
            return None;
        }
        let size = usize::try_from(fs::metadata(list).ok()?.len()).ok()?;
        reader::Cache::read_index(list, size, cancel)?.lookup(list, size, q, cancel)
    })();
    if cancel() {
        anyhow::bail!("superseded");
    }
    Ok(result)
}

#[cfg(test)]
pub(super) fn load(
    list: &Path,
    root: &Path,
    q: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Option<Hit>> {
    Ok(match lookup(list, root, q, cancel)? {
        Some(Lookup::Cached(hit)) => Some(hit),
        _ => None,
    })
}

#[cfg(test)]
pub(in crate::indexer) mod server_probe;

#[cfg(test)]
#[test]
fn tc_241_cache_scale() {
    assert!(std::hint::black_box(MAX_ROWS) >= 3_000_000);
    assert!(std::hint::black_box(MAX) >= 128 * 1024 * 1024);
}

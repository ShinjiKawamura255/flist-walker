//! Private text accelerators and portable lists. Portable lists can also
//! accelerate matching text after verification. Never publish a partial hit.
mod codec;
mod encoder;
#[cfg(test)]
mod measurements;
mod parallel;
mod paths;
mod reader;
mod shared;
mod spool;
pub(super) use encoder::{Generated, Generator};
pub(super) use spool::Spool;
mod version;
use super::filelist_writer::FileSystemObjectIdentity;
pub(super) use shared::{
    artifact_name, generated, standalone, standalone_parts, standalone_parts_with_reuse,
    StandalonePart,
};
pub(super) const CACHE_NAME: &str = shared::CACHE;
pub(super) const HEATMAP_NAME: &str = shared::HEATMAP;

use crate::path_bitmap::BLOCK;
#[cfg(test)]
use encoder::build;
use encoder::Image;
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
// Distinct directories cost three u32 fields per path in dictionary mode,
// minus the newline. Allow up to four kind bits, 18 + 8 bitmap bytes per row
// rounded to 64-row groups, plus block and checksum overhead.
const MAX_DIRECTORY: usize = 1024 * 1024;
const MAX_PATHS: usize = MAX + 56 * 1024 * 1024;
const MAX_ASCII: usize = 112 * 1024 * 1024;
const MAX_JAPANESE: usize = 56 * 1024 * 1024;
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
pub(super) const MAX: usize = 512 * 1024 * 1024;
pub(crate) const MAX_ROWS: usize = 5_000_000;
const CHUNK: usize = 64 * 1024;
const BLOCK_BYTES: usize = 40 * 1024;

// Directory flags. Older readers reject unknown values and parse the original.
const NESTED: u8 = 1;
const LOGICAL_ROWS: u8 = 2;
const KINDS: u8 = 4;

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    pub(super) static NO_VERSION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    pub(super) static SLOT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static KIND_PATH_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static CACHE_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SCANNED_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SOURCE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ROW_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

// Invalidate private indexes and proofs made before the nested-list check
// included FileList.cache. Their projection can omit a child reference.
pub(super) fn slot_key(canonical: &Path) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"FileList-path-v2")
        .chain_update(canonical.as_os_str().as_encoded_bytes())
        .finalize()
        .into()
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
    let key = slot_key(&canonical);
    // Fixed slots bound disk use without directory scans or a cleanup task.
    Some((dir.join(format!("{:02x}.bin", key[0] % 8)), key))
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

// Low bit of the block mode is the path codec. Older readers reject
// the extended mode and fall back to the authoritative text.
#[derive(Clone, Copy)]
enum KindPacking {
    Absent = 0,
    Legacy = 2,
    Targets = 6,
}

impl KindPacking {
    fn len(self, count: usize) -> usize {
        match self {
            Self::Absent => 0,
            Self::Legacy => count.div_ceil(4),
            Self::Targets => count.div_ceil(2),
        }
    }
}

struct Span {
    packing: KindPacking,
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

// Short text lists have no private accelerator. Seeding their first
// portable hints does not invalidate a previously loaded set of kinds.
pub(super) fn needs_kind_refresh(
    list: &Path,
    text: &[u8],
    kinds: &[u8],
    cancel: &impl Fn() -> bool,
) -> bool {
    if text.len() >= MIN {
        return true;
    }
    reader::Cache::portable(list, text.len(), cancel).is_some_and(|cache| {
        cache.kind_digest().is_some_and(|old| {
            checksum(kinds, cancel).is_some_and(|new| old != new.as_slice())
                && checksum(text, cancel)
                    .is_some_and(|digest| cache.matches_source(list, text.len(), digest))
        })
    })
}

pub(super) fn current_kinds(
    list: &Path,
    text: &[u8],
    kinds: &[u8],
    cancel: &impl Fn() -> bool,
) -> bool {
    if text.len() > MAX {
        return true;
    }
    let Some(hash) = checksum(kinds, cancel) else {
        return false;
    };
    let Some(source) = checksum(text, cancel) else {
        return false;
    };
    let current = |cache: reader::Cache| {
        (kinds.is_empty() || cache.kind_digest() == Some(hash.as_slice()))
            && cache.matches_source(list, text.len(), source)
    };
    reader::Cache::portable(list, text.len(), cancel).is_some_and(current)
        && (text.len() < MIN
            || slot(list).is_none()
            || reader::Cache::read_index(list, text.len(), cancel).is_some_and(current))
}

// Header edits keep the same body and order. Reuse only hints from a fully
// validated read of the old list. The transaction revalidates it before commit.
pub(super) fn preserved_kinds(list: &Path, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    let Lookup::Cached(hit) = lookup_for(list, list.parent()?, ReadMode::Kinds, cancel).ok()??
    else {
        return None;
    };
    #[cfg(test)]
    KIND_PATH_BYTES.set(hit.blocks.iter().map(|b| b.text.capacity()).sum());
    hit.kinds.iter().any(|&code| code != 0).then_some(hit.kinds)
}

pub(super) fn prepare_reuse(
    list: &Path,
    original: &[u8],
    changes: &super::auto::refresh::Changes,
    cancel: &impl Fn() -> bool,
) -> Option<Reuse> {
    reader::Cache::read_index(list, original.len(), cancel)?.reuse(list, original, changes, cancel)
}

#[cfg(test)]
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
    SharedStorage,
    UnsupportedRows,
    UnsupportedRow(usize),
    DuplicateRow(usize),
    TooManyRows,
    CacheLimit,
    Verification,
    Canceled,
}

impl std::fmt::Display for CacheSkip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Canceled => f.write_str("Canceled"),
            Self::TooLarge | Self::TooManyRows | Self::CacheLimit => {
                f.write_str("Cache limit exceeded. Choose FileList.txt instead.")
            }
            _ => write!(
                f,
                "Cannot encode FileList.cache ({self:?}). Choose FileList.txt instead."
            ),
        }
    }
}

impl std::error::Error for CacheSkip {}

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
    publish_inner(list, text, cancel, reuse, None, &[])
}

#[cfg(test)]
pub(super) fn publish_created(
    list: &Path,
    parent: &FileSystemObjectIdentity,
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Result<(), CacheSkip> {
    publish_inner(list, text, cancel, reuse, Some(parent), &[])
}

// Read-only inspection may populate a private cache, never the shared folder.
pub(super) fn publish_inner(
    list: &Path,
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
    parent: Option<&FileSystemObjectIdentity>,
    kinds: &[u8],
) -> Result<(), CacheSkip> {
    use CacheSkip::*;
    if parent.is_none() && text.len() < MIN {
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
    let (_, before) = version::open(list, text.len()).ok_or(SourceUnavailable)?;
    let local = publication_slot(list, text.len());
    if local.is_none() && parent.is_none() {
        return Err(Storage);
    }
    let image = encoder::build_with_kinds(list, [0; 32], text, cancel, reuse, kinds)?;
    let digest = checksum(text, cancel).ok_or(Canceled)?;
    publish_image(
        list,
        parent,
        before,
        local,
        &image,
        text.len(),
        digest,
        cancel,
    )
}

type Slot = (PathBuf, [u8; 32]);

// The size threshold applies only to the disposable, per-device accelerator.
// A portable list must also preserve settings when there are no rows.
fn publication_slot(list: &Path, size: usize) -> Option<Slot> {
    if size < MIN {
        return None;
    }
    slot(list).filter(|(path, _)| prepare_store(path).is_some())
}

impl Generated {
    // The writer uses this pass to verify a newly committed text file.
    // Storage (including an unavailable private slot) is reported only
    // after publish_image has verified its complete contents.
    pub(super) fn publish(
        &self,
        list: &Path,
        parent: Option<&FileSystemObjectIdentity>,
        cancel: &impl Fn() -> bool,
    ) -> Result<(), CacheSkip> {
        if parent.is_none() && self.size < MIN {
            return Err(CacheSkip::TooSmall);
        }
        #[cfg(target_os = "linux")]
        version::wait_after_replace(list, cancel);
        let (_, before) = version::open(list, self.size).ok_or(CacheSkip::SourceUnavailable)?;
        let local = publication_slot(list, self.size);
        publish_image(
            list,
            parent,
            before,
            local,
            &self.image,
            self.size,
            self.digest,
            cancel,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn publish_image(
    list: &Path,
    parent: Option<&FileSystemObjectIdentity>,
    before: version::Observation,
    local: Option<Slot>,
    image: &Image,
    size: usize,
    digest: [u8; 32],
    cancel: &impl Fn() -> bool,
) -> Result<(), CacheSkip> {
    use CacheSkip::*;
    // Bind the staged frames to the committed file, never just to the planned digest.
    let (mut file, now) = version::open(list, size).ok_or(SourceUnavailable)?;
    let mut hash = Sha256::new();
    if now != before
        || scan(&mut file, size, cancel, |part| {
            hash.update(part);
            Some(())
        })
        .is_none()
        || <[u8; 32]>::from(hash.finalize()) != digest
        || version::open(list, size).is_none_or(|(_, v)| v != before)
    {
        return Err(if cancel() { Canceled } else { Verification });
    }
    let stamp = match before {
        version::Observation::Generation(value) => Stamp::Generation(value),
        version::Observation::Identity(_) => Stamp::Content(digest),
    };
    let key = local.as_ref().map_or([0; 32], |(_, key)| *key);
    let mut header = image.header(key, stamp, cancel).ok_or(Canceled)?;
    let saved = local.and_then(|(path, _)| {
        if !private(path.parent()?) || cancel() {
            return None;
        }
        crate::fs_atomic::write_stream_atomic(
            &path,
            |out| image.write(out, &header, cancel),
            Default::default(),
            |_| {
                if cancel() {
                    Err(std::io::Error::other("Canceled"))
                } else {
                    Ok(())
                }
            },
        )
        .ok()
    });
    if let Some(parent) = parent {
        shared::save(
            list,
            parent,
            before,
            size,
            digest,
            image,
            &mut header,
            cancel,
        )
        .ok_or_else(|| {
            if cancel() {
                Canceled
            } else if saved.is_some() {
                SharedStorage
            } else {
                Storage
            }
        })
    } else {
        saved.ok_or_else(|| if cancel() { Canceled } else { Storage })
    }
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

// Preserve the decoder's blocks in input order. A row shares its end
// offset with the next row, and every offset is local to at most 40 KiB.
const _: () = assert!(BLOCK_BYTES <= u16::MAX as usize);

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct PathBlock {
    text: String,
    offsets: Vec<u16>,
    longest: usize,
}

impl PathBlock {
    fn new(bytes: usize, count: usize) -> Self {
        let mut offsets = Vec::with_capacity(count + 1);
        offsets.push(0);
        Self {
            text: String::with_capacity(bytes),
            offsets,
            longest: 0,
        }
    }

    #[cfg(test)]
    fn push(&mut self, path: &str) -> Option<()> {
        let end = u16::try_from(self.text.len() + path.len()).ok()?;
        self.text.push_str(path);
        self.offsets.push(end);
        self.longest = self.longest.max(path.len());
        Some(())
    }

    fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    fn rows_from(&self, start: usize) -> impl Iterator<Item = &str> {
        self.offsets[start..]
            .windows(2)
            .map(|pair| &self.text[pair[0] as usize..pair[1] as usize])
    }
}

pub(crate) struct Hit {
    pub(super) header: Vec<u8>,
    portable: bool,
    kinds: Vec<u8>,
    blocks: Vec<PathBlock>,
    pub(super) projected_total: Option<usize>,
    pub(super) has_child_candidate: bool,
}
impl Hit {
    pub(crate) fn row_count(&self) -> usize {
        self.blocks.iter().map(PathBlock::len).sum()
    }

    #[cfg(test)]
    pub(crate) fn test_rows(rows: impl Iterator<Item = (String, u8)>, portable: bool) -> Self {
        let mut blocks = Vec::new();
        let mut kinds = Vec::new();
        let mut block = PathBlock::new(0, 0);
        for (name, code) in rows {
            if block.len() == BLOCK || block.text.len() + name.len() > BLOCK_BYTES {
                blocks.push(block);
                block = PathBlock::new(0, 0);
            }
            block.push(&name).unwrap();
            kinds.push(code);
        }
        if block.len() != 0 {
            blocks.push(block);
        }
        Self {
            header: Vec::new(),
            portable,
            kinds,
            blocks,
            projected_total: None,
            has_child_candidate: false,
        }
    }

    pub(crate) fn fits_relative_limit(
        &self,
        limit: usize,
        canceled: &dyn Fn() -> bool,
    ) -> Result<bool, ()> {
        if self.row_count() != self.kinds.len() {
            return Err(());
        }
        for block in &self.blocks {
            if canceled() {
                return Err(());
            }
            if block.longest > limit {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn raw_rows_from(&self, mut start: usize) -> impl Iterator<Item = &str> {
        // The GUI may only need a final partial frame after streaming
        // millions of rows. Skip by block even when a query selected a subset.
        self.blocks.iter().flat_map(move |block| {
            let skip = start.min(block.len());
            start -= skip;
            block.rows_from(skip)
        })
    }

    fn relative<'a>(&self, relative: &'a str) -> std::borrow::Cow<'a, str> {
        if self.portable {
            shared::local_spelling(relative)
        } else {
            std::borrow::Cow::Borrowed(relative)
        }
    }

    pub(crate) fn relative_rows(
        &self,
    ) -> impl Iterator<Item = (std::borrow::Cow<'_, str>, Option<crate::entry::EntryKind>)> {
        self.raw_rows_from(0).zip(&self.kinds).map(|(r, &code)| {
            (
                self.relative(r),
                crate::entry::EntryKind::filelist_hint(code),
            )
        })
    }

    pub(super) fn rows<'a>(
        &'a self,
        root: &'a Path,
    ) -> impl Iterator<Item = (PathBuf, Option<crate::entry::EntryKind>)> + 'a {
        self.rows_from(root, 0)
    }

    pub(crate) fn rows_from<'a>(
        &'a self,
        root: &'a Path,
        start: usize,
    ) -> impl Iterator<Item = (PathBuf, Option<crate::entry::EntryKind>)> + 'a {
        self.paths_from(root, start).zip(
            self.kinds[start..]
                .iter()
                .map(|&code| crate::entry::EntryKind::filelist_hint(code)),
        )
    }
    #[cfg(test)]
    pub(super) fn paths<'a>(&'a self, root: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.paths_from(root, 0)
    }
    fn paths_from<'a>(
        &'a self,
        root: &'a Path,
        start: usize,
    ) -> impl Iterator<Item = PathBuf> + 'a {
        // Compute the joined spelling once, including any verbatim Windows
        // prefix. The decoder has already rejected rooted paths, prefixes,
        // empty, dot and parent components. Keep native joins for non-UTF-8 roots.
        let prefix = root
            .join("x")
            .to_str()
            .and_then(|p| p.strip_suffix('x'))
            .map(str::to_owned);
        self.raw_rows_from(start).map(move |r| {
            let relative = self.relative(r);
            if let Some(prefix) = &prefix {
                let mut path = String::with_capacity(prefix.len() + relative.len());
                path.push_str(prefix);
                path.push_str(&relative);
                return PathBuf::from(path);
            }
            let mut path = PathBuf::with_capacity(root.as_os_str().len() + 1 + relative.len());
            path.push(root);
            path.push(relative.as_ref());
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

#[derive(Clone, Copy)]
pub(super) enum ReadMode<'a> {
    Paths,
    Rows(Option<&'a str>),
    Kinds,
}

#[cfg(test)]
pub(super) fn lookup(
    list: &Path,
    root: &Path,
    q: Option<&str>,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Option<Lookup>> {
    lookup_for(list, root, ReadMode::Rows(q), cancel)
}

/// Validate the directory only. This is not proof of a valid list body.
pub(super) fn standalone_header(
    list: &Path,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Vec<u8>> {
    let header = reader::Cache::standalone_header(list, cancel);
    anyhow::ensure!(!cancel(), "superseded");
    header.ok_or_else(|| anyhow::anyhow!("Invalid or changed FileList cache: {}", list.display()))
}

pub(super) struct StandaloneInspection {
    pub(super) header: Vec<u8>,
    // Directory value only until body is Some.
    pub(super) text: [u8; 32],
    pub(super) body: Option<[u8; 32]>,
    tag: [u8; 32],
}

// A normalized mirror may differ byte-for-byte from the original text.
// Keep recent successful comparisons for inspection only. They must never
// authorize serving cached rows, skipping frame checks or writing a list.
static COMPARISONS: std::sync::Mutex<std::collections::VecDeque<[u8; 32]>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

pub(super) struct PairCheck {
    list: PathBuf,
    size: usize,
    generation: [u8; 32],
    key: [u8; 32],
    matched: bool,
}

pub(super) fn verified_pair(
    list: &Path,
    size: usize,
    snapshot: &StandaloneInspection,
) -> Option<PairCheck> {
    let generation = version::observe(list, size)?;
    let (slots, key) = shared::proof(list, generation, &snapshot.tag)?;
    let remembered = COMPARISONS.lock().is_ok_and(|recent| recent.contains(&key));
    Some(PairCheck {
        list: list.to_owned(),
        size,
        generation,
        key,
        matched: remembered || slots.trusted(&key),
    })
}

impl PairCheck {
    pub(super) fn verified(&self) -> bool {
        self.matched && version::observe(&self.list, self.size) == Some(self.generation)
    }

    pub(super) fn remember(&self) {
        if version::observe(&self.list, self.size) != Some(self.generation) {
            return;
        }
        if let Ok(mut recent) = COMPARISONS.lock() {
            if recent.contains(&self.key) {
                return;
            }
            if recent.len() == 16 {
                recent.pop_front();
            }
            recent.push_back(self.key);
        }
    }
}

pub(super) fn standalone_inspection(
    list: &Path,
    cancel: &impl Fn() -> bool,
    verify: impl FnOnce(&[u8]) -> bool,
) -> anyhow::Result<StandaloneInspection> {
    let result = reader::Cache::standalone_inspection(list, cancel, verify);
    anyhow::ensure!(!cancel(), "superseded");
    result.ok_or_else(|| anyhow::anyhow!("Invalid or changed FileList cache: {}", list.display()))
}

/// Recover the canonical list for maintenance without creating a text file.
/// Keep the verified spelling (including separators) for the policy digest.
pub(super) fn standalone_snapshot(
    list: &Path,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let mut text = Vec::new();
    let hit = lookup_standalone(list, None, cancel, Some(&mut text))?;
    Ok((text, hit.kinds))
}

fn lookup_standalone(
    list: &Path,
    query: Option<&str>,
    cancel: &impl Fn() -> bool,
    text: Option<&mut Vec<u8>>,
) -> anyhow::Result<Hit> {
    anyhow::ensure!(!cancel(), "superseded");
    let hit = reader::Cache::lookup_standalone(list, query, cancel, text);
    anyhow::ensure!(!cancel(), "superseded");
    hit.ok_or_else(|| anyhow::anyhow!("Invalid or changed FileList cache: {}", list.display()))
}

pub(super) fn lookup_for(
    list: &Path,
    root: &Path,
    mode: ReadMode<'_>,
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<Option<Lookup>> {
    let q = match mode {
        ReadMode::Rows(q) => q,
        ReadMode::Paths | ReadMode::Kinds => None,
    };
    if super::is_cache_list(list) {
        anyhow::ensure!(
            list.parent() == Some(root),
            "invalid standalone FileList root"
        );
        // Binary data must never fall through to the text parser.
        return Ok(Some(Lookup::Cached(lookup_standalone(
            list, q, cancel, None,
        )?)));
    }
    // Shared caches still require the full row-by-row proof on first contact.
    let result = (|| {
        if list.parent() != Some(root) || cancel() {
            return None;
        }
        let size = usize::try_from(fs::metadata(list).ok()?.len()).ok()?;
        // For a short list of paths, opening and verifying a second file
        // costs more than parsing the text. Hints and queries still use it.
        const MIN_PATHS_ONLY: usize = 16 * 1024;
        if size > MAX || (size < MIN_PATHS_ONLY && matches!(mode, ReadMode::Paths)) {
            return None;
        }
        if let Some(cache) = reader::Cache::read_index(list, size, cancel) {
            // A peer can update kinds without replacing FileList.txt. Prefer
            // verified shared hints if the local slot is older or path-only.
            // A legacy digest-only slot may also use the peer generation proof.
            if let Some(shared) =
                reader::Cache::portable_unless_same(list, size, cache.kind_digest(), cancel)
            {
                if shared.kind_digest().is_some()
                    || (cache.needs_digest()
                        && cache.kind_digest().is_none()
                        && version::observe(list, size).is_some())
                {
                    return shared.lookup_shared(list, size, q, Some(cache), cancel);
                }
            }
            if let Some(result) = cache.lookup(list, size, mode, cancel) {
                return Some(result);
            }
            // Do not attempt a second cache with a stale source length.
            if fs::metadata(list).ok()?.len() != size as u64 {
                return None;
            }
        }
        if cancel() {
            return None;
        }
        reader::Cache::portable(list, size, cancel)?.lookup_shared(list, size, q, None, cancel)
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
    assert_eq!(MAX_ROWS, 5_000_000);
    assert_eq!(MAX, 512 * 1024 * 1024);
    // Even raw frames with per-block padding, envelopes and kind hints fit.
    let blocks = block_limit(MAX);
    let padded = MAX_ROWS + 63 * blocks;
    assert!(4096 + 256 + 53 * blocks <= MAX_DIRECTORY);
    // Dictionary count, pack header and kind rounding cost up to 4 + 12 + 1 per block.
    assert!(MAX + 11 * MAX_ROWS + MAX_ROWS.div_ceil(2) + 17 * blocks <= MAX_PATHS);
    assert!(18 * padded + 12 * blocks <= MAX_ASCII);
    assert!(8 * padded + (12 + crate::japanese_bitmap::SUMMARY_BYTES) * blocks <= MAX_JAPANESE);
}

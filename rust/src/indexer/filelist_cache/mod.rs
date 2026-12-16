//! A disposable, private accelerator for canonical writer output. Never
//! discover FileLists through cache files or publish a partially decoded hit.
mod codec;
mod encoder;
mod paths;
mod reader;
mod version;

use crate::path_bitmap::BLOCK;
use encoder::{build, Image};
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
    pub(super) static SLOT_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

fn seal(list: &Path, text: &[u8], image: Image, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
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
    image.finish(before, cancel)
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
    // Creation, peer imports and refreshes all require a usable version.
    // Reject before slot() resolves the remote path. seal still verifies
    // the committed bytes and the handle/path versions after encoding.
    #[cfg(target_os = "linux")]
    version::wait_after_replace(list, cancel);
    if cancel() || !can_publish(list, text.len()) {
        return None;
    }
    let (path, key) = slot(list)?;
    let image = build(list, key, text, cancel, reuse)?;
    let bytes = seal(list, text, image, cancel)?;
    store_image(&path, &bytes, cancel)
}

fn store_image(path: &Path, bytes: &[u8], cancel: &impl Fn() -> bool) -> Option<()> {
    let dir = path.parent()?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir).ok()?;
    if !private(dir) || cancel() {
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

pub(super) fn header(list: &Path, size: usize, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
    reader::Cache::open(list, size, cancel)?.header(list, size)
}

fn try_load(list: &Path, root: &Path, q: Option<&str>, cancel: &impl Fn() -> bool) -> Option<Hit> {
    if list.parent() != Some(root) {
        return None;
    }
    let size = usize::try_from(fs::metadata(list).ok()?.len()).ok()?;
    reader::Cache::open(list, size, cancel)?.verified_hit(list, size, q, cancel)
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

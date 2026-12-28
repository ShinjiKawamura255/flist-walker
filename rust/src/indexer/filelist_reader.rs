use anyhow::{Context, Result};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::filelist_cache::CACHE_NAME;
use super::filelist_hierarchy::apply_nested_filelist_overrides;
use super::filelist_writer::filelist_modified_time;
use super::{hierarchy_name_supported, MaxDepth};

const FILELIST_READ_BUFFER_BYTES: usize = 1024 * 1024;
const FILELIST_VALIDATION_CHUNK_BYTES: usize = 64 * 1024;
pub(super) const FILELIST_MAX_LINE_PAYLOAD_BYTES: usize = 1024 * 1024;
const FILELIST_MAX_RAW_LINE_BYTES: usize = FILELIST_MAX_LINE_PAYLOAD_BYTES + 5;
const UTF8_BOM: &[u8; 3] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileListDiscoveryCanceled;

pub(crate) fn compare_filelist_path_precedence(left: &Path, right: &Path) -> Ordering {
    fn key(path: &Path) -> (u8, &str) {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let rank = match name {
            "FileList.txt" => 0,
            "filelist.txt" => 1,
            _ => 2,
        };
        (rank, name)
    }

    key(left)
        .cmp(&key(right))
        .then_with(|| left.to_string_lossy().cmp(&right.to_string_lossy()))
}

fn select_preferred_filelist_path(
    candidates: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    candidates
        .into_iter()
        .min_by(|left, right| compare_filelist_path_precedence(left, right))
}

fn candidate_path(
    name: &std::ffi::OsStr,
    path: impl FnOnce() -> PathBuf,
    accept: impl FnOnce(&Path) -> bool,
) -> Option<PathBuf> {
    // Keep path construction and any file-type probe behind the name check.
    name.eq_ignore_ascii_case(std::ffi::OsStr::new("filelist.txt"))
        .then(path)
        .filter(|p| accept(p))
}

pub(super) fn filelist_candidate(entry: &fs::DirEntry) -> Option<PathBuf> {
    // Writers must also discover unsafe targets so they can reject the write.
    candidate_path(&entry.file_name(), || entry.path(), |_| true)
}

// Probe the actual directory, never a cached result for the drive or a
// differently cased sibling. An unsupported query must fall back to scanning.
#[cfg(target_os = "macos")]
fn case_insensitive(root: &Path) -> bool {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let Ok(dir) = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(root)
    else {
        return false;
    };
    // SAFETY: the directory handle remains open throughout fpathconf.
    unsafe { libc::fpathconf(dir.as_raw_fd(), libc::_PC_CASE_SENSITIVE) == 0 }
}

#[cfg(windows)]
fn case_insensitive(root: &Path) -> bool {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, GetFileInformationByHandleEx, FILE_CASE_SENSITIVE_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    };
    let Ok(dir) = File::options()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(root)
    else {
        return false;
    };
    let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
    // SAFETY: the handle is live and the output matches FileCaseSensitiveInfo.
    unsafe {
        GetFileInformationByHandleEx(
            dir.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            std::mem::size_of_val(&info) as u32,
        ) != 0
            && info.Flags == 0
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn case_insensitive(_: &Path) -> bool {
    false
}

// Use the same precedence regardless of the directory's iteration order.
// Keep only the best match, and poll even when no names match.
fn preferred_variant(
    entries: fs::ReadDir,
    should_cancel: &impl Fn() -> bool,
) -> Result<Option<PathBuf>, FileListDiscoveryCanceled> {
    let mut canceled = false;
    let candidates = entries
        .take_while(|_| {
            canceled = should_cancel();
            !canceled
        })
        .flatten()
        .filter_map(|entry| candidate_path(&entry.file_name(), || entry.path(), Path::is_file));
    let preferred = select_preferred_filelist_path(candidates);
    if canceled || should_cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    Ok(preferred)
}

// Writers must reject even a dangling link, a directory or an unreadable
// candidate. Do not reuse the reader's is_file() test here.
pub(super) fn has_text_candidate(
    root: &Path,
    check: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<bool> {
    check()?;
    if case_insensitive(root) {
        check()?;
        return match root.join("FileList.txt").symlink_metadata() {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
    }
    for entry in fs::read_dir(root)? {
        check()?;
        if filelist_candidate(&entry?).is_some() {
            return Ok(true);
        }
    }
    check()?;
    Ok(false)
}

#[cfg(test)]
mod discovery_regression_tests {
    use super::*;
    use crate::indexer::{plan_filelist_write, tests::TempDir, FileListWriteOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn tc_001_cache_only_discovery_avoids_scanning_case_insensitive_roots() {
        let tmp = TempDir::new("cache-discovery");
        let root = tmp.path().canonicalize().unwrap();
        plan_filelist_write(
            &root,
            &[root.join("one")],
            FileListWriteOptions {
                allow_root_overwrite: false,
                propagate_to_ancestors: false,
            },
        )
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
        for i in 0..64 {
            fs::write(root.join(format!("neighbor-{i}")), []).unwrap();
        }
        let insensitive = root.join("NEIGHBOR-0").exists();
        let checks = AtomicUsize::new(0);
        let found = find_filelist_in_first_level_cancellable(&root, || {
            checks.fetch_add(1, Ordering::Relaxed);
            false
        });
        assert_eq!(found, Ok(Some(root.join(CACHE_NAME))));
        // Discovery polls once per enumerated entry. A direct lookup must not
        // walk the neighbors on a case-insensitive macOS volume.
        if cfg!(target_os = "macos") && insensitive {
            assert!(checks.load(Ordering::Relaxed) < 16);
        }
        let stale = AtomicUsize::new(0);
        let canceled = || stale.fetch_add(1, Ordering::Relaxed) == 2;
        assert_eq!(
            find_filelist_in_first_level_cancellable(&root, canceled),
            Err(FileListDiscoveryCanceled)
        );
        let mixed = root.join("FiLeLiSt.TxT");
        fs::write(&mixed, "new\n").unwrap();
        assert_eq!(
            find_filelist(&root),
            Some(if insensitive {
                root.join("FileList.txt")
            } else {
                mixed
            })
        );
    }

    #[test]
    fn tc_001_higher_priority_text_checks_standard_names_even_without_enumeration() {
        let tmp = TempDir::new("text-priority");
        let root = tmp.path();
        let cache = root.join(CACHE_NAME);
        let lower = root.join("filelist.txt");
        let upper = root.join("FileList.txt");
        let mixed = root.join("FiLeLiSt.TxT");
        let changed = |path: &Path, scan| higher_priority_text(path, scan, || false).unwrap();
        assert!(!changed(&cache, true));
        fs::write(&mixed, "mixed").unwrap();
        assert!(changed(&cache, true));
        assert_eq!(changed(&cache, false), upper.is_file());
        assert!(!changed(&mixed, true));
        assert!(!changed(&mixed, false));
        if !upper.exists() {
            fs::hard_link(&mixed, &upper).unwrap();
            assert!(!changed(&mixed, true));
            fs::remove_file(&upper).unwrap();
            fs::write(&upper, "separate").unwrap();
            assert!(changed(&mixed, false));
            fs::remove_file(&upper).unwrap();
        }
        fs::remove_file(&mixed).unwrap();
        fs::write(&lower, "lower").unwrap();
        assert!(changed(&cache, false));
        assert!(!changed(&lower, true));
        if !upper.exists() {
            fs::hard_link(&lower, &upper).unwrap();
            assert!(!changed(&lower, false));
            fs::remove_file(&upper).unwrap();
            fs::write(&upper, "upper").unwrap();
            assert!(changed(&lower, false));
        }
        assert!(!changed(&upper, true));
        assert_eq!(
            higher_priority_text(&cache, true, || true),
            Err(FileListDiscoveryCanceled)
        );
    }

    #[test]
    fn tc_165_writer_rejects_non_file_text_candidates_and_failed_scans() {
        let tmp = TempDir::new("unsafe-candidate");
        let root = tmp.path();
        assert!(!has_text_candidate(root, || Ok(())).unwrap());
        assert!(has_text_candidate(&root.join("missing"), || Ok(())).is_err());
        fs::create_dir(root.join("fIlelIst.TxT")).unwrap();
        assert!(has_text_candidate(root, || Ok(())).unwrap());
        assert_eq!(find_filelist(root), None);
        assert!(has_text_candidate(root, || Err(std::io::Error::other("canceled"))).is_err());
        // Exercise the enumeration fallback also on case-insensitive hosts.
        let mixed = root.join("FiLeLiSt.TxT");
        fs::remove_dir(root.join("fIlelIst.TxT")).unwrap();
        fs::write(&mixed, []).unwrap();
        assert_eq!(
            preferred_variant(fs::read_dir(root).unwrap(), &|| false),
            Ok(Some(mixed))
        );
        assert_eq!(
            preferred_variant(fs::read_dir(root).unwrap(), &|| true),
            Err(FileListDiscoveryCanceled)
        );
    }

    #[test]
    fn non_filelist_neighbors_skip_full_path_construction() {
        for name in ["ordinary.txt", "FileList.txt.bak", "filelist.txt "] {
            assert!(candidate_path(
                name.as_ref(),
                || panic!("path constructed for {name}"),
                |_| true
            )
            .is_none());
        }
    }

    #[test]
    fn non_filelist_neighbors_skip_metadata_probe_regression() {
        let probes = AtomicUsize::new(0);

        let matched = candidate_path(
            "ordinary.txt".as_ref(),
            || PathBuf::from("ordinary.txt"),
            |_| {
                probes.fetch_add(1, Ordering::SeqCst);
                true
            },
        )
        .is_some();

        assert!(!matched);
        assert_eq!(probes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn filelist_case_variant_probes_file_type_once_regression() {
        let probes = AtomicUsize::new(0);

        let matched = candidate_path(
            "FiLeLiSt.TxT".as_ref(),
            || PathBuf::from("FiLeLiSt.TxT"),
            |_| {
                probes.fetch_add(1, Ordering::SeqCst);
                true
            },
        )
        .is_some();

        assert!(matched);
        assert_eq!(probes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn tc_001_filelist_precedence_is_independent_of_candidate_order() {
        let upper = PathBuf::from("FileList.txt");
        let lower = PathBuf::from("filelist.txt");
        let lexical_variant = PathBuf::from("FILELIST.TXT");
        let later_variant = PathBuf::from("FiLeLiSt.TxT");

        for candidates in [
            vec![later_variant.clone(), lower.clone(), upper.clone()],
            vec![upper.clone(), later_variant.clone(), lower.clone()],
        ] {
            assert_eq!(
                select_preferred_filelist_path(candidates),
                Some(upper.clone())
            );
        }

        for candidates in [
            vec![later_variant.clone(), lexical_variant.clone()],
            vec![lexical_variant.clone(), later_variant.clone()],
        ] {
            assert_eq!(
                select_preferred_filelist_path(candidates),
                Some(lexical_variant.clone())
            );
        }
    }
}

pub fn find_filelist(root: &Path) -> Option<PathBuf> {
    find_filelist_in_first_level_cancellable(root, || false)
        .ok()
        .flatten()
}

pub fn find_filelist_in_first_level_cancellable<C>(
    root: &Path,
    should_cancel: C,
) -> Result<Option<PathBuf>, FileListDiscoveryCanceled>
where
    C: Fn() -> bool,
{
    discover(root, true, true, should_cancel)
}

// The GUI can throttle the directory scan independently of the two cheap
// probes. A loaded text list can only be displaced by a higher-ranked name.
pub(crate) fn higher_priority_text(
    loaded: &Path,
    scan_variants: bool,
    cancel: impl Fn() -> bool,
) -> Result<bool, FileListDiscoveryCanceled> {
    if cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    let Some(root) = loaded.parent() else {
        return Ok(false);
    };
    let candidate = match loaded.file_name().and_then(|n| n.to_str()) {
        Some("FileList.txt") => return Ok(false),
        Some("filelist.txt") => {
            let upper = root.join("FileList.txt");
            upper.is_file().then_some(upper)
        }
        _ => discover(root, scan_variants, false, &cancel)?,
    };
    let Some(candidate) = candidate else {
        return Ok(false);
    };
    if super::is_cache_list(loaded) {
        return Ok(true);
    }
    if !compare_filelist_path_precedence(&candidate, loaded).is_lt() {
        return Ok(false);
    }
    // A direct probe can return a different spelling of the loaded file,
    // including on volumes that cannot report their case sensitivity.
    let identity = |path: &Path| {
        super::filelist_writer::file_system_object_identity(path, &path.metadata().ok()?).ok()
    };
    let same_file = identity(loaded)
        .zip(identity(&candidate))
        .is_some_and(|(a, b)| a == b);
    if cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    Ok(!same_file)
}

fn discover(
    root: &Path,
    scan_variants: bool,
    include_cache: bool,
    should_cancel: impl Fn() -> bool,
) -> Result<Option<PathBuf>, FileListDiscoveryCanceled> {
    if should_cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    let upper = root.join("FileList.txt");
    if upper.is_file() {
        return Ok(Some(upper));
    }
    if should_cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    let lower = root.join("filelist.txt");
    if lower.is_file() {
        return Ok(Some(lower));
    }

    if !scan_variants {
        return Ok(None);
    }
    if !case_insensitive(root) {
        let Ok(entries) = fs::read_dir(root) else {
            return Ok(None);
        };
        if let Some(text) = preferred_variant(entries, &should_cancel)? {
            return Ok(Some(text));
        }
    }
    if should_cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    if !include_cache {
        return Ok(None);
    }
    let cache = root.join(CACHE_NAME);
    let found = super::filelist_cache::standalone(&cache);
    if should_cancel() {
        return Err(FileListDiscoveryCanceled);
    }
    Ok(found.then_some(cache))
}

pub fn find_filelist_in_first_level(root: &Path) -> Option<PathBuf> {
    find_filelist(root)
}

pub fn parse_filelist(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
) -> Result<Vec<PathBuf>> {
    parse_filelist_with_max_depth(
        filelist_path,
        root,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
    )
}

pub fn parse_filelist_with_max_depth(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
) -> Result<Vec<PathBuf>> {
    parse_filelist_collect_with_max_depth(
        filelist_path,
        root,
        include_files,
        include_dirs,
        max_depth,
        &|| false,
    )
}

pub fn build_entries_from_filelist_hierarchy<C>(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
) -> Result<Vec<PathBuf>>
where
    C: Fn() -> bool,
{
    build_entries_from_filelist_hierarchy_with_max_depth(
        filelist_path,
        root,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
    )
}

pub fn build_entries_from_filelist_hierarchy_with_max_depth<C>(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<Vec<PathBuf>>
where
    C: Fn() -> bool,
{
    read_hierarchy(
        filelist_path,
        root,
        (include_files, include_dirs),
        max_depth,
        None,
        should_cancel,
    )
    .map(|(entries, _)| entries)
}

// Only a one-shot batch query may request a projected snapshot. A cache
// miss continues through the normal reader without another lookup.
pub(super) fn read_hierarchy<C: Fn() -> bool>(
    filelist_path: &Path,
    root: &Path,
    kinds: (bool, bool),
    max_depth: MaxDepth,
    batch_query: Option<&str>,
    should_cancel: C,
) -> Result<(Vec<PathBuf>, usize)> {
    let root_modified = filelist_modified_time(filelist_path);
    let mut entries = Vec::new();
    let mut selection = FileListSelection::hierarchy(kinds);
    if let Some(total) = read_stream(
        filelist_path,
        root,
        &mut selection,
        max_depth,
        batch_query.map(Projection::Query),
        &should_cancel,
        |row| row.collect_into(&mut entries),
    )? {
        return Ok((entries, total));
    }
    apply_nested_filelist_overrides(
        filelist_path,
        root,
        root_modified,
        &mut entries,
        &selection,
        max_depth,
        &should_cancel,
    )?;
    let total = entries.len();
    Ok((entries, total))
}

pub fn apply_filelist_hierarchy_overrides<C>(
    filelist_path: &Path,
    root: &Path,
    entries: &mut Vec<PathBuf>,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
) -> Result<bool>
where
    C: Fn() -> bool,
{
    apply_filelist_hierarchy_overrides_with_max_depth(
        filelist_path,
        root,
        entries,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
    )
}

pub fn apply_filelist_hierarchy_overrides_with_max_depth<C>(
    filelist_path: &Path,
    root: &Path,
    entries: &mut Vec<PathBuf>,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<bool>
where
    C: Fn() -> bool,
{
    FileListSelection::new((include_files, include_dirs)).apply(
        filelist_path,
        root,
        entries,
        max_depth,
        should_cancel,
    )
}

pub(super) fn parse_filelist_collect_with_max_depth<C>(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: &C,
) -> Result<Vec<PathBuf>>
where
    C: Fn() -> bool,
{
    let mut out = Vec::new();
    parse_filelist_stream_with_max_depth(
        filelist_path,
        root,
        include_files,
        include_dirs,
        max_depth,
        should_cancel,
        |path, _is_dir| out.push(path),
    )?;
    Ok(out)
}

struct ValidatedFileListLine<'a> {
    logical: &'a str,
    serialized_without_bom: &'a str,
}

fn invalid_filelist_encoding(
    filelist_path: &Path,
    byte_offset: usize,
    detail: &str,
) -> anyhow::Error {
    anyhow::anyhow!(
        "invalid FileList encoding at byte {byte_offset} in {}: {detail}; expected UTF-8 (optional BOM)",
        filelist_path.display()
    )
}

struct CancellableLineReader<'a, R, C> {
    inner: &'a mut R,
    should_cancel: &'a C,
    filelist_path: &'a Path,
    line_number: usize,
    consumed: usize,
}

#[derive(Debug)]
struct FileListReadCanceled;

impl std::fmt::Display for FileListReadCanceled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("superseded")
    }
}

impl std::error::Error for FileListReadCanceled {}

fn is_filelist_read_canceled(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .and_then(|source| source.downcast_ref::<FileListReadCanceled>())
        .is_some()
}

impl<R, C> Read for CancellableLineReader<'_, R, C>
where
    R: BufRead,
    C: Fn() -> bool,
{
    fn read(&mut self, output: &mut [u8]) -> std::io::Result<usize> {
        let copied = {
            let available = self.fill_buf()?;
            let copied = available.len().min(output.len());
            output[..copied].copy_from_slice(&available[..copied]);
            copied
        };
        self.consume(copied);
        Ok(copied)
    }
}

impl<R, C> BufRead for CancellableLineReader<'_, R, C>
where
    R: BufRead,
    C: Fn() -> bool,
{
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if (self.should_cancel)() {
            return Err(std::io::Error::other(FileListReadCanceled));
        }
        let available = self.inner.fill_buf()?;
        if available.is_empty() {
            return Ok(available);
        }
        if self.consumed >= FILELIST_MAX_RAW_LINE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "FileList line {} in {} exceeds the 1 MiB logical line limit",
                    self.line_number,
                    self.filelist_path.display()
                ),
            ));
        }
        let remaining = FILELIST_MAX_RAW_LINE_BYTES - self.consumed;
        let exposed = available
            .len()
            .min(FILELIST_VALIDATION_CHUNK_BYTES)
            .min(remaining);
        Ok(&available[..exposed])
    }

    fn consume(&mut self, amount: usize) {
        self.consumed = self.consumed.saturating_add(amount);
        self.inner.consume(amount);
    }
}

fn read_bounded_raw_line<R, C>(
    reader: &mut R,
    raw: &mut Vec<u8>,
    filelist_path: &Path,
    line_number: usize,
    should_cancel: &C,
) -> Result<usize>
where
    R: BufRead,
    C: Fn() -> bool,
{
    raw.clear();
    let mut cancellable = CancellableLineReader {
        inner: reader,
        should_cancel,
        filelist_path,
        line_number,
        consumed: 0,
    };
    match cancellable.read_until(b'\n', raw) {
        Ok(bytes_read) => Ok(bytes_read),
        Err(err) if is_filelist_read_canceled(&err) => Err(anyhow::anyhow!("superseded")),
        Err(err) => Err(anyhow::anyhow!(
            "failed to read {}: {err}",
            filelist_path.display()
        )),
    }
}

fn validate_filelist_line<'a>(
    raw: &'a [u8],
    first_line: bool,
    line_start_offset: usize,
    line_number: usize,
    filelist_path: &Path,
) -> Result<ValidatedFileListLine<'a>> {
    if first_line && (raw.starts_with(&[0xFF, 0xFE]) || raw.starts_with(&[0xFE, 0xFF])) {
        return Err(invalid_filelist_encoding(
            filelist_path,
            line_start_offset,
            "UTF-16 BOM is not supported",
        ));
    }

    let bom_len = usize::from(first_line && raw.starts_with(UTF8_BOM)) * UTF8_BOM.len();
    let serialized = &raw[bom_len..];
    let mut payload_end = serialized.len();
    if serialized.get(payload_end.wrapping_sub(1)) == Some(&b'\n') {
        payload_end -= 1;
        if serialized.get(payload_end.wrapping_sub(1)) == Some(&b'\r') {
            payload_end -= 1;
        }
    }
    if payload_end > FILELIST_MAX_LINE_PAYLOAD_BYTES {
        anyhow::bail!(
            "FileList line {line_number} in {} exceeds the 1 MiB logical line limit",
            filelist_path.display()
        );
    }
    if serialized.contains(&0) {
        let nul_offset = serialized
            .iter()
            .position(|byte| *byte == 0)
            .expect("contains confirmed a NUL byte");
        return Err(invalid_filelist_encoding(
            filelist_path,
            line_start_offset + bom_len + nul_offset,
            "NUL bytes are not allowed",
        ));
    }
    let serialized_without_bom = std::str::from_utf8(serialized).map_err(|err| {
        invalid_filelist_encoding(
            filelist_path,
            line_start_offset + bom_len + err.valid_up_to(),
            "malformed or unsupported byte sequence",
        )
    })?;
    Ok(ValidatedFileListLine {
        logical: &serialized_without_bom[..payload_end],
        serialized_without_bom,
    })
}

fn validate_filelist_reader<R, C>(
    reader: &mut R,
    filelist_path: &Path,
    should_cancel: &C,
) -> Result<()>
where
    R: BufRead,
    C: Fn() -> bool,
{
    let mut raw = Vec::new();
    let mut line_number = 1usize;
    let mut line_start_offset = 0usize;
    loop {
        let bytes_read =
            read_bounded_raw_line(reader, &mut raw, filelist_path, line_number, should_cancel)?;
        if bytes_read == 0 {
            return Ok(());
        }
        validate_filelist_line(
            &raw,
            line_number == 1,
            line_start_offset,
            line_number,
            filelist_path,
        )?;
        line_start_offset = line_start_offset.saturating_add(bytes_read);
        line_number = line_number.saturating_add(1);
    }
}

pub(crate) fn open_validated_filelist<C>(
    filelist_path: &Path,
    should_cancel: &C,
) -> Result<BufReader<File>>
where
    C: Fn() -> bool,
{
    #[cfg(test)]
    super::filelist_cache::SOURCE_READS.set(super::filelist_cache::SOURCE_READS.get() + 1);
    let file = File::open(filelist_path)
        .with_context(|| format!("failed to read {}", filelist_path.display()))?;
    preflight(file, filelist_path, should_cancel)
}

// Managed inventories may discover a list without a user-supplied reference.
// Never open a link or block on a device substituted for the child file.
pub(super) fn open_managed_child(
    path: &Path,
    cancel: &impl Fn() -> bool,
) -> Result<BufReader<File>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options
        .open(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let meta = file.metadata()?;
    anyhow::ensure!(meta.is_file(), "Child FileList changed");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        anyhow::ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Child FileList redirected"
        );
    }
    preflight(file, path, cancel)
}

fn preflight<R: Read + Seek>(
    file: R,
    filelist_path: &Path,
    should_cancel: &impl Fn() -> bool,
) -> Result<BufReader<R>> {
    let mut reader = BufReader::with_capacity(FILELIST_READ_BUFFER_BYTES, file);
    validate_filelist_reader(&mut reader, filelist_path, should_cancel)?;
    reader
        .seek(SeekFrom::Start(0))
        .with_context(|| format!("failed to reread {}", filelist_path.display()))?;
    Ok(reader)
}

#[cfg(test)]
pub(crate) fn validate_filelist_encoding<C>(filelist_path: &Path, should_cancel: &C) -> Result<()>
where
    C: Fn() -> bool,
{
    open_validated_filelist(filelist_path, should_cancel).map(|_| ())
}

// Preserve the exact serialized bytes (including a possible BOM) for
// rollback. The writer strips the BOM only in the new file and comparisons.
pub(super) fn read_filelist_snapshot(
    filelist_path: &Path,
    file: impl Read,
    should_cancel: &impl Fn() -> bool,
) -> std::io::Result<String> {
    let mut reader = BufReader::with_capacity(FILELIST_READ_BUFFER_BYTES, file);
    let mut raw = Vec::new();
    let mut text = String::new();
    let mut line_number = 1usize;
    let mut line_start_offset = 0usize;
    loop {
        let bytes_read = read_bounded_raw_line(
            &mut reader,
            &mut raw,
            filelist_path,
            line_number,
            should_cancel,
        )
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()))?;
        if bytes_read == 0 {
            return Ok(text);
        }
        let line = validate_filelist_line(
            &raw,
            line_number == 1,
            line_start_offset,
            line_number,
            filelist_path,
        )
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err.to_string()))?;
        if line_number == 1 && raw.starts_with(UTF8_BOM) {
            text.push('\u{feff}');
        }
        text.push_str(line.serialized_without_bom);
        line_start_offset = line_start_offset.saturating_add(bytes_read);
        line_number = line_number.saturating_add(1);
    }
}

pub fn parse_filelist_stream<F, C>(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
    on_entry: F,
) -> Result<()>
where
    F: FnMut(PathBuf, Option<bool>),
    C: Fn() -> bool,
{
    parse_filelist_stream_with_max_depth(
        filelist_path,
        root,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
        on_entry,
    )
}

pub fn parse_filelist_stream_with_max_depth<F, C>(
    filelist_path: &Path,
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
    mut on_entry: F,
) -> Result<()>
where
    F: FnMut(PathBuf, Option<bool>),
    C: Fn() -> bool,
{
    read_stream(
        filelist_path,
        root,
        &mut FileListSelection::new((include_files, include_dirs)),
        max_depth,
        None,
        should_cancel,
        |row| {
            if let FileListRow::Entry(path, kind) = row {
                on_entry(path, kind.and_then(|k| k.is_dir));
            }
        },
    )
    .map(|_| ())
}

// A single positive literal must occur in order in its field, hence also
// in the relative path. Drop punctuation (anchors and path separators) and
// never infer a requirement from exclusions or alternatives. Ranking still
// applies the complete query after live kind checks.
fn required_subsequence(query: &str) -> Option<String> {
    if query.contains(['\u{3099}', '\u{309a}']) {
        return None;
    }
    let terms = crate::query::parse_query(query);
    terms
        .include_terms
        .into_iter()
        .chain(terms.exact_terms)
        .filter(|term| !term.value.contains('|'))
        .map(|term| {
            term.value
                .chars()
                .filter(|c| c.is_alphanumeric() && !crate::query::has_kana_decomposition(*c))
                .take(64)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .max_by_key(String::len)
}

// Keep the path and any display hint together through subtree replacement.
// Path-only callers still store a plain PathBuf.
pub(crate) trait HierarchyEntry {
    fn path(&self) -> &Path;
    fn from_filelist(path: PathBuf, kind: Option<crate::entry::EntryKind>) -> Self;
}
impl HierarchyEntry for PathBuf {
    fn path(&self) -> &Path {
        self
    }
    fn from_filelist(path: PathBuf, _: Option<crate::entry::EntryKind>) -> Self {
        path
    }
}

pub(crate) enum FileListRow {
    // Initial allocation only. Nested overrides can change the final length.
    CacheCapacity { rows: usize, projected: bool },
    Entry(PathBuf, Option<crate::entry::EntryKind>),
    // Notify streaming consumers as soon as a hidden child list is found
    // so they can retain the current batch for the eventual replacement.
    NestedReference,
}

impl FileListRow {
    pub(crate) fn is_nested_candidate(&self, filelist: &Path, root: &Path) -> bool {
        match self {
            Self::CacheCapacity { .. } => false,
            Self::NestedReference => true,
            Self::Entry(path, kind) => {
                kind.and_then(|k| k.is_dir) != Some(true)
                    && hierarchy_name_supported(path)
                    && path != filelist
                    && path.parent() != Some(root)
                    && path.starts_with(root)
            }
        }
    }

    pub(super) fn collect_into<T: HierarchyEntry>(self, entries: &mut Vec<T>) {
        if let Self::Entry(path, kind) = self {
            entries.push(T::from_filelist(path, kind));
        }
    }
}

pub(crate) struct GuiRoot<'a> {
    pub(crate) requested: &'a Path,
    // Only a validated flat root may be sent directly. A declined offer
    // hasn't written any rows. A failed write must never be replayed.
    pub(crate) try_send: &'a dyn Fn(&super::CachedFileList) -> Result<bool>,
}

pub(super) enum Projection<'a> {
    Query(&'a str),
    Gui(GuiRoot<'a>),
}

pub(crate) struct FileListSelection {
    pub(super) kinds: (bool, bool),
    pub(super) header: Option<Vec<u8>>,
    pub(super) managed_child: bool,
    resolve_children: bool,
    required: Option<String>,
    folder_references: Option<Vec<PathBuf>>,
    report_capacity: bool,
    pub(crate) from_cache: bool,
}

impl FileListSelection {
    pub(crate) fn stream_hierarchy_level(
        filelist_path: &Path,
        root: &Path,
        kinds: (bool, bool),
        max_depth: MaxDepth,
        should_cancel: impl Fn() -> bool,
        on_entry: impl FnMut(FileListRow),
    ) -> Result<Self> {
        Self::stream_gui_root(
            filelist_path,
            root,
            None,
            kinds,
            max_depth,
            should_cancel,
            on_entry,
        )
    }

    pub(crate) fn stream_gui_root(
        filelist_path: &Path,
        root: &Path,
        gui: Option<GuiRoot<'_>>,
        kinds: (bool, bool),
        max_depth: MaxDepth,
        should_cancel: impl Fn() -> bool,
        on_entry: impl FnMut(FileListRow),
    ) -> Result<Self> {
        let mut selection = Self::hierarchy(kinds);
        selection.report_capacity = true;
        read_stream(
            filelist_path,
            root,
            &mut selection,
            max_depth,
            gui.map(Projection::Gui),
            should_cancel,
            on_entry,
        )?;
        Ok(selection)
    }

    pub(crate) fn apply<T: HierarchyEntry>(
        &self,
        filelist_path: &Path,
        root: &Path,
        entries: &mut Vec<T>,
        max_depth: MaxDepth,
        should_cancel: impl Fn() -> bool,
    ) -> Result<bool> {
        apply_nested_filelist_overrides(
            filelist_path,
            root,
            filelist_modified_time(filelist_path),
            entries,
            self,
            max_depth,
            &should_cancel,
        )
    }

    pub(super) fn new(kinds: (bool, bool)) -> Self {
        Self {
            kinds,
            required: None,
            header: None,
            managed_child: false,
            resolve_children: false,
            folder_references: None,
            report_capacity: false,
            from_cache: false,
        }
    }

    pub(super) fn hierarchy(kinds: (bool, bool)) -> Self {
        // Folder results cannot carry the links to child lists. Keep only
        // those links separately, without rereading the list or probing other paths.
        Self {
            resolve_children: true,
            folder_references: (kinds == (false, true)).then(Vec::new),
            ..Self::new(kinds)
        }
    }

    pub(super) fn discovery_paths<'a, T: HierarchyEntry>(
        &'a self,
        entries: &'a [T],
    ) -> impl Iterator<Item = &'a Path> {
        let entries = if self.folder_references.is_some() {
            &[]
        } else {
            entries
        };
        self.folder_references
            .iter()
            .flatten()
            .map(PathBuf::as_path)
            .chain(entries.iter().map(T::path))
    }

    fn possible(&self, path: &Path, root: &Path) -> bool {
        let Some(required) = &self.required else {
            return true;
        };
        // A child list can replace a whole subtree, even if its own name
        // doesn't match. External paths retain their full resolution rules.
        if hierarchy_name_supported(path) {
            return true;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            return true;
        };
        if relative.as_os_str().is_empty() {
            return true;
        }
        let mut bytes = relative.as_os_str().as_encoded_bytes().iter();
        required
            .bytes()
            .all(|b| bytes.any(|c| c.eq_ignore_ascii_case(&b)))
    }

    // A typed read normally discards missing rows before hierarchy
    // discovery. Keep a switched child discoverable on that path too.
    fn live_kind(
        &self,
        path: &mut PathBuf,
        base: &Path,
        root: &Path,
        cancel: &impl Fn() -> bool,
    ) -> std::io::Result<Option<bool>> {
        let meta = match path.metadata() {
            Ok(meta) => meta,
            Err(error) => {
                if self.resolve_children && error.kind() == std::io::ErrorKind::NotFound {
                    if let Some(peer) =
                        super::filelist_hierarchy::resolve_child(path, base, root, cancel)
                    {
                        *path = peer;
                        return Ok(Some(false));
                    }
                }
                return Err(error);
            }
        };
        Ok(self.selected_kind(path, &meta))
    }

    fn selected_kind(&self, path: &Path, meta: &std::fs::Metadata) -> Option<bool> {
        let file =
            self.kinds.0 || (self.folder_references.is_some() && hierarchy_name_supported(path));
        ((file && meta.is_file()) || (self.kinds.1 && meta.is_dir())).then(|| meta.is_dir())
    }

    fn emit_typed(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        root: &Path,
        on_entry: &mut impl FnMut(FileListRow),
    ) {
        if !is_dir {
            if let Some(references) = &mut self.folder_references {
                if path.parent() != Some(root) && path.starts_with(root) {
                    references.push(path);
                    on_entry(FileListRow::NestedReference);
                }
                return;
            }
        }
        on_entry(FileListRow::Entry(
            path,
            Some(if is_dir {
                crate::entry::EntryKind::dir()
            } else {
                crate::entry::EntryKind::file()
            }),
        ));
    }
}

// Only validated cache rows have a canonical final component for the suffix check.
fn cached_child_candidate(path: &Path, base: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    (bytes.ends_with(b"FileList.txt")
        || bytes.ends_with(b"filelist.txt")
        || bytes.ends_with(CACHE_NAME.as_bytes()))
        && hierarchy_name_supported(path)
        && path.parent() != Some(base)
}

// Some(count) is the pre-query total when no hierarchy pass is needed.
pub(super) fn read_stream(
    filelist_path: &Path,
    root: &Path,
    selection: &mut FileListSelection,
    max_depth: MaxDepth,
    target: Option<Projection<'_>>,
    should_cancel: impl Fn() -> bool,
    mut on_entry: impl FnMut(FileListRow),
) -> Result<Option<usize>> {
    use super::filelist_cache::{lookup_for, Lookup, ReadMode};
    let (batch_query, gui) = match target {
        Some(Projection::Query(query)) => (Some(query), None),
        Some(Projection::Gui(gui)) => (None, Some(gui)),
        None => (None, None),
    };
    let both = selection.kinds == (true, true);
    selection.required = if both {
        None
    } else {
        batch_query.and_then(required_subsequence)
    };
    if both
        || (selection.required.is_some() && max_depth.is_unlimited())
        || super::is_cache_list(filelist_path)
    {
        // The projected count spans all depths. A limited scan needs every
        // cached row to count in-scope candidates before applying the query.
        let projection = if !max_depth.is_unlimited() {
            None
        } else if both {
            batch_query
        } else {
            selection.required.as_deref()
        };
        let base = filelist_path.parent().unwrap_or(root);
        // GUI streams and nested overrides need the saved display hints.
        let mode = if both && !selection.report_capacity && batch_query.is_none() && base == root {
            ReadMode::Paths
        } else {
            ReadMode::Rows(projection)
        };
        match lookup_for(filelist_path, base, mode, &should_cancel)? {
            Some(Lookup::Cached(mut hit)) => {
                selection.from_cache = true;
                selection.header = Some(std::mem::take(&mut hit.header));
                if selection.report_capacity
                    && both
                    && max_depth.is_unlimited()
                    && projection.is_none()
                    && hit.row_count() > 0
                {
                    // Validated cache rows are nonempty, normalized descendants.
                    // Only a flat root can bypass physical paths: a child list
                    // would need the original namespace for hierarchy discovery.
                    let direct = gui.filter(|delivery| {
                        base.as_os_str() == root.as_os_str()
                            && delivery.requested.is_absolute()
                            && !hit.has_child_candidate
                    });
                    on_entry(FileListRow::CacheCapacity {
                        rows: hit.row_count(),
                        projected: direct.is_some(),
                    });
                    if let Some(delivery) = direct {
                        if (delivery.try_send)(&hit)? {
                            if should_cancel() {
                                anyhow::bail!("superseded");
                            }
                            return Ok(Some(hit.row_count()));
                        }
                        for (path, hint) in hit.rows(delivery.requested) {
                            if should_cancel() {
                                anyhow::bail!("superseded");
                            }
                            on_entry(FileListRow::Entry(path, hint));
                        }
                        if should_cancel() {
                            anyhow::bail!("superseded");
                        }
                        return Ok(Some(hit.row_count()));
                    }
                }
                let mut in_scope = 0;
                let mut has_child = false;
                for (mut path, hint) in hit.rows(base) {
                    if should_cancel() {
                        anyhow::bail!("superseded");
                    }
                    if both {
                        if max_depth.includes_path(root, &path) {
                            in_scope += 1;
                            if hit.projected_total.is_none() && !has_child {
                                has_child = cached_child_candidate(&path, base);
                            }
                            on_entry(FileListRow::Entry(path, hint));
                        }
                    } else if max_depth.includes_path(root, &path)
                        && selection.possible(&path, root)
                    {
                        if let Ok(Some(is_dir)) =
                            selection.live_kind(&mut path, base, root, &should_cancel)
                        {
                            selection.emit_typed(path, is_dir, root, &mut on_entry);
                        }
                    }
                }
                if should_cancel() {
                    anyhow::bail!("superseded");
                }
                // A projected read already accounts for every row. Typed reads
                // can retain hidden references outside the emitted entries.
                return Ok(if both && !has_child {
                    Some(hit.projected_total.unwrap_or(in_scope))
                } else {
                    None
                });
            }
            Some(Lookup::Text(bytes)) => {
                let reader = preflight(std::io::Cursor::new(bytes), filelist_path, &should_cancel)?;
                stream_text(
                    reader,
                    filelist_path,
                    root,
                    selection,
                    max_depth,
                    should_cancel,
                    on_entry,
                )?;
                return Ok(None);
            }
            None => {}
        }
    }
    let reader = if selection.managed_child {
        open_managed_child(filelist_path, &should_cancel)?
    } else {
        open_validated_filelist(filelist_path, &should_cancel)?
    };
    stream_text(
        reader,
        filelist_path,
        root,
        selection,
        max_depth,
        should_cancel,
        on_entry,
    )?;
    Ok(None)
}

pub(super) fn entry_line(line: &str) -> Option<&str> {
    let line = line.trim();
    (!line.is_empty() && !line.starts_with('#')).then_some(line)
}

fn stream_text(
    mut reader: impl BufRead,
    filelist_path: &Path,
    root: &Path,
    selection: &mut FileListSelection,
    max_depth: MaxDepth,
    should_cancel: impl Fn() -> bool,
    mut on_entry: impl FnMut(FileListRow),
) -> Result<()> {
    // Keep only the leading settings for hierarchy comparisons. A cached
    // read supplies the same prefix from the verified image.
    let mut header = Vec::new();
    let mut in_header = true;
    let mut raw = Vec::new();
    let mut seen = HashSet::new();
    let filelist_base = filelist_path.parent().unwrap_or(root);
    let mut line_number = 1usize;
    let mut line_start_offset = 0usize;
    loop {
        let bytes_read = read_bounded_raw_line(
            &mut reader,
            &mut raw,
            filelist_path,
            line_number,
            &should_cancel,
        )?;
        if bytes_read == 0 {
            break;
        }
        let validated = validate_filelist_line(
            &raw,
            line_number == 1,
            line_start_offset,
            line_number,
            filelist_path,
        )?;
        line_start_offset = line_start_offset.saturating_add(bytes_read);
        line_number = line_number.saturating_add(1);
        if in_header {
            in_header = super::auto::is_directive(validated.logical);
            if in_header {
                header.extend_from_slice(&raw[..raw.len().min(4100 - header.len())]);
                in_header = header.len() < 4100;
            }
        }
        let Some(line) = entry_line(validated.logical) else {
            continue;
        };
        let candidates = resolve_filelist_entry_candidates(line, filelist_base, root);
        // Multiple spellings are tried in order, stopping at the first live
        // target of the requested kind. Filtering must not change that choice.
        if let [path] = candidates.as_slice() {
            if !selection.possible(path, root) {
                continue;
            }
        }
        // Parent-relative compatibility fallback is for missing child entries.
        // Rejecting a child by depth/kind must never select its parent's file.
        let nested = filelist_base != root;
        if selection.kinds == (true, true) {
            // Keep FileList indexing on the current control fast path: choose the
            // platform-preferred lexical candidate and avoid per-line existence probes
            // in the initial stream.
            if let Some(path) = candidates
                .into_iter()
                .next()
                .filter(|p| max_depth.includes_path(root, p))
            {
                if seen.insert(path.clone()) {
                    on_entry(FileListRow::Entry(path, None));
                }
            }
            continue;
        }

        for mut candidate in candidates {
            if !max_depth.includes_path(root, &candidate) {
                if nested {
                    break;
                }
                continue;
            }
            let kind =
                match selection.live_kind(&mut candidate, filelist_base, root, &should_cancel) {
                    Ok(kind) => kind,
                    Err(err) if !nested || err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => break,
                };
            let Some(is_dir) = kind else {
                if nested {
                    break;
                }
                continue;
            };
            if seen.insert(candidate.clone()) {
                selection.emit_typed(candidate, is_dir, root, &mut on_entry);
            }
            break;
        }
    }
    selection.header = Some(header);
    Ok(())
}

#[cfg(test)]
pub(super) fn probe_text(
    file: impl Read + Seek,
    filelist_path: &Path,
    root: &Path,
    cancel: &impl Fn() -> bool,
) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    stream_text(
        preflight(file, filelist_path, cancel)?,
        filelist_path,
        root,
        &mut FileListSelection::new((true, true)),
        MaxDepth::unlimited(),
        cancel,
        |row| row.collect_into(&mut paths),
    )?;
    Ok(paths)
}

pub(crate) fn resolve_filelist_entry_candidates(
    line: &str,
    filelist_base: &Path,
    root: &Path,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let raw = strip_wrapping_quotes(line);
    if !raw.contains('\\') {
        if raw.is_empty() {
            return candidates;
        }
        let p = Path::new(raw);
        if p.is_absolute() {
            push_unique_candidate(&mut candidates, p.to_path_buf());
            return candidates;
        }

        push_unique_candidate(&mut candidates, filelist_base.join(p));
        if filelist_base != root {
            push_unique_candidate(&mut candidates, root.join(p));
        }
        return candidates;
    }

    let raws = preferred_filelist_raw_candidates(raw);
    for raw in raws {
        if raw.is_empty() {
            continue;
        }
        let p = PathBuf::from(&raw);
        if p.is_absolute() {
            push_unique_candidate(&mut candidates, p.clone());
        } else if looks_like_windows_absolute_path(&raw) {
            #[cfg(windows)]
            {
                push_unique_candidate(&mut candidates, PathBuf::from(&raw));
            }
            #[cfg(not(windows))]
            {
                if let Some(wsl) = windows_path_to_wsl(&raw) {
                    push_unique_candidate(&mut candidates, wsl);
                }
            }
        } else {
            push_unique_candidate(&mut candidates, filelist_base.join(&p));
            if filelist_base != root {
                push_unique_candidate(&mut candidates, root.join(&p));
            }
        }
    }
    candidates
}

fn preferred_filelist_raw_candidates(raw: &str) -> Vec<String> {
    if !raw.contains('\\') {
        return vec![raw.to_string()];
    }

    let normalized = raw.replace('\\', "/");
    #[cfg(windows)]
    {
        if normalized == raw {
            vec![raw.to_string()]
        } else {
            vec![raw.to_string(), normalized]
        }
    }
    #[cfg(not(windows))]
    {
        if normalized == raw {
            vec![raw.to_string()]
        } else {
            vec![normalized, raw.to_string()]
        }
    }
}

fn push_unique_candidate(candidates: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidates.iter().any(|existing| existing == &candidate) {
        candidates.push(candidate);
    }
}

pub(super) fn strip_wrapping_quotes(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &line[1..line.len() - 1]
    } else {
        line
    }
}

pub(super) fn looks_like_windows_absolute_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if raw.starts_with(r"\\") {
        return true;
    }
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

#[cfg(not(windows))]
pub(crate) fn windows_path_to_wsl(raw: &str) -> Option<PathBuf> {
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    let rest = raw[3..].replace('\\', "/");
    Some(PathBuf::from(format!("/mnt/{drive}/{rest}")))
}

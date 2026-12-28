mod filelist_cache;
mod filelist_cache_perf;
mod perf;

#[cfg(not(windows))]
use super::filelist_reader::windows_path_to_wsl;
use super::filelist_reader::{
    open_validated_filelist, resolve_filelist_entry_candidates, validate_filelist_encoding,
};
use super::filelist_writer::{
    annotate_write_target_error, execute_filelist_write_plan_with, filelist_modified_time,
    finalize_ancestor_filelist_discovery, normalize_filelist_entry_for_text_compare,
    sort_and_deduplicate_filelist_candidates_by, visit_ancestor_directories,
    write_filelist_target_atomically, write_filelist_target_with_sync_for_test,
    FileListReplacementPhase,
};
use super::*;
use anyhow::Context;
use std::collections::HashSet;
use std::fs;
use std::io::BufRead;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static TEMP_DIR_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

#[test]
fn empty_kind_scope_returns_before_filelist_discovery_regression() {
    let temp = TempDir::new("empty-scope-no-discovery");
    fs::write(temp.path().join("FileList.txt"), "candidate.txt\n").expect("write FileList fixture");

    let result = build_index_with_metadata_cancellable_and_max_depth(
        temp.path(),
        true,
        false,
        false,
        MaxDepth::unlimited(),
        || panic!("empty scope must not enter discovery or cancellation"),
    )
    .expect("empty scope result");

    assert!(result.entries.is_empty());
    assert_eq!(result.source, IndexSource::None);
}

pub(super) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(super) fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let sequence = TEMP_DIR_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "fff-rs-{label}-{}-{nonce}-{sequence}",
            std::process::id(),
        ));
        fs::create_dir_all(&path).expect("create temporary directory");
        Self { path }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn test_root(name: &str) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("fff-rs-{name}-{nonce}"))
}

fn test_fixture_ancestor_boundary(root: &Path) -> PathBuf {
    let fixture = root
        .ancestors()
        .find(|ancestor| {
            ancestor
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("fff-rs-"))
        })
        .expect("FileList tests must run below an fff-rs fixture root");
    fixture
        .parent()
        .expect("fixture root must have a parent")
        .to_path_buf()
}

fn plan_filelist_write(
    root: &Path,
    entries: &[PathBuf],
    options: FileListWriteOptions,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>> {
    let boundary = test_fixture_ancestor_boundary(root);
    super::filelist_writer::plan_filelist_write_cancellable_with_ancestor_boundary(
        root,
        entries,
        options,
        &boundary,
        &|| false,
    )
}

fn plan_filelist_write_cancellable<C>(
    root: &Path,
    entries: &[PathBuf],
    options: FileListWriteOptions,
    should_cancel: &C,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>>
where
    C: Fn() -> bool,
{
    let boundary = test_fixture_ancestor_boundary(root);
    super::filelist_writer::plan_filelist_write_cancellable_with_ancestor_boundary(
        root,
        entries,
        options,
        &boundary,
        should_cancel,
    )
}

fn write_filelist(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
) -> anyhow::Result<PathBuf> {
    write_filelist_cancellable(root, entries, filename, propagate_to_ancestors, &|| false)
}

fn write_filelist_cancellable<C>(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
    should_cancel: &C,
) -> anyhow::Result<PathBuf>
where
    C: Fn() -> bool,
{
    let boundary = test_fixture_ancestor_boundary(root);
    super::filelist_writer::write_filelist_cancellable_with_ancestor_boundary(
        root,
        entries,
        filename,
        propagate_to_ancestors,
        &boundary,
        should_cancel,
    )
}

fn sleep_for_timestamp_tick() {
    std::thread::sleep(Duration::from_millis(1100));
}

fn canonical_or_original(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    canonical_or_original(left) == canonical_or_original(right)
}

fn contains_path<T: AsRef<Path>>(entries: &[T], expected: &Path) -> bool {
    entries
        .iter()
        .any(|entry| same_path(entry.as_ref(), expected))
}

fn expected_backslash_relative_path(root: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        root.join(r"nested\item.txt")
    }
    #[cfg(not(windows))]
    {
        root.join("nested/item.txt")
    }
}

fn assert_filelist_source_matches(source: &IndexSource, expected: &Path) {
    match source {
        IndexSource::FileList(actual) => {
            assert!(
                same_path(actual, expected),
                "unexpected FileList source: actual={} expected={}",
                actual.display(),
                expected.display()
            );
        }
        other => panic!("expected FileList source, got {other:?}"),
    }
}

#[test]
fn find_filelist_prefers_uppercase_name() {
    let root = test_root("find-upper");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("FileList.txt"), "a.txt\n").expect("write upper");
    fs::write(root.join("filelist.txt"), "b.txt\n").expect("write lower");

    let found = find_filelist(&root).expect("find filelist");
    assert_eq!(
        found.file_name().and_then(|s| s.to_str()),
        Some("FileList.txt")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn find_filelist_accepts_lowercase_name() {
    let root = test_root("find-lower");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("filelist.txt"), "a.txt\n").expect("write lower");

    let found = find_filelist(&root).expect("find filelist");
    assert!(same_path(&found, &root.join("filelist.txt")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn find_filelist_uses_lexical_precedence_for_noncanonical_variants_when_supported() {
    let root = test_root("find-noncanonical-precedence");
    fs::create_dir_all(&root).expect("create dir");
    let lexical_first = root.join("FILELIST.TXT");
    let lexical_later = root.join("FiLeLiSt.TxT");
    fs::write(&lexical_later, "later.txt\n").expect("write later variant");
    fs::write(&lexical_first, "first.txt\n").expect("write first variant");

    if fs::canonicalize(&lexical_first).expect("canonicalize first")
        == fs::canonicalize(&lexical_later).expect("canonicalize later")
    {
        let _ = fs::remove_dir_all(&root);
        return;
    }

    let found = find_filelist(&root).expect("find case variant");
    assert_eq!(found, lexical_first);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_filelist_resolves_relative_and_absolute_paths() {
    let root = test_root("parse");
    fs::create_dir_all(&root).expect("create dir");
    let rel_file = root.join("alpha.txt");
    let abs_file = root.join("beta.txt");
    let missing = root.join("missing.txt");
    fs::write(&rel_file, "x").expect("write rel");
    fs::write(&abs_file, "y").expect("write abs");
    let filelist = root.join("FileList.txt");
    fs::write(
        &filelist,
        format!(
            "# comment\nalpha.txt\n{}\nmissing.txt\n",
            abs_file.display()
        ),
    )
    .expect("write filelist");

    let parsed = parse_filelist(&filelist, &root, true, true).expect("parse filelist");
    assert!(parsed.contains(&rel_file));
    assert!(parsed.contains(&abs_file));
    assert!(parsed.contains(&missing));
    assert_eq!(parsed.len(), 3);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_uses_filelist_when_present() {
    let root = test_root("build-filelist");
    fs::create_dir_all(&root).expect("create dir");
    let listed = root.join("listed.txt");
    let hidden = root.join("hidden.txt");
    fs::write(&listed, "ok").expect("write listed");
    fs::write(&hidden, "no").expect("write hidden");
    fs::write(root.join("FileList.txt"), "listed.txt\n").expect("write filelist");

    let out = build_index(&root, true, true, true).expect("build index");
    assert!(contains_path(&out, &listed));
    assert!(!contains_path(&out, &hidden));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_walks_when_filelist_missing() {
    let root = test_root("build-walker");
    let nested = root.join("dir");
    fs::create_dir_all(&nested).expect("create nested dir");
    let file = nested.join("app.py");
    fs::write(&file, "print('hi')").expect("write file");

    let out = build_index(&root, true, true, true).expect("build index");
    assert!(contains_path(&out, &file));
    assert!(contains_path(&out, &nested));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc006a_build_index_cancellable_reports_filelist_cancellation() {
    let root = test_root("build-filelist-cancel");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("FileList.txt"), "listed.txt\n").expect("write filelist");
    let checks = AtomicUsize::new(0);

    let err = build_index_cancellable(&root, true, true, true, || {
        checks.fetch_add(1, Ordering::Relaxed) >= 2
    })
    .expect_err("FileList indexing should be cancellable");

    assert!(is_index_build_cancelled(&err));
    assert!(checks.load(Ordering::Relaxed) >= 3);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc006a_build_index_cancellable_reports_walker_cancellation() {
    let root = test_root("build-walker-cancel");
    fs::create_dir_all(root.join("nested")).expect("create nested dir");
    fs::write(root.join("nested").join("item.txt"), "x").expect("write file");
    let checks = AtomicUsize::new(0);

    let err = build_index_cancellable(&root, false, true, true, || {
        checks.fetch_add(1, Ordering::Relaxed) >= 2
    })
    .expect_err("walker indexing should be cancellable");

    assert!(is_index_build_cancelled(&err));
    assert!(checks.load(Ordering::Relaxed) >= 3);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc006a_walk_entries_stream_cancellable_stops_before_callback() {
    let root = test_root("walk-stream-cancel");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("item.txt"), "x").expect("write file");
    let callbacks = AtomicUsize::new(0);

    let result = walk_entries_stream_cancellable(
        &root,
        true,
        true,
        || true,
        |_path| {
            callbacks.fetch_add(1, Ordering::Relaxed);
        },
    );

    assert_eq!(result, Err(WalkCancelled));
    assert_eq!(callbacks.load(Ordering::Relaxed), 0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_with_metadata_reports_filelist_source() {
    let root = test_root("source-filelist");
    fs::create_dir_all(&root).expect("create dir");
    let listed = root.join("listed.txt");
    fs::write(&listed, "ok").expect("write listed");
    fs::write(root.join("filelist.txt"), "listed.txt\n").expect("write filelist");

    let out = build_index_with_metadata(&root, true, true, true).expect("build index");
    assert_filelist_source_matches(&out.source, &root.join("filelist.txt"));
    assert!(contains_path(&out.entries, &listed));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_with_metadata_reports_walker_source() {
    let root = test_root("source-walker");
    fs::create_dir_all(root.join("sub")).expect("create sub");

    let out = build_index_with_metadata(&root, true, true, true).expect("build index");
    assert!(matches!(out.source, IndexSource::Walker));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn walkers_are_separated_for_files_and_dirs() {
    let root = test_root("walk-separate");
    let folder = root.join("docs");
    fs::create_dir_all(&folder).expect("create folder");
    let file = folder.join("a.txt");
    fs::write(&file, "x").expect("write file");

    let files = walk_files(&root);
    let dirs = walk_dirs(&root);
    assert!(files.contains(&file));
    assert!(!files.contains(&folder));
    assert!(dirs.contains(&folder));
    assert!(!dirs.contains(&file));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_can_disable_filelist() {
    let root = test_root("disable-filelist");
    fs::create_dir_all(&root).expect("create dir");
    let listed = root.join("listed.txt");
    let extra = root.join("extra.txt");
    fs::write(&listed, "ok").expect("write listed");
    fs::write(&extra, "ok").expect("write extra");
    fs::write(root.join("FileList.txt"), "listed.txt\n").expect("write filelist");

    let out = build_index_with_metadata(&root, false, true, true).expect("build index");
    assert!(matches!(out.source, IndexSource::Walker));
    assert!(contains_path(&out.entries, &listed));
    assert!(contains_path(&out.entries, &extra));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_bulk_filelist_keeps_first_spelling_after_lexical_normalization() {
    let temp = TempDir::new("writer-compat");
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    let canonical = root.canonicalize().unwrap();
    let mut entries = vec![
        root.join("資料").join("a.txt"),
        root.join("資料/./a.txt"),
        root.join("sub/../second"),
        root.join("second"),
        root.join("third"),
        root.join("sub//fourth/"),
        root.join("sub").join("fourth"),
        root.join("../outside"),
        temp.path().join("root-other/item"),
        canonical.join("資料").join("a.txt"),
        root.join(" spaced "),
        root.join("line\nbreak"),
        root.clone(),
    ];
    #[cfg(unix)]
    entries
        .push(root.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"bad\xff")));
    #[cfg(windows)]
    entries.push(
        root.join(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xd800])),
    );
    entries.push(root.join("last"));
    for basis in [root.clone(), root.join(""), canonical] {
        let resolved = basis.canonicalize().unwrap();
        let mut seen = HashSet::new();
        let mut expected = String::new();
        for entry in &entries {
            let line =
                super::filelist_writer::filelist_line_for_entry(entry, &basis, Some(&resolved));
            if seen.insert(line.clone()) {
                if line.ends_with(" spaced ") {
                    expected.push_str(&format!("\"{line}\""));
                } else {
                    expected.push_str(&line);
                }
                expected.push('\n');
            }
        }
        assert_eq!(build_filelist_text(&entries, &basis), expected);
        assert_eq!(build_filelist_text(&[], &basis), "");
    }
}

#[test]
fn build_filelist_text_uses_relative_paths_when_possible() {
    let root = test_root("filelist-text");
    let folder = root.join("a");
    fs::create_dir_all(&folder).expect("create folder");
    let file = folder.join("b.txt");
    fs::write(&file, "x").expect("write file");

    let text = build_filelist_text(&[file.clone(), folder.clone()], &root);
    assert!(text.contains(&format!("a{}b.txt", std::path::MAIN_SEPARATOR)));
    assert!(text.contains("a\n"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn write_filelist_writes_file() {
    let root = test_root("write-filelist");
    let folder = root.join("x");
    fs::create_dir_all(&folder).expect("create folder");
    let file = folder.join("run.exe");
    fs::write(&file, "bin").expect("write file");

    let out = write_filelist(&root, &[file.clone(), folder.clone()], "FileList.txt", true)
        .expect("write");
    assert!(out.exists());
    let content = fs::read_to_string(&out).expect("read filelist");
    assert!(content.contains(&format!("x{}run.exe", std::path::MAIN_SEPARATOR)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_bounded_ancestor_plan_stays_inside_fixture_and_preserves_propagation() {
    let outer = test_root("bounded-ancestor-regression");
    let fixture = outer.join("fixture");
    let parent = fixture.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create child root");

    let outside_filelist = outer.join("FileList.txt");
    let fixture_filelist = fixture.join("FileList.txt");
    let parent_filelist = parent.join("FileList.txt");
    fs::write(&outside_filelist, b"outside-sentinel\n").expect("write outside sentinel");
    fs::write(&fixture_filelist, b"fixture-existing.txt\n").expect("write fixture filelist");
    fs::write(&parent_filelist, b"parent-existing.txt\n").expect("write parent filelist");
    let outside_before = fs::read(&outside_filelist).expect("read outside sentinel");
    let outside_mtime = fs::metadata(&outside_filelist)
        .and_then(|metadata| metadata.modified())
        .expect("outside mtime");

    let entry = root.join("src/main.rs");
    fs::create_dir_all(entry.parent().expect("entry parent")).expect("create src");
    fs::write(&entry, b"fn main() {}\n").expect("write entry");

    let plan = super::filelist_writer::plan_filelist_write_cancellable_with_ancestor_boundary(
        &root,
        &[entry],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
        &outer,
        &|| false,
    )
    .expect("bounded plan");

    assert!(plan
        .targets()
        .iter()
        .all(|target| target.path.starts_with(&fixture)));
    assert!(plan
        .targets()
        .iter()
        .any(|target| target.path == fixture_filelist));
    assert!(plan
        .targets()
        .iter()
        .any(|target| target.path == parent_filelist));

    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Completed);
    assert!(fs::read_to_string(&fixture_filelist)
        .expect("read fixture filelist")
        .contains("child"));
    assert!(fs::read_to_string(&parent_filelist)
        .expect("read parent filelist")
        .contains("child"));
    assert_eq!(
        fs::read(&outside_filelist).expect("read outside after"),
        outside_before
    );
    assert_eq!(
        fs::metadata(&outside_filelist)
            .and_then(|metadata| metadata.modified())
            .expect("outside mtime after"),
        outside_mtime
    );
    let _ = fs::remove_dir_all(&outer);
}

#[test]
fn write_filelist_appends_child_filelist_to_ancestor_filelists_without_touching_mtime() {
    let top = test_root("write-filelist-propagate");
    let parent = top.join("parent");
    let root = parent.join("child");
    let sibling = parent.join("keep.txt");
    fs::create_dir_all(&root).expect("create child root");
    fs::write(&sibling, "keep").expect("write sibling");
    let parent_filelist = parent.join("FileList.txt");
    fs::write(&parent_filelist, "keep.txt\n").expect("write parent filelist");
    sleep_for_timestamp_tick();
    let before_modified = filelist_modified_time(&parent_filelist).expect("mtime before");

    let child_entry = root.join("src/main.rs");
    fs::create_dir_all(child_entry.parent().expect("child parent")).expect("create src");
    fs::write(&child_entry, "fn main() {}").expect("write child entry");

    let out = write_filelist(&root, &[child_entry], "FileList.txt", true).expect("write child");

    let parent_content = fs::read_to_string(&parent_filelist).expect("read parent filelist");
    assert!(parent_content.contains("keep.txt"));
    assert!(parent_content.contains(&format!("child{}FileList.txt", std::path::MAIN_SEPARATOR)));
    let after_modified = filelist_modified_time(&parent_filelist).expect("mtime after");
    assert_eq!(after_modified, before_modified);

    let parsed_parent =
        parse_filelist(&parent_filelist, &parent, true, true).expect("parse parent filelist");
    assert!(contains_path(&parsed_parent, &out));
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn write_filelist_does_not_duplicate_existing_ancestor_child_reference() {
    let top = test_root("write-filelist-propagate-dedup");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create child root");
    let child_entry = root.join("src/main.rs");
    fs::create_dir_all(child_entry.parent().expect("child parent")).expect("create src");
    fs::write(&child_entry, "fn main() {}").expect("write child entry");
    let child_filelist = root.join("FileList.txt");
    let parent_filelist = parent.join("FileList.txt");
    fs::create_dir_all(&parent).expect("create parent");
    fs::write(
        &parent_filelist,
        format!("./child{}FileList.txt\n", std::path::MAIN_SEPARATOR),
    )
    .expect("write parent filelist");

    write_filelist(&root, &[child_entry], "FileList.txt", true).expect("write child");

    let parent_content = fs::read_to_string(&parent_filelist).expect("read parent filelist");
    assert_eq!(
        parent_content
            .lines()
            .filter(|line| line.contains("child") && line.contains("FileList.txt"))
            .count(),
        1
    );
    let parsed_parent =
        parse_filelist(&parent_filelist, &parent, true, true).expect("parse parent filelist");
    assert!(contains_path(&parsed_parent, &child_filelist));
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn ancestor_filelist_propagation_needed_skips_already_referenced_child() {
    let top = test_root("ancestor-propagation-needed-skip");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create child root");
    fs::write(
        parent.join("FileList.txt"),
        format!("./child{}FileList.txt\n", std::path::MAIN_SEPARATOR),
    )
    .expect("write parent filelist");

    assert!(!ancestor_filelist_propagation_needed(&root));
    let _ = fs::remove_dir_all(&top);
}

#[cfg(not(windows))]
#[test]
fn ancestor_confirmation_uses_existing_lowercase_root_target_regression() {
    let parent = test_root("ancestor-existing-lowercase-target");
    let root = parent.join("child");
    let _ = fs::remove_dir_all(&parent);
    fs::create_dir_all(&root).expect("create child root");
    fs::write(root.join("filelist.txt"), "child-entry\n").expect("write lowercase FileList");
    fs::write(parent.join("FileList.txt"), "child/filelist.txt\n")
        .expect("write ancestor FileList");

    assert!(
        !ancestor_filelist_propagation_needed(&root),
        "confirmation must use the lowercase target selected by the write plan"
    );
    let _ = fs::remove_dir_all(&parent);
}

#[cfg(not(windows))]
#[test]
fn ancestor_confirmation_rejects_reference_to_nonselected_canonical_target_regression() {
    let parent = test_root("ancestor-nonselected-canonical-target");
    let root = parent.join("child");
    let _ = fs::remove_dir_all(&parent);
    fs::create_dir_all(&root).expect("create child root");
    fs::write(root.join("filelist.txt"), "child-entry\n").expect("write lowercase FileList");
    fs::write(parent.join("FileList.txt"), "child/FileList.txt\n")
        .expect("write ancestor FileList");

    assert!(
        ancestor_filelist_propagation_needed(&root),
        "a differently-cased nonexistent target must not suppress confirmation"
    );
    let _ = fs::remove_dir_all(&parent);
}

#[test]
fn normalize_filelist_entry_for_text_compare_collapses_relative_variants() {
    assert_eq!(
        normalize_filelist_entry_for_text_compare("./child\\FileList.txt"),
        Some("child/FileList.txt".to_string())
    );
    assert_eq!(
        normalize_filelist_entry_for_text_compare("\"child/FileList.txt\""),
        Some("child/FileList.txt".to_string())
    );
    assert_eq!(
        normalize_filelist_entry_for_text_compare("child/./nested/../FileList.txt"),
        Some("child/FileList.txt".to_string())
    );
}

#[test]
fn visit_ancestor_directories_stops_when_callback_requests_break() {
    let path = PathBuf::from("/tmp/flistwalker/a/b/c");
    let mut visited = Vec::new();

    visit_ancestor_directories(path.as_path(), |ancestor| {
        visited.push(ancestor.to_path_buf());
        ancestor != Path::new("/tmp/flistwalker/a")
    });

    assert_eq!(
        visited,
        vec![
            PathBuf::from("/tmp/flistwalker/a/b"),
            PathBuf::from("/tmp/flistwalker/a")
        ]
    );
}

#[test]
fn tc048_incomplete_ancestor_scan_discards_partial_candidates_and_stops_before_parent() {
    let direct_upper = PathBuf::from("/fixture/parent/FileList.txt");
    let direct_lower = PathBuf::from("/fixture/parent/filelist.txt");
    let partial_variant = PathBuf::from("/fixture/parent/FiLeLiSt.TxT");
    let directory = Path::new("/fixture/parent");

    for kind in [
        std::io::ErrorKind::PermissionDenied,
        std::io::ErrorKind::Other,
    ] {
        let discovery = finalize_ancestor_filelist_discovery(
            vec![direct_lower.clone(), direct_upper.clone()],
            Err((
                vec![partial_variant.clone()],
                std::io::Error::new(kind, "injected scan failure"),
            )),
        );

        let expected = if cfg!(windows) {
            vec![direct_upper.clone()]
        } else {
            vec![direct_upper.clone(), direct_lower.clone()]
        };
        assert_eq!(discovery.candidates, expected);
        assert_eq!(discovery.next_ancestor(directory), None);
    }
}

#[test]
fn tc048_complete_ancestor_scan_keeps_deterministic_variants_and_continues() {
    let direct = PathBuf::from("/fixture/parent/FileList.txt");
    let lexical_first = PathBuf::from("/fixture/parent/FILELIST.TXT");
    let lexical_second = PathBuf::from("/fixture/parent/FiLeLiSt.TxT");
    let directory = Path::new("/fixture/parent");

    let discovery = finalize_ancestor_filelist_discovery(
        vec![direct.clone()],
        Ok(vec![
            lexical_second.clone(),
            direct.clone(),
            lexical_first.clone(),
        ]),
    );

    let expected = if cfg!(windows) {
        vec![direct]
    } else {
        vec![direct, lexical_first, lexical_second]
    };
    assert_eq!(discovery.candidates, expected);
    assert_eq!(
        discovery.next_ancestor(directory),
        Some(Path::new("/fixture"))
    );
}

#[test]
fn tc165_case_insensitive_aliases_are_deduplicated_by_resolved_identity() {
    let upper = PathBuf::from("/fixture/parent/FileList.txt");
    let lower = PathBuf::from("/fixture/parent/filelist.txt");
    let variant = PathBuf::from("/fixture/parent/FILELIST.TXT");
    let resolved = PathBuf::from("/resolved/parent/FileList.txt");
    let mut candidates = vec![lower, variant, upper.clone()];

    sort_and_deduplicate_filelist_candidates_by(&mut candidates, |_| resolved.clone());

    assert_eq!(candidates, vec![upper]);
}

#[test]
fn annotate_write_target_error_adds_permission_hint() {
    let path = PathBuf::from(r"C:\FileList.txt");
    let err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "os error 5");
    let msg = annotate_write_target_error(&path, err).to_string();
    assert!(msg.contains("permission denied while writing"));
    assert!(msg.contains(r"C:\FileList.txt"));
    assert!(msg.contains("UAC"));
}

#[test]
fn build_filelist_text_keeps_lexical_relative_for_missing_entry() {
    let root = test_root("filelist-text-missing");
    fs::create_dir_all(&root).expect("create dir");
    let missing = root.join("missing.txt");

    let text = build_filelist_text(&[missing], &root);

    assert_eq!(text, "missing.txt\n");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_filelist_text_deduplicates_lexically_equivalent_relative_paths() {
    let root = test_root("filelist-text-lexical-dedup");
    fs::create_dir_all(root.join("a")).expect("create a dir");
    fs::write(root.join("b.txt"), "x").expect("write b");

    let p1 = root.join("a").join("..").join("b.txt");
    let p2 = root.join("b.txt");
    let text = build_filelist_text(&[p1, p2], &root);

    assert_eq!(text, "b.txt\n");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_and_write_filelist() {
    let root = test_root("parse-write");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).expect("create dir");
    fs::write(root.join("src/main.rs"), "fn main(){}").expect("write");

    let out = write_filelist(&root, &[root.join("src/main.rs")], "FileList.txt", true)
        .expect("write filelist");
    let parsed = parse_filelist(&out, &root, true, true).expect("parse filelist");
    assert_eq!(parsed.len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn write_filelist_cancellable_stops_before_replacing_output() {
    let root = test_root("write-filelist-cancel");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create dir");
    let existing = root.join("FileList.txt");
    fs::write(&existing, "old.txt\n").expect("write existing filelist");

    let err = write_filelist_cancellable(
        &root,
        &[root.join("src/main.rs")],
        "FileList.txt",
        false,
        &|| true,
    )
    .expect_err("canceled write should fail");

    assert!(err.to_string().contains("canceled"));
    let content = fs::read_to_string(&existing).expect("read existing filelist");
    assert_eq!(content, "old.txt\n");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_plan_uses_deterministic_root_filename_precedence() {
    let root = test_root("tc165-name-precedence");
    fs::create_dir_all(&root).expect("create root");
    let upper = root.join("FileList.txt");
    let _lower = root.join("filelist.txt");
    let _variant = root.join("FILELIST.TXT");
    fs::write(&upper, "upper-old\n").expect("write upper");
    fs::write(&_lower, "lower-old\n").expect("write lower");
    fs::write(&_variant, "variant-old\n").expect("write variant");
    let entry = root.join("new.txt");

    let plan = plan_filelist_write(
        &root,
        &[entry],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    assert_eq!(plan.root_target(), upper.as_path());
    assert_eq!(plan.targets().len(), 1);
    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.exit_code(), 0);
    assert_eq!(fs::read_to_string(&upper).expect("read upper"), "new.txt\n");
    // macOS volumes are commonly case-insensitive, so these spellings can
    // resolve to the same physical entry even though they are distinct paths
    // on Linux. Only require the lower-priority files to remain unchanged
    // when the filesystem actually keeps them distinct.
    if fs::canonicalize(&_lower).expect("canonicalize lower")
        != fs::canonicalize(&upper).expect("canonicalize upper")
    {
        assert_eq!(
            fs::read_to_string(&_lower).expect("read lower"),
            "lower-old\n"
        );
    }
    if fs::canonicalize(&_variant).expect("canonicalize variant")
        != fs::canonicalize(&upper).expect("canonicalize upper")
    {
        assert_eq!(
            fs::read_to_string(&_variant).expect("read variant"),
            "variant-old\n"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_root_overwrite_without_consent_has_zero_writes() {
    let root = test_root("tc165-overwrite-denied");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "old.txt\n").expect("write target");

    let report = plan_filelist_write(
        &root,
        &[root.join("new.txt")],
        FileListWriteOptions::default(),
    )
    .expect_err("overwrite must require consent");

    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.root_target, target);
    assert_eq!(report.failed[0].path, report.root_target);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "old.txt\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_preflight_report_preserves_selected_lowercase_root_target() {
    let root = test_root("tc165-lowercase-report");
    fs::create_dir_all(&root).expect("create root");
    let lower = root.join("filelist.txt");
    fs::write(&lower, "old.txt\n").expect("write lower target");

    let report = plan_filelist_write(
        &root,
        &[root.join("new.txt")],
        FileListWriteOptions::default(),
    )
    .expect_err("lowercase root overwrite must require consent");

    assert_eq!(report.root_target, lower);
    assert_eq!(report.failed[0].path, report.root_target);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_ancestor_opt_out_leaves_ancestor_unchanged() {
    let top = test_root("tc165-ancestor-denied");
    let root = top.join("child");
    fs::create_dir_all(&root).expect("create root");
    let parent = top.join("FileList.txt");
    fs::write(&parent, "keep.txt\n").expect("write parent");

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions::default(),
    )
    .expect("root-only plan");
    assert_eq!(plan.targets().len(), 1);
    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.exit_code(), 0);
    assert_eq!(
        fs::read_to_string(&parent).expect("read parent"),
        "keep.txt\n"
    );
    assert!(root.join("FileList.txt").exists());
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc161_tc165_ancestor_append_never_discards_an_edit_during_planning() {
    // Inject the same-size edit at each cancellation point. Planning may
    // incorporate the edit or reject a stale plan, never overwrite the edit.
    let mut checkpoints = 0;
    for inject in 0.. {
        if inject > checkpoints {
            break;
        }
        let tmp = TempDir::new("ancestor-snapshot");
        let root = tmp.path().join("child");
        fs::create_dir(&root).unwrap();
        let parent = tmp.path().join("FileList.txt");
        fs::write(&parent, "old.txt\n").unwrap();
        let calls = std::cell::Cell::new(0);
        let plan = super::filelist_writer::plan_filelist_write_cancellable_with_ancestor_boundary(
            &root,
            &[root.join("item")],
            FileListWriteOptions {
                allow_root_overwrite: false,
                propagate_to_ancestors: true,
            },
            tmp.path().parent().unwrap(),
            &|| {
                calls.set(calls.get() + 1);
                if calls.get() == inject {
                    fs::write(&parent, "new.txt\n").unwrap();
                }
                false
            },
        )
        .unwrap();
        if inject == 0 {
            checkpoints = calls.get();
            assert!(checkpoints > 0);
            continue;
        }
        let report = execute_filelist_write_plan(&plan, &|| false);
        let text = fs::read_to_string(&parent).unwrap();
        assert!(text.starts_with("new.txt\n"), "checkpoint {inject}: {text}");
        if plan.targets().len() == 1 {
            // SP-001: failed ancestor preparation stops propagation only.
            assert_eq!(report.status, FileListWriteStatus::Completed);
            assert_eq!(text, "new.txt\n");
        } else if report.status == FileListWriteStatus::Completed {
            assert!(text.contains("child"));
        } else {
            assert!(report.committed.is_empty());
            assert_eq!(text, "new.txt\n");
        }
    }
}

#[test]
fn tc165_plan_materializes_all_ancestor_targets_before_execution() {
    let top = test_root("tc165-multi-ancestor");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create root");
    let top_filelist = top.join("FileList.txt");
    let parent_filelist = parent.join("FileList.txt");
    fs::write(&top_filelist, "parent/keep.txt\n").expect("write top");
    fs::write(&parent_filelist, "keep.txt\n").expect("write parent");

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan all targets");
    assert_eq!(plan.targets().len(), 3);
    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.exit_code(), 0);
    assert_eq!(report.committed.len(), 3);
    assert!(fs::read_to_string(&parent_filelist)
        .expect("read parent")
        .contains("child"));
    assert!(fs::read_to_string(&top_filelist)
        .expect("read top")
        .contains("parent"));
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc165_plan_orders_ancestors_before_the_root_commit_point() {
    let top = test_root("tc165-root-commit-point-order");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create root");
    fs::write(top.join("FileList.txt"), "top-old\n").expect("write top FileList");
    fs::write(parent.join("FileList.txt"), "parent-old\n").expect("write parent FileList");

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");

    assert_eq!(plan.targets().len(), 3);
    assert!(plan.targets()[..2]
        .iter()
        .all(|target| target.kind == FileListWriteTargetKind::Ancestor));
    assert_eq!(
        plan.targets().last().map(|target| target.kind),
        Some(FileListWriteTargetKind::Root)
    );
    let _ = fs::remove_dir_all(&top);
}

fn filelist_permission_signature(path: &Path) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).expect("metadata").permissions().mode()
    }
    #[cfg(not(unix))]
    {
        u32::from(
            fs::metadata(path)
                .expect("metadata")
                .permissions()
                .readonly(),
        )
    }
}

#[test]
fn tc165_hard_abort_child_after_first_filelist_commit() {
    let Some(root) = std::env::var_os("FLISTWALKER_FILELIST_ABORT_FIXTURE_ROOT") else {
        return;
    };
    let root = PathBuf::from(root);
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan abort fixture");
    let _ = execute_filelist_write_plan(&plan, &|| false);
    panic!("abort injection did not terminate the child process");
}

#[test]
fn tc165_hard_abort_before_root_preserves_state_and_retry_converges() {
    let top = TempDir::new("tc165-hard-abort-convergence");
    let root = top.path().join("child");
    fs::create_dir_all(&root).expect("create root");
    let root_filelist = root.join("FileList.txt");
    let parent_filelist = top.path().join("FileList.txt");
    fs::write(&root_filelist, b"root-old\n").expect("write root FileList");
    fs::write(&parent_filelist, b"\xEF\xBB\xBFparent-old\r\n")
        .expect("write BOM/CRLF parent FileList");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&parent_filelist, fs::Permissions::from_mode(0o640))
            .expect("set parent permissions");
    }
    let expected_modified = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&parent_filelist)
        .expect("open parent FileList")
        .set_times(fs::FileTimes::new().set_modified(expected_modified))
        .expect("set parent mtime");
    let expected_permissions = filelist_permission_signature(&parent_filelist);

    let helper = "indexer::tests::tc165_hard_abort_child_after_first_filelist_commit";
    let status = Command::new(std::env::current_exe().expect("test executable"))
        .arg("--exact")
        .arg(helper)
        .env("FLISTWALKER_FILELIST_ABORT_FIXTURE_ROOT", &root)
        .env("FLISTWALKER_TEST_ABORT_AFTER_FILELIST_COMMITS", "1")
        .status()
        .expect("run abort child");
    assert!(!status.success(), "child must terminate by injected abort");

    assert_eq!(
        fs::read(&root_filelist).expect("read root after abort"),
        b"root-old\n"
    );
    let expected_reference = format!("child{}FileList.txt\n", std::path::MAIN_SEPARATOR);
    assert_eq!(
        fs::read(&parent_filelist).expect("read parent after abort"),
        format!("parent-old\r\n{expected_reference}").as_bytes()
    );
    assert_eq!(
        fs::metadata(&parent_filelist)
            .and_then(|metadata| metadata.modified())
            .expect("parent mtime after abort"),
        expected_modified
    );
    assert_eq!(
        filelist_permission_signature(&parent_filelist),
        expected_permissions
    );

    let retry = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan retry");
    let report = execute_filelist_write_plan(&retry, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Completed);
    assert_eq!(
        fs::read_to_string(&root_filelist).expect("read converged root"),
        "entry.txt\n"
    );
    assert_eq!(
        fs::read(&parent_filelist).expect("read converged parent"),
        format!("parent-old\r\n{expected_reference}").as_bytes()
    );
    assert_eq!(
        fs::metadata(&parent_filelist)
            .and_then(|metadata| metadata.modified())
            .expect("parent mtime after retry"),
        expected_modified
    );
    assert_eq!(
        filelist_permission_signature(&parent_filelist),
        expected_permissions
    );
}

#[test]
fn tc165_post_replace_sync_failure_rolls_back_the_current_target() {
    for fail_at in 0..=1 {
        let top = TempDir::new(&format!("tc165-post-replace-sync-{fail_at}"));
        let root = top.path().join("child");
        fs::create_dir_all(&root).expect("create root");
        let root_filelist = root.join("FileList.txt");
        let parent_filelist = top.path().join("FileList.txt");
        fs::write(&root_filelist, "root-old\n").expect("write root FileList");
        fs::write(&parent_filelist, "parent-old\n").expect("write parent FileList");
        let plan = plan_filelist_write(
            &root,
            &[root.join("entry.txt")],
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: true,
            },
        )
        .expect("plan");

        let commit_calls = AtomicUsize::new(0);
        let report = execute_filelist_write_plan_with(
            &plan,
            &|| false,
            &mut |target, bytes, phase, fingerprint| {
                if matches!(phase, FileListReplacementPhase::Commit)
                    && commit_calls.fetch_add(1, Ordering::SeqCst) == fail_at
                {
                    write_filelist_target_with_sync_for_test(
                        target,
                        bytes,
                        phase,
                        fingerprint,
                        |_| Err(std::io::Error::other("injected directory sync failure")),
                    )
                } else {
                    write_filelist_target_atomically(target, bytes, phase, fingerprint)
                }
            },
        );

        assert_eq!(report.status, FileListWriteStatus::Failed);
        assert_eq!(report.committed.len(), fail_at + 1);
        assert_eq!(report.rolled_back.len(), fail_at + 1);
        assert!(report.rollback_failed.is_empty());
        assert!(report.failed[0]
            .error
            .contains("destination was replaced but durability sync failed"));
        assert_eq!(
            fs::read_to_string(&root_filelist).expect("read restored root"),
            "root-old\n"
        );
        assert_eq!(
            fs::read_to_string(&parent_filelist).expect("read restored parent"),
            "parent-old\n"
        );
    }
}

#[test]
fn tc165_invalid_upper_ancestor_preserves_lower_planned_target() {
    let top = test_root("tc165-invalid-upper-ancestor");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create root");
    let invalid_upper = top.join("FileList.txt");
    let lower_filelist = parent.join("FileList.txt");
    let invalid_upper_bytes = b"keep\0invalid\n";
    fs::write(&invalid_upper, invalid_upper_bytes).expect("write invalid upper FileList");
    fs::write(&lower_filelist, "keep.txt\n").expect("write lower FileList");

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("invalid upper ancestor stops after retaining lower plan");
    assert_eq!(plan.targets().len(), 2);
    assert!(plan
        .targets()
        .iter()
        .any(|target| target.path == lower_filelist));
    assert!(!plan
        .targets()
        .iter()
        .any(|target| target.path == invalid_upper));

    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.exit_code(), 0);
    assert!(root.join("FileList.txt").is_file());
    assert!(fs::read_to_string(&lower_filelist)
        .expect("read lower FileList")
        .contains("child"));
    assert_eq!(
        fs::read(&invalid_upper).expect("read unchanged upper FileList"),
        invalid_upper_bytes
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc165_directory_readonly_attribute_respects_platform_semantics() {
    let tmp = TempDir::new("tc165-dir-attribute");
    let root = tmp.path().canonicalize().unwrap();
    let original = fs::metadata(&root).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&root, readonly).unwrap();
    let create = write_filelist(&root, &[root.join("first")], "FileList.txt", false);
    #[cfg(windows)]
    let replace = write_filelist(&root, &[root.join("second")], "FileList.txt", false);
    let still_readonly = fs::metadata(&root).unwrap().permissions().readonly();
    fs::set_permissions(&root, original).unwrap();
    assert!(still_readonly);
    #[cfg(windows)]
    {
        assert_eq!(fs::read_to_string(create.unwrap()).unwrap(), "second\n");
        replace.unwrap();
    }
    #[cfg(not(windows))]
    {
        assert!(create
            .unwrap_err()
            .to_string()
            .contains("read-only FileList directory"));
        assert!(!root.join("FileList.txt").exists());
    }
}

#[test]
fn tc165_invalid_ancestor_stops_propagation_but_root_target_remains_strict() {
    let top = test_root("tc165-invalid-readonly");
    let root = top.join("child");
    fs::create_dir_all(&root).expect("create root");
    let invalid_ancestor = top.join("FileList.txt");
    fs::write(&invalid_ancestor, b"keep\0bad\n").expect("write invalid ancestor");

    let invalid_before = fs::read(&invalid_ancestor).expect("read invalid ancestor");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("invalid ancestor stops optional propagation only");
    assert_eq!(plan.targets().len(), 1);
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.exit_code(), 0);
    assert!(root.join("FileList.txt").exists());
    assert_eq!(
        fs::read(&invalid_ancestor).expect("read unchanged invalid ancestor"),
        invalid_before
    );

    let readonly_target = root.join("FileList.txt");
    fs::write(&readonly_target, "old\n").expect("write readonly target");
    let mut permissions = fs::metadata(&readonly_target)
        .expect("metadata")
        .permissions();
    let original_permissions = permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&readonly_target, permissions).expect("make readonly");
    let readonly_report = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect_err("readonly target must reject plan");
    assert_eq!(readonly_report.exit_code(), 1);
    assert_eq!(readonly_report.root_target, readonly_target);
    assert_eq!(readonly_report.failed[0].path, readonly_target);
    fs::set_permissions(&readonly_target, original_permissions).expect("restore permissions");
    let _ = fs::remove_dir_all(&top);
}

#[cfg(not(windows))]
#[test]
fn tc165_symlink_target_plan_fails_before_any_write() {
    use std::os::unix::fs::symlink;

    let root = test_root("tc165-symlink");
    fs::create_dir_all(&root).expect("create root");
    let outside = root.join("outside.txt");
    fs::write(&outside, "outside\n").expect("write outside");
    symlink(&outside, root.join("FileList.txt")).expect("create symlink");

    let report = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect_err("symlink target must reject plan");

    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.root_target, root.join("FileList.txt"));
    assert_eq!(report.failed[0].path, report.root_target);
    assert_eq!(
        fs::read_to_string(&outside).expect("read outside"),
        "outside\n"
    );
    let _ = fs::remove_dir_all(&root);
}

// This fixture requires distinct case-variant directory entries. The separate
// resolved-identity test covers case-insensitive volumes, while Linux exercises
// the production symlink stop path end to end.
#[cfg(target_os = "linux")]
#[test]
fn tc165_ancestor_symlink_alias_stops_before_higher_ancestor() {
    use std::os::unix::fs::symlink;

    let top = test_root("tc165-ancestor-symlink-alias");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create root");
    let top_filelist = top.join("FileList.txt");
    let parent_filelist = parent.join("FileList.txt");
    let parent_alias = parent.join("filelist.txt");
    fs::write(&top_filelist, "top.txt\n").expect("write top FileList");
    fs::write(&parent_filelist, "parent.txt\n").expect("write parent FileList");
    symlink("FileList.txt", &parent_alias).expect("create ancestor FileList alias");

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("symlink alias stops after retaining safe lower target");

    assert_eq!(plan.targets().len(), 2);
    assert!(plan
        .targets()
        .iter()
        .any(|target| target.path == parent_filelist));
    assert!(!plan
        .targets()
        .iter()
        .any(|target| target.path == parent_alias || target.path == top_filelist));

    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.exit_code(), 0);
    assert!(fs::read_to_string(&parent_filelist)
        .expect("read parent FileList")
        .contains("child"));
    assert_eq!(
        fs::read_to_string(&top_filelist).expect("read unchanged top FileList"),
        "top.txt\n"
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc165_cancellation_before_first_replacement_is_clean() {
    let root = test_root("tc165-cancel-before-first");
    fs::create_dir_all(&root).expect("create root");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions::default(),
    )
    .expect("plan");

    let report = execute_filelist_write_plan(&plan, &|| true);

    assert_eq!(report.status, FileListWriteStatus::Canceled);
    assert_eq!(report.exit_code(), 130);
    assert!(report.committed.is_empty());
    assert!(!root.join("FileList.txt").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_cancellation_during_plan_returns_clean_report_without_writes() {
    let root = test_root("tc165-cancel-during-plan");
    fs::create_dir_all(&root).expect("create root");
    let entries: Vec<_> = (0..8)
        .map(|index| root.join(format!("entry-{index}.txt")))
        .collect();
    let checks = AtomicUsize::new(0);

    let report =
        plan_filelist_write_cancellable(&root, &entries, FileListWriteOptions::default(), &|| {
            checks.fetch_add(1, Ordering::SeqCst) >= 3
        })
        .expect_err("planning cancellation must stop before any replacement");

    assert_eq!(report.status, FileListWriteStatus::Canceled);
    assert_eq!(report.exit_code(), 130);
    assert!(report.committed.is_empty());
    assert!(report.failed.is_empty());
    assert!(!root.join("FileList.txt").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_peer_creation_during_serialization_requires_overwrite_consent() {
    let tmp = TempDir::new("concurrent-creation");
    let root = tmp.path();
    let list = root.join("FileList.txt");
    let calls = std::cell::Cell::new(0);
    let result = plan_filelist_write_cancellable(
        root,
        &[root.join("item")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: false,
        },
        &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                fs::write(&list, "peer\n").unwrap();
            }
            false
        },
    );
    assert_eq!(fs::read_to_string(list).unwrap(), "peer\n");
    let report = result.unwrap_err();
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert!(report.summary().contains("consent"));
}

#[test]
fn tc165_cancel_before_root_rename_restores_parent_even_if_cancel_stays_set() {
    let tmp = TempDir::new("late-cancel");
    let root = tmp.path().join("child");
    fs::create_dir(&root).unwrap();
    let parent = tmp.path().join("FileList.txt");
    fs::write(&parent, "keep\n").unwrap();
    let plan = super::filelist_writer::plan_filelist_write_cancellable_with_ancestor_boundary(
        &root,
        &[root.join("item")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
        tmp.path().parent().unwrap(),
        &|| false,
    )
    .unwrap();
    let canceled = std::cell::Cell::new(false);
    let report = execute_filelist_write_plan(&plan, &|| {
        if fs::read_dir(&root)
            .unwrap()
            .any(|e| e.unwrap().path().extension().is_some_and(|s| s == "tmp"))
        {
            canceled.set(true);
        }
        canceled.get()
    });
    assert_eq!(report.status, FileListWriteStatus::Canceled);
    assert_eq!(report.exit_code(), 130);
    assert!(report.failed.is_empty());
    assert_eq!(report.rolled_back, std::slice::from_ref(&parent));
    assert_eq!(fs::read_to_string(parent).unwrap(), "keep\n");
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn tc165_cancellation_after_commit_rolls_back_every_committed_target() {
    let top = test_root("tc165-cancel-after-commit");
    let root = top.join("child");
    fs::create_dir_all(&root).expect("create root");
    let parent = top.join("FileList.txt");
    fs::write(&parent, "keep.txt\n").expect("write parent");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");
    let writes = AtomicUsize::new(0);
    let report = execute_filelist_write_plan_with(
        &plan,
        &|| writes.load(Ordering::SeqCst) >= 1,
        &mut |target, bytes, phase, fingerprint| {
            write_filelist_target_atomically(target, bytes, phase, fingerprint)?;
            writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );

    assert_eq!(report.status, FileListWriteStatus::Canceled);
    assert_eq!(report.exit_code(), 130);
    assert_eq!(report.committed.len(), 1);
    assert_eq!(report.rolled_back.len(), 1);
    assert!(!root.join("FileList.txt").exists());
    assert_eq!(
        fs::read_to_string(&parent).expect("read parent"),
        "keep.txt\n"
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc052_overwrite_prompt_keeps_planned_target_during_temporary_disappearance() {
    let tmp = TempDir::new("overwrite-confirmation");
    let root = tmp.path();
    let list = root.join("filelist.txt");
    let moved = root.join("saved");
    fs::write(&list, "manual\n").unwrap();
    let plan = plan_filelist_write(
        root,
        &[root.join("entry")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    fs::rename(&list, &moved).unwrap();
    let confirmation = plan.existing_root_target();
    fs::rename(&moved, &list).unwrap();
    assert_eq!(confirmation, Some(list.as_path()));
    fs::write(&list, "changed\n").unwrap();
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(fs::read_to_string(list).unwrap(), "changed\n");
}

#[test]
fn tc165_target_changed_after_plan_fails_without_first_write() {
    let root = test_root("tc165-target-changed-before-first");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "planned-old\n").expect("write planned state");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::write(&target, "changed-after-plan\n").expect("change target");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.exit_code(), 1);
    assert!(report.committed.is_empty());
    assert_eq!(report.failed[0].path, target);
    assert_eq!(
        fs::read_to_string(root.join("FileList.txt")).expect("read target"),
        "changed-after-plan\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_same_bytes_replacement_after_plan_fails_without_first_write() {
    let root = test_root("tc165-same-bytes-replacement");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "same-content\n").expect("write planned state");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::remove_file(&target).expect("remove planned target");
    fs::write(&target, "same-content\n").expect("recreate same bytes");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read replacement"),
        "same-content\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_metadata_only_change_after_plan_fails_without_first_write() {
    let root = test_root("tc165-metadata-only-change");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "same-content\n").expect("write planned state");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::OpenOptions::new()
        .write(true)
        .open(&target)
        .expect("open metadata target")
        .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(2)))
        .expect("change only modified time");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read metadata target"),
        "same-content\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn tc165_writable_permission_change_after_plan_fails_without_first_write() {
    use std::os::unix::fs::PermissionsExt;

    let root = test_root("tc165-writable-permission-change");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "same-content\n").expect("write planned state");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    let mut permissions = fs::metadata(&target).expect("metadata").permissions();
    permissions.set_mode(permissions.mode() ^ 0o040);
    fs::set_permissions(&target, permissions).expect("change writable permissions");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read permission target"),
        "same-content\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_parent_directory_replacement_after_plan_fails_without_first_write() {
    let root = test_root("tc165-parent-directory-replacement");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    fs::write(&target, "same-content\n").expect("write planned state");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::remove_file(&target).expect("remove planned target");
    fs::remove_dir(&root).expect("remove planned parent");
    fs::create_dir_all(&root).expect("recreate parent");
    fs::write(&target, "same-content\n").expect("recreate same target");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read recreated target"),
        "same-content\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_target_created_after_plan_fails_without_overwrite() {
    let root = test_root("tc165-target-created-before-first");
    fs::create_dir_all(&root).expect("create root");
    let target = root.join("FileList.txt");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::write(&target, "appeared-after-plan\n").expect("create target after plan");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&target).expect("read target"),
        "appeared-after-plan\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[cfg(not(windows))]
#[test]
fn tc165_preferred_target_change_after_plan_fails_closed() {
    let root = test_root("tc165-preferred-target-changed");
    fs::create_dir_all(&root).expect("create root");
    let lower = root.join("filelist.txt");
    let upper = root.join("FileList.txt");
    fs::write(&lower, "lower-before-plan\n").expect("write lowercase target");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .expect("plan");
    fs::write(&upper, "higher-priority-after-plan\n").expect("write preferred target");
    let case_variants_share_storage = fs::read_to_string(&lower)
        .expect("read lower after preferred write")
        == "higher-priority-after-plan\n";

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(
        fs::read_to_string(&lower).expect("read lower"),
        if case_variants_share_storage {
            "higher-priority-after-plan\n"
        } else {
            "lower-before-plan\n"
        }
    );
    assert_eq!(
        fs::read_to_string(&upper).expect("read upper"),
        "higher-priority-after-plan\n"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc165_later_target_change_rolls_back_earlier_commit() {
    let top = test_root("tc165-later-target-change");
    let root = top.join("child");
    fs::create_dir_all(&root).expect("create root");
    let root_filelist = root.join("FileList.txt");
    let parent_filelist = top.join("FileList.txt");
    fs::write(&root_filelist, "root-old\n").expect("write root");
    fs::write(&parent_filelist, "parent-old\n").expect("write parent");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");
    fs::write(&parent_filelist, "parent-changed-after-plan\n").expect("change parent");

    let report = execute_filelist_write_plan(&plan, &|| false);

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.exit_code(), 1);
    assert!(report.committed.is_empty());
    assert!(report.rolled_back.is_empty());
    assert_eq!(report.failed[0].path, parent_filelist);
    assert_eq!(
        fs::read_to_string(&root_filelist).expect("read root"),
        "root-old\n"
    );
    assert_eq!(
        fs::read_to_string(top.join("FileList.txt")).expect("read parent"),
        "parent-changed-after-plan\n"
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc165_rollback_preserves_foreign_changes_after_an_ancestor_commit() {
    for change in ["content", "object", "metadata", "parent"] {
        for cancel in [false, true] {
            let fixture = TempDir::new(&format!("tc165-foreign-{change}-{cancel}"));
            let parent_dir = fixture.path().join("parent");
            let root = parent_dir.join("child");
            fs::create_dir_all(&root).expect("create root");
            let parent = parent_dir.join("FileList.txt");
            fs::write(&parent, b"prior\n").expect("write parent");
            let plan = plan_filelist_write(
                &root,
                &[root.join("entry.txt")],
                FileListWriteOptions {
                    allow_root_overwrite: false,
                    propagate_to_ancestors: true,
                },
            )
            .expect("plan");
            let committed = std::cell::Cell::new(false);
            let changed = std::cell::Cell::new(false);
            let expected = std::cell::RefCell::new(Vec::new());
            let report = execute_filelist_write_plan_with(
                &plan,
                &|| {
                    if committed.get() && !changed.replace(true) {
                        let own_bytes = fs::read(&parent).expect("read committed parent");
                        let foreign = if change == "content" || change == "parent" {
                            b"independent update\n".to_vec()
                        } else {
                            own_bytes
                        };
                        match change {
                            "content" => fs::write(&parent, &foreign).expect("external write"),
                            "object" => {
                                let replacement = parent_dir.join("replacement");
                                fs::write(&replacement, &foreign).expect("external object");
                                fs::remove_file(&parent).expect("remove prior object");
                                fs::rename(replacement, &parent).expect("replace object");
                            }
                            "metadata" => {
                                let file = fs::File::options().write(true).open(&parent).unwrap();
                                file.set_times(
                                    fs::FileTimes::new().set_modified(
                                        UNIX_EPOCH + Duration::from_secs(1_600_000_000),
                                    ),
                                )
                                .unwrap();
                            }
                            "parent" => {
                                fs::rename(&parent_dir, fixture.path().join("moved-parent"))
                                    .expect("move parent");
                                fs::create_dir_all(&root).expect("new parent/root");
                                fs::write(&parent, &foreign).expect("new parent state");
                            }
                            _ => unreachable!(),
                        }
                        *expected.borrow_mut() = foreign;
                    }
                    cancel && committed.get()
                },
                &mut |target, bytes, phase, fingerprint| {
                    if target.path == parent {
                        write_filelist_target_atomically(target, bytes, phase, fingerprint)?;
                        if matches!(phase, FileListReplacementPhase::Commit) {
                            committed.set(true);
                        }
                        Ok(())
                    } else {
                        Err(std::io::Error::other("later root failure"))
                    }
                },
            );
            assert!(committed.get() && changed.get());
            assert_eq!(
                fs::read(&parent).unwrap(),
                *expected.borrow(),
                "{change}, cancel={cancel}"
            );
            assert_eq!(report.exit_code(), 1);
            assert!(report.rolled_back.is_empty());
            assert_eq!(report.rollback_failed.len(), 1);
            assert!(!root.join("FileList.txt").exists());
        }
    }
}

#[test]
fn tc165_rollback_does_not_remove_foreign_state_after_new_target_sync_failure() {
    for change in ["content", "object"] {
        let fixture = TempDir::new("tc165-new-target-foreign-sync");
        let root = fixture.path();
        let target = root.join("FileList.txt");
        let plan =
            plan_filelist_write(root, &[root.join("entry")], FileListWriteOptions::default())
                .expect("plan");
        let expected = std::cell::RefCell::new(Vec::new());
        let report = execute_filelist_write_plan_with(
            &plan,
            &|| false,
            &mut |target, bytes, phase, fingerprint| {
                write_filelist_target_with_sync_for_test(target, bytes, phase, fingerprint, |_| {
                    let foreign = if change == "object" {
                        fs::read(&target.path)?
                    } else {
                        b"independent update\n".to_vec()
                    };
                    if change == "object" {
                        let replacement = root.join("replacement");
                        fs::write(&replacement, &foreign)?;
                        fs::remove_file(&target.path)?;
                        fs::rename(replacement, &target.path)?;
                    } else {
                        fs::write(&target.path, &foreign)?;
                    }
                    *expected.borrow_mut() = foreign;
                    Err(std::io::Error::other("injected postreplace sync error"))
                })
            },
        );
        assert_eq!(
            fs::read(&target).expect("foreign file retained"),
            *expected.borrow(),
            "{change}"
        );
        assert_eq!(report.exit_code(), 1);
        assert_eq!(report.committed, vec![target.clone()]);
        assert_eq!(report.rollback_failed.len(), 1);
        assert!(report.rolled_back.is_empty());
    }
}

#[test]
fn tc165_missing_commit_identity_preserves_state_and_reports_incomplete_rollback() {
    let fixture = TempDir::new("tc165-missing-commit-identity");
    let root = fixture.path();
    let target = root.join("FileList.txt");
    let plan = plan_filelist_write(root, &[root.join("entry")], FileListWriteOptions::default())
        .expect("plan");
    let report = execute_filelist_write_plan_with(&plan, &|| false, &mut |target, bytes, _, _| {
        crate::fs_atomic::write_bytes_atomic_with_sync_for_test(&target.path, bytes, |_| {
            Err(std::io::Error::other("injected unknown ownership"))
        })
    });
    assert!(target.is_file());
    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.rollback_failed.len(), 1);
    assert!(report.rollback_failed[0]
        .error
        .contains("identity unavailable"));
    assert!(report.rolled_back.is_empty());
}

#[test]
fn tc165_injected_write_and_rollback_failures_are_reported() {
    let top = test_root("tc165-injected-failure");
    let root = top.join("child");
    fs::create_dir_all(&root).expect("create root");
    let root_filelist = root.join("FileList.txt");
    let parent = top.join("FileList.txt");
    fs::write(&root_filelist, "root-old\n").expect("write root");
    fs::write(&parent, "parent-old\n").expect("write parent");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");

    let calls = AtomicUsize::new(0);
    let report = execute_filelist_write_plan_with(
        &plan,
        &|| false,
        &mut |target, bytes, phase, fingerprint| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => write_filelist_target_atomically(target, bytes, phase, fingerprint),
                1 => Err(std::io::Error::other("injected commit failure")),
                _ => write_filelist_target_atomically(target, bytes, phase, fingerprint),
            }
        },
    );
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.committed, vec![parent.clone()]);
    assert_eq!(report.rolled_back, vec![parent.clone()]);
    assert_eq!(
        fs::read_to_string(&root_filelist).expect("read root"),
        "root-old\n"
    );

    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("re-plan after identity-changing rollback");
    let calls = AtomicUsize::new(0);
    let rollback_failed = execute_filelist_write_plan_with(
        &plan,
        &|| false,
        &mut |target, bytes, phase, fingerprint| {
            let call = calls.fetch_add(1, Ordering::SeqCst);
            match call {
                0 => write_filelist_target_atomically(target, bytes, phase, fingerprint),
                1 => Err(std::io::Error::other("injected commit failure")),
                _ => Err(std::io::Error::other("injected rollback failure")),
            }
        },
    );
    assert_eq!(rollback_failed.exit_code(), 1);
    assert_eq!(rollback_failed.rollback_failed.len(), 1);
    assert_eq!(rollback_failed.rollback_failed[0].path, parent);
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc165_panic_replacing_later_target_rolls_back_earlier_commit() {
    let top = TempDir::new("tc165-panic-commit");
    let root = top.path().join("child");
    fs::create_dir_all(&root).expect("create root");
    let root_filelist = root.join("FileList.txt");
    let parent_filelist = top.path().join("FileList.txt");
    fs::write(&root_filelist, "root-old\n").expect("write root");
    fs::write(&parent_filelist, "parent-old\n").expect("write parent");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");

    let calls = AtomicUsize::new(0);
    let report = execute_filelist_write_plan_with(
        &plan,
        &|| false,
        &mut |target, bytes, phase, fingerprint| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => write_filelist_target_atomically(target, bytes, phase, fingerprint),
            1 => panic!("injected commit replacement panic"),
            _ => write_filelist_target_atomically(target, bytes, phase, fingerprint),
        },
    );

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.committed, vec![parent_filelist.clone()]);
    assert_eq!(report.rolled_back, vec![parent_filelist.clone()]);
    assert_eq!(
        fs::read_to_string(&root_filelist).expect("read restored root"),
        "root-old\n"
    );
    assert_eq!(
        fs::read_to_string(&parent_filelist).expect("read untouched parent"),
        "parent-old\n"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn tc165_panic_during_rollback_is_reported_without_unwinding() {
    let top = TempDir::new("tc165-panic-rollback");
    let root = top.path().join("child");
    fs::create_dir_all(&root).expect("create root");
    let root_filelist = root.join("FileList.txt");
    let parent_filelist = top.path().join("FileList.txt");
    fs::write(&root_filelist, "root-old\n").expect("write root");
    fs::write(&parent_filelist, "parent-old\n").expect("write parent");
    let plan = plan_filelist_write(
        &root,
        &[root.join("entry.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: true,
        },
    )
    .expect("plan");

    let calls = AtomicUsize::new(0);
    let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute_filelist_write_plan_with(
            &plan,
            &|| false,
            &mut |target, bytes, phase, fingerprint| match calls.fetch_add(1, Ordering::SeqCst) {
                0 => write_filelist_target_atomically(target, bytes, phase, fingerprint),
                1 => panic!("injected commit replacement panic"),
                _ => panic!("injected rollback replacement panic"),
            },
        )
    }))
    .expect("replacement panic must be reported");

    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.exit_code(), 1);
    assert_eq!(report.rollback_failed.len(), 1);
    assert_eq!(report.rollback_failed[0].path, parent_filelist);
    assert!(report.rollback_failed[0]
        .error
        .starts_with("FileList replacement panicked:"));
    assert!(report.rollback_failed[0]
        .error
        .contains("injected rollback replacement panic"));
}

#[test]
fn parse_filelist_stream_can_be_canceled() {
    let root = test_root("parse-stream-cancel");
    fs::create_dir_all(&root).expect("create dir");
    let file = root.join("a.txt");
    fs::write(&file, "x").expect("write file");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "a.txt\n").expect("write filelist");

    let mut visited = 0usize;
    let err = parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || true,
        |_path, _is_dir| {
            visited = visited.saturating_add(1);
        },
    )
    .expect_err("canceled parse should fail");

    assert_eq!(visited, 0);
    assert_eq!(err.to_string(), "superseded");
    let _ = fs::remove_dir_all(&root);
}

fn assert_tc161_rejected_bytes(label: &str, bytes: &[u8]) {
    let root = test_root(label);
    fs::create_dir_all(&root).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, bytes).expect("write raw filelist");
    let mut callbacks = 0usize;

    let err = parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || false,
        |_path, _is_dir| callbacks = callbacks.saturating_add(1),
    )
    .expect_err("unsupported FileList bytes must fail");

    let message = err.to_string();
    assert_eq!(callbacks, 0, "{label} emitted a candidate before failure");
    assert!(
        message.contains(&filelist.display().to_string()),
        "{label} error omitted FileList path: {message}"
    );
    assert!(
        message.contains("expected UTF-8 (optional BOM)"),
        "{label} error omitted encoding contract: {message}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_utf8_bom_crlf_and_non_ascii_path_match_plain_utf8() {
    let root = test_root("tc161-utf8-bom");
    fs::create_dir_all(&root).expect("create dir");
    let expected = root.join("日本語.txt");
    fs::write(&expected, "x").expect("write non-ASCII file");
    let filelist = root.join("FileList.txt");
    let mut bom_text = vec![0xEF, 0xBB, 0xBF];
    bom_text.extend_from_slice("日本語.txt\r\n".as_bytes());
    fs::write(&filelist, bom_text).expect("write BOM filelist");

    let bom_entries = parse_filelist(&filelist, &root, true, false).expect("parse BOM filelist");
    fs::write(&filelist, "日本語.txt\n").expect("write plain UTF-8 filelist");
    let plain_entries =
        parse_filelist(&filelist, &root, true, false).expect("parse plain filelist");

    assert_eq!(bom_entries, vec![expected]);
    assert_eq!(bom_entries, plain_entries);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_bom_only_filelist_is_empty() {
    let root = test_root("tc161-bom-only");
    fs::create_dir_all(&root).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, [0xEF, 0xBB, 0xBF]).expect("write BOM-only filelist");

    let entries = parse_filelist(&filelist, &root, true, true).expect("parse BOM-only filelist");

    assert!(entries.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_rejects_utf16_legacy_invalid_utf8_nul_and_truncated_sequences() {
    assert_tc161_rejected_bytes("tc161-utf16le", &[0xFF, 0xFE, b'a', 0x00, b'\n', 0x00]);
    assert_tc161_rejected_bytes("tc161-utf16be", &[0xFE, 0xFF, 0x00, b'a', 0x00, b'\n']);
    assert_tc161_rejected_bytes("tc161-shift-jis", &[0x93, 0xFA, 0x96, 0x7B, b'\n']);
    assert_tc161_rejected_bytes("tc161-nul", b"valid.txt\0hidden.txt\n");
    assert_tc161_rejected_bytes(
        "tc161-truncated",
        &[b'a', b'.', b't', b'x', b't', 0xE3, 0x81],
    );
}

#[test]
fn tc161_stable_invalid_root_emits_no_valid_prefix_and_reports_byte_offset() {
    let root = test_root("tc161-invalid-after-valid-prefix");
    fs::create_dir_all(&root).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, b"valid.txt\n\xFF\n").expect("write invalid suffix");
    let mut callbacks = 0usize;

    let err = parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || false,
        |_path, _is_dir| callbacks = callbacks.saturating_add(1),
    )
    .expect_err("stable invalid suffix must fail before callbacks");

    assert_eq!(callbacks, 0);
    assert!(err.to_string().contains("byte 10"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_rejects_over_one_mib_line_before_callback() {
    const MAX_LINE_BYTES: usize = 1024 * 1024;
    let mut bytes = vec![b'a'; MAX_LINE_BYTES + 1];
    bytes.push(b'\n');
    let root = test_root("tc161-line-limit");
    fs::create_dir_all(&root).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, bytes).expect("write oversized line");
    let mut callbacks = 0usize;

    let err = parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || false,
        |_path, _is_dir| callbacks = callbacks.saturating_add(1),
    )
    .expect_err("oversized line must fail");

    assert_eq!(callbacks, 0);
    assert!(err.to_string().contains("1 MiB"));
    assert!(err.to_string().contains(&filelist.display().to_string()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_long_line_cancellation_occurs_before_callback() {
    let root = test_root("tc161-long-line-cancel");
    fs::create_dir_all(&root).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, vec![b'a'; 320 * 1024]).expect("write long line");
    let checks = AtomicUsize::new(0);
    let mut callbacks = 0usize;

    let err = parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || checks.fetch_add(1, Ordering::Relaxed) >= 4,
        |_path, _is_dir| callbacks = callbacks.saturating_add(1),
    )
    .expect_err("long-line validation must observe cancellation");

    assert_eq!(callbacks, 0);
    assert!(checks.load(Ordering::Relaxed) >= 5);
    assert_eq!(err.to_string(), "superseded");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_invalid_nested_filelist_preserves_parent_entries() {
    let root = test_root("tc161-invalid-nested");
    let child = root.join("child");
    fs::create_dir_all(&child).expect("create child");
    let child_filelist = child.join("FileList.txt");
    fs::write(&child_filelist, [0xFF, 0xFE, b'x', 0x00]).expect("write invalid child");
    let retained = child.join("from-parent.txt");
    let mut entries = vec![retained.clone(), child_filelist.clone()];
    let before = entries.clone();

    let err = apply_filelist_hierarchy_overrides(
        &root.join("FileList.txt"),
        &root,
        &mut entries,
        true,
        true,
        || false,
    )
    .expect_err("invalid child FileList must fail");

    assert_eq!(entries, before);
    assert!(err.to_string().contains("expected UTF-8 (optional BOM)"));
    assert!(err
        .to_string()
        .contains(&child_filelist.display().to_string()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc161_bom_ancestor_dedupes_existing_child_reference() {
    let top = test_root("tc161-bom-ancestor-dedupe");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create child root");
    let parent_filelist = parent.join("FileList.txt");
    let mut parent_bytes = vec![0xEF, 0xBB, 0xBF];
    parent_bytes.extend_from_slice(b"child/FileList.txt\n");
    fs::write(&parent_filelist, &parent_bytes).expect("write BOM parent");

    write_filelist(&root, &[], "FileList.txt", true).expect("write child filelist");

    let parent_content = fs::read(&parent_filelist).expect("read parent bytes");
    assert_eq!(parent_content, parent_bytes);
    let decoded = std::str::from_utf8(&parent_content).expect("parent remains UTF-8");
    assert_eq!(decoded.matches("child/FileList.txt").count(), 1);
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc161_nul_ancestor_is_not_rewritten_and_root_still_commits() {
    let top = test_root("tc161-nul-ancestor");
    let parent = top.join("parent");
    let root = parent.join("child");
    fs::create_dir_all(&root).expect("create child root");
    let parent_filelist = parent.join("FileList.txt");
    let invalid_parent = b"keep.txt\0hidden.txt\n";
    fs::write(&parent_filelist, invalid_parent).expect("write NUL parent");

    let root_filelist = write_filelist(&root, &[], "FileList.txt", true)
        .expect("invalid ancestor stops optional propagation only");

    assert!(root_filelist.exists());
    assert_eq!(
        fs::read(&parent_filelist).expect("read parent"),
        invalid_parent
    );
    let _ = fs::remove_dir_all(&top);
}

#[test]
fn tc161_writer_round_trip_is_utf8_without_bom() {
    let root = test_root("tc161-writer-roundtrip");
    fs::create_dir_all(&root).expect("create root");
    let expected = root.join("日本語.txt");
    fs::write(&expected, "x").expect("write non-ASCII entry");

    let filelist = write_filelist(
        &root,
        std::slice::from_ref(&expected),
        "FileList.txt",
        false,
    )
    .expect("write FileList");
    let bytes = fs::read(&filelist).expect("read FileList bytes");
    assert!(!bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert!(std::str::from_utf8(&bytes).is_ok());
    assert_eq!(
        parse_filelist(&filelist, &root, true, false).expect("round-trip parse"),
        vec![expected]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_filelist_accepts_backslash_relative_path() {
    let root = test_root("parse-backslash");
    let nested = root.join("nested");
    fs::create_dir_all(&nested).expect("create dir");
    let file = nested.join("item.txt");
    fs::write(&file, "x").expect("write file");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "nested\\item.txt\n").expect("write filelist");

    let parsed = parse_filelist(&filelist, &root, true, false).expect("parse filelist");
    assert_eq!(parsed, vec![file]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_filelist_accepts_quoted_path() {
    let root = test_root("parse-quoted");
    fs::create_dir_all(&root).expect("create dir");
    let file = root.join("quoted.txt");
    fs::write(&file, "x").expect("write file");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "\"quoted.txt\"\n").expect("write filelist");

    let parsed = parse_filelist(&filelist, &root, true, false).expect("parse filelist");
    assert_eq!(parsed, vec![file]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_filelist_stream_returns_unknown_kind_when_both_types_are_enabled() {
    let root = test_root("parse-stream-kind-unknown");
    fs::create_dir_all(&root).expect("create dir");
    let file = root.join("a.txt");
    fs::write(&file, "x").expect("write file");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "a.txt\n").expect("write filelist");

    let mut kinds = Vec::new();
    parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || false,
        |_path, is_dir| {
            kinds.push(is_dir);
        },
    )
    .expect("parse filelist");

    assert_eq!(kinds, vec![None]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_parse_filelist_stream_prefers_platform_candidate_without_exists_probe() {
    let root = test_root("parse-stream-platform-candidate");
    fs::create_dir_all(root.join("nested")).expect("create dir");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "nested\\item.txt\n").expect("write filelist");

    let mut entries = Vec::new();
    parse_filelist_stream(
        &filelist,
        &root,
        true,
        true,
        || false,
        |path, is_dir| {
            entries.push((path, is_dir));
        },
    )
    .expect("parse filelist");

    assert_eq!(
        entries,
        vec![(expected_backslash_relative_path(&root), None)]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parse_filelist_stream_returns_known_kind_when_filter_requires_type() {
    let root = test_root("parse-stream-kind-known");
    fs::create_dir_all(root.join("d")).expect("create dir");
    let file = root.join("a.txt");
    fs::write(&file, "x").expect("write file");
    let filelist = root.join("FileList.txt");
    fs::write(&filelist, "a.txt\nd\n").expect("write filelist");

    let mut entries = Vec::new();
    parse_filelist_stream(
        &filelist,
        &root,
        false,
        true,
        || false,
        |path, is_dir| {
            entries.push((path, is_dir));
        },
    )
    .expect("parse filelist");

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, root.join("d"));
    assert_eq!(entries[0].1, Some(true));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[cfg(not(windows))]
fn windows_path_to_wsl_converts_drive_path() {
    let converted = windows_path_to_wsl(r"C:\Users\alice\work\file.txt");
    assert_eq!(
        converted,
        Some(PathBuf::from("/mnt/c/Users/alice/work/file.txt"))
    );
}

#[test]
fn find_filelist_in_first_level_only_checks_root() {
    let root = test_root("find-first-level");
    let child = root.join("child");
    fs::create_dir_all(&child).expect("create child");
    fs::write(child.join("filelist.txt"), "a.txt\n").expect("write filelist");

    let found = find_filelist_in_first_level(&root);
    assert!(found.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn find_filelist_cancellable_regression_stops_when_request_is_stale() {
    let root = test_root("find-filelist-cancellable-regression");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("neighbor.txt"), "neighbor").expect("write neighbor");

    let checks = AtomicUsize::new(0);
    let result = find_filelist_in_first_level_cancellable(&root, || {
        checks.fetch_add(1, Ordering::SeqCst) > 1
    });

    assert_eq!(result, Err(FileListDiscoveryCanceled));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_overrides_subtree_with_newer_nested_filelist_regression() {
    let root = test_root("nested-filelist-newer");
    let child = root.join("child");
    fs::create_dir_all(&child).expect("create child");
    let keep = root.join("keep.txt");
    let child_old = child.join("old.txt");
    let child_new = child.join("new.txt");
    fs::write(&keep, "x").expect("write keep");
    fs::write(&child_old, "x").expect("write old");
    fs::write(&child_new, "x").expect("write new");
    fs::write(
        root.join("FileList.txt"),
        "keep.txt\nchild\nchild/old.txt\nchild/filelist.txt\n",
    )
    .expect("write root filelist");
    sleep_for_timestamp_tick();
    fs::write(child.join("filelist.txt"), "new.txt\n").expect("write child filelist");

    let out = build_index_with_metadata(&root, true, true, true).expect("build index");
    assert_filelist_source_matches(&out.source, &root.join("FileList.txt"));
    assert!(contains_path(&out.entries, &keep));
    assert!(contains_path(&out.entries, &child_new));
    assert!(!contains_path(&out.entries, &child_old));
    assert!(!contains_path(&out.entries, &child));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_161_nested_cache_switch_preserves_child_scope_and_text_priority() {
    let temp = TempDir::new("nested-cache-switch");
    let root = temp.path().canonicalize().unwrap();
    let child = root.join("Team");
    let sub = child.join("new");
    let file = child.join("new.txt");
    let old = child.join("old.txt");
    fs::create_dir_all(&sub).unwrap();
    fs::write(&file, "").unwrap();
    fs::write(&old, "").unwrap();
    let parent = root.join("FileList.txt");
    let cache = child.join("FileList.cache");
    let text = child.join("filelist.txt");
    let stamp = |path: &Path, seconds: u64| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds))
            .unwrap();
    };
    plan_filelist_write(
        &child,
        &[sub.clone(), file.clone()],
        FileListWriteOptions::default(),
    )
    .unwrap()
    .write_standalone(&|| false)
    .unwrap();
    stamp(&cache, 40);
    let read = |files, dirs| {
        build_entries_from_filelist_hierarchy(&parent, &root, files, dirs, || false).unwrap()
    };
    fs::write(&parent, "Team/old.txt\n").unwrap();
    stamp(&parent, 10);
    assert_eq!(read(true, true), std::slice::from_ref(&old));
    for reference in ["FileList.txt", "filelist.txt", "FileList.cache"] {
        fs::write(&parent, format!("Team/old.txt\nTeam/{reference}\n")).unwrap();
        stamp(&parent, 10);
        assert_eq!(read(true, true), [sub.clone(), file.clone()]);
        assert_eq!(read(true, false), std::slice::from_ref(&file));
        assert_eq!(read(false, true), std::slice::from_ref(&sub));
    }
    // An equal timestamp still selects the parent's physical inventory.
    stamp(&parent, 40);
    assert_eq!(read(true, true), [old.clone(), cache.clone()]);
    stamp(&parent, 10);
    let mut damaged = fs::read(&cache).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&cache, &damaged).unwrap();
    let mut rows = vec![old.clone(), cache.clone()];
    let before = rows.clone();
    assert!(
        apply_filelist_hierarchy_overrides(&parent, &root, &mut rows, true, true, || false)
            .is_err()
    );
    assert_eq!(rows, before);
    fs::write(
        &parent,
        "#@FlistWalker AutoUpdate=true\nTeam/old.txt\nTeam/FileList.cache\n",
    )
    .unwrap();
    stamp(&parent, 10);
    assert_eq!(
        read(true, true),
        before,
        "managed parent must keep its physical inventory"
    );
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&cache, damaged).unwrap();
    stamp(&cache, 40);
    fs::write(&text, "old.txt\n").unwrap();
    stamp(&text, 30);
    assert_eq!(read(true, true), std::slice::from_ref(&old));
    fs::remove_file(&cache).unwrap();
    assert_eq!(read(true, false), [old]);
}

#[test]
fn tc_161_nested_cache_apply_keeps_managed_parent_on_corrupt_child() {
    let temp = TempDir::new("managed-parent-cache");
    let root = temp.path().canonicalize().unwrap();
    let child = root.join("Team");
    fs::create_dir(&child).unwrap();
    let cache = child.join("FileList.cache");
    let parent = root.join("FileList.cache");
    let fallback = [child.join("old.txt"), cache.clone()];
    auto::managed_plan(plan_filelist_write(&root, &fallback, Default::default()).unwrap())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    fs::File::options()
        .write(true)
        .open(&parent)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    plan_filelist_write(&child, &[child.join("new.txt")], Default::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    let mut rows = parse_filelist(&parent, &root, true, true).unwrap();
    assert_eq!(rows, fallback);
    assert_eq!(
        build_entries_from_filelist_hierarchy(&parent, &root, true, true, || false).unwrap(),
        [child.join("new.txt")]
    );
    let mut damaged = fs::read(&cache).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&cache, damaged).unwrap();
    assert!(
        !apply_filelist_hierarchy_overrides(&parent, &root, &mut rows, true, true, || false)
            .unwrap()
    );
    assert_eq!(rows, fallback);
}

#[test]
fn tc_161_nested_filelists_replace_folders_before_kind_filtering() {
    let temp = TempDir::new("nested-kind");
    let root = temp.path().canonicalize().unwrap();
    let child = root.join("Team");
    let grand = child.join("Sub");
    for dir in [
        child.join("draft"),
        grand.join("old"),
        grand.join("approved"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let file = grand.join("report.txt");
    fs::write(&file, "").unwrap();
    let parent_list = root.join("FileList.txt");
    let child_list = child.join("filelist.txt");
    let grand_list = grand.join("FileList.txt");
    for (list, text, seconds) in [
        (&parent_list, "Team\nTeam/draft\nTeam/filelist.txt\n", 10),
        (&child_list, "Sub/old\nSub/FileList.txt\n", 20),
        (&grand_list, "approved\nreport.txt\n", 30),
    ] {
        fs::write(list, text).unwrap();
        fs::File::options()
            .write(true)
            .open(list)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + seconds))
            .unwrap();
    }
    let approved = grand.join("approved");
    for (kinds, expected) in [
        ((true, true), vec![approved.clone(), file.clone()]),
        ((true, false), vec![file]),
        ((false, true), vec![approved]),
    ] {
        let (entries, total) = filelist_reader::read_hierarchy(
            &parent_list,
            &root,
            kinds,
            MaxDepth::unlimited(),
            None,
            || false,
        )
        .unwrap();
        assert_eq!(entries, expected, "kinds={kinds:?}");
        assert_eq!(total, expected.len());
    }
    // A depth-excluded reference cannot replace a visible subtree.
    let folders = |depth| {
        build_entries_from_filelist_hierarchy_with_max_depth(
            &parent_list,
            &root,
            false,
            true,
            depth,
            || false,
        )
        .unwrap()
    };
    assert_eq!(
        folders(MaxDepth::limited(1).unwrap()),
        std::slice::from_ref(&child)
    );
    assert!(folders(MaxDepth::limited(2).unwrap()).is_empty());
    // A stale child list is neither a result nor an override.
    fs::File::options()
        .write(true)
        .open(&parent_list)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_040))
        .unwrap();
    assert_eq!(
        folders(MaxDepth::unlimited()),
        [child.clone(), child.join("draft")]
    );
}

#[test]
fn build_index_ignores_older_nested_filelist() {
    let root = test_root("nested-filelist-older");
    let child = root.join("child");
    fs::create_dir_all(&child).expect("create child");
    let child_old = child.join("old.txt");
    let child_new = child.join("new.txt");
    fs::write(&child_old, "x").expect("write old");
    fs::write(&child_new, "x").expect("write new");
    fs::write(child.join("filelist.txt"), "new.txt\n").expect("write child filelist");
    sleep_for_timestamp_tick();
    fs::write(root.join("FileList.txt"), "child/old.txt\n").expect("write root filelist");

    let out = build_index_with_metadata(&root, true, true, false).expect("build index");
    assert_filelist_source_matches(&out.source, &root.join("FileList.txt"));
    assert!(contains_path(&out.entries, &child_old));
    assert!(!contains_path(&out.entries, &child_new));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn build_index_applies_newest_filelist_per_depth_regression() {
    let root = test_root("nested-filelist-depth");
    let child = root.join("child");
    let grand = child.join("grand");
    fs::create_dir_all(&grand).expect("create dirs");
    let top = root.join("top.txt");
    let root_only = child.join("child_from_root.txt");
    let child_only = child.join("child_from_child.txt");
    let grand_child = grand.join("grand_from_child.txt");
    let grand_only = grand.join("grand_from_grand.txt");
    for file in [&top, &root_only, &child_only, &grand_child, &grand_only] {
        fs::write(file, "x").expect("write file");
    }

    fs::write(
        root.join("FileList.txt"),
        "top.txt\nchild/child_from_root.txt\nchild/grand/grand_from_root.txt\nchild/filelist.txt\n",
    )
    .expect("write root filelist");
    sleep_for_timestamp_tick();
    fs::write(
        child.join("filelist.txt"),
        "child_from_child.txt\ngrand/grand_from_child.txt\ngrand/filelist.txt\n",
    )
    .expect("write child filelist");
    sleep_for_timestamp_tick();
    fs::write(grand.join("filelist.txt"), "grand_from_grand.txt\n").expect("write grand filelist");

    let out = build_index_with_metadata(&root, true, true, false).expect("build index");
    assert!(contains_path(&out.entries, &top));
    assert!(contains_path(&out.entries, &child_only));
    assert!(contains_path(&out.entries, &grand_only));
    assert!(!contains_path(&out.entries, &root_only));
    assert!(!contains_path(&out.entries, &grand_child));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_180_max_depth_matches_walker_and_filelist_boundaries() {
    let root = test_root("max-depth-sources");
    let child = root.join("child");
    let grand = child.join("grand");
    fs::create_dir_all(&grand).expect("create nested dirs");
    let top = root.join("top.txt");
    let child_file = child.join("child.txt");
    let grand_file = grand.join("grand.txt");
    for file in [&top, &child_file, &grand_file] {
        fs::write(file, "x").expect("write fixture file");
    }
    fs::write(
        root.join("FileList.txt"),
        "top.txt\nchild\nchild/child.txt\nchild/grand\nchild/grand/grand.txt\n",
    )
    .expect("write FileList");

    let depth = MaxDepth::limited(2).expect("valid depth");
    let walker = build_index_with_max_depth(&root, false, true, true, depth)
        .expect("build depth-limited walker");
    let filelist = build_index_with_max_depth(&root, true, true, true, depth)
        .expect("build depth-limited FileList");

    for entries in [&walker, &filelist] {
        assert!(contains_path(entries, &top));
        assert!(contains_path(entries, &child));
        assert!(contains_path(entries, &child_file));
        assert!(contains_path(entries, &grand));
        assert!(!contains_path(entries, &grand_file));
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_180_limited_filelist_excludes_undefined_root_relative_depth() {
    let root = test_root("max-depth-root-escape");
    let outside = root.with_file_name("max-depth-outside.txt");
    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("inside.txt"), "x").expect("write inside");
    fs::write(&outside, "x").expect("write outside");
    fs::write(
        root.join("FileList.txt"),
        format!(
            "inside.txt\n{}\n../max-depth-outside.txt\n",
            outside.display()
        ),
    )
    .expect("write FileList");

    let entries = build_index_with_max_depth(
        &root,
        true,
        true,
        true,
        MaxDepth::limited(3).expect("valid depth"),
    )
    .expect("build depth-limited FileList");

    assert!(contains_path(&entries, &root.join("inside.txt")));
    assert!(!contains_path(&entries, &outside));
    let _ = fs::remove_file(outside);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn apply_overrides_can_cancel_during_nested_filelist_parse() {
    let root = test_root("nested-filelist-cancel");
    let child = root.join("child");
    fs::create_dir_all(&child).expect("create child");
    fs::write(child.join("a.txt"), "x").expect("write child file");
    fs::write(child.join("filelist.txt"), "a.txt\n").expect("write child filelist");

    let mut entries = vec![child.join("filelist.txt")];
    let err = apply_filelist_hierarchy_overrides(
        &root.join("FileList.txt"),
        &root,
        &mut entries,
        true,
        true,
        || true,
    )
    .expect_err("override should be cancelable");

    assert!(err.to_string().contains("superseded"));
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn alignment_batch_walker_classifies_links_and_excludes_special_files() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    let temp = TempDir::new("w");
    let root = temp.path();
    fs::create_dir(root.join("dir")).unwrap();
    fs::write(root.join("file.txt"), "x").unwrap();
    symlink(root.join("dir"), root.join("link-dir")).unwrap();
    symlink(root.join("file.txt"), root.join("link-file")).unwrap();
    let _socket = UnixListener::bind(root.join("socket")).unwrap();
    for (files, dirs, names) in [
        (true, false, vec!["file.txt", "link-file"]),
        (false, true, vec!["dir", "link-dir"]),
        (true, true, vec!["dir", "file.txt", "link-dir", "link-file"]),
    ] {
        let expected = names
            .into_iter()
            .map(|name| root.join(name))
            .collect::<HashSet<_>>();
        assert_eq!(
            walk_entries(root, files, dirs)
                .into_iter()
                .collect::<HashSet<_>>(),
            expected
        );
        assert_eq!(
            walk_entries_cancellable(root, files, dirs, || false)
                .unwrap()
                .into_iter()
                .collect::<HashSet<_>>(),
            expected
        );
        let mut streamed = HashSet::new();
        walk_entries_stream(root, files, dirs, |path| {
            streamed.insert(path);
        });
        assert_eq!(streamed, expected);
    }
}

#[test]
fn alignment_nested_filelist_variants_do_not_replace_subtree() {
    for name in ["FILELIST.TXT", "Filelist.Txt"] {
        let temp = TempDir::new("nested-case-contract");
        let root = temp.path();
        fs::create_dir(root.join("child")).unwrap();
        let old = root.join("child/old.txt");
        fs::write(&old, "x").unwrap();
        fs::write(root.join("child/new.txt"), "x").unwrap();
        let parent = root.join("FileList.txt");
        fs::write(&parent, format!("child/old.txt\nchild/{name}\n")).unwrap();
        fs::File::options()
            .write(true)
            .open(&parent)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1)))
            .unwrap();
        fs::write(root.join("child").join(name), "new.txt\n").unwrap();
        let out = build_index_with_metadata(root, true, true, true).unwrap();
        assert!(
            contains_path(&out.entries, &old),
            "noncanonical {name} replaced subtree"
        );
        assert!(!contains_path(&out.entries, &root.join("child/new.txt")));
    }
}

#[test]
fn tc165_explicit_linked_root_writes_relative_rows_and_rejects_retargeting() {
    let tmp = TempDir::new("tc165-linked-root");
    let original = tmp.path().join("original");
    let other = tmp.path().join("other");
    let link = tmp.path().join("chosen");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&other).unwrap();
    let point_at = |target: &Path| {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, &link).unwrap();
        #[cfg(windows)]
        assert!(Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(target)
            .status()
            .unwrap()
            .success());
    };
    point_at(&original);
    let walked = WalkedRoot::capture(&link.canonicalize().unwrap()).unwrap();
    let plan_for_link = |entries: &[PathBuf], options| {
        plan_walked_filelist(&link, entries, options, Some(&walked), &|| false)
    };
    assert!(plan_filelist_write(&link, &[], FileListWriteOptions::default()).is_err());
    assert!(
        plan_walked_filelist(&link, &[], FileListWriteOptions::default(), None, &|| false).is_err()
    );
    let plan = plan_for_link(&[link.join("entry.txt")], FileListWriteOptions::default()).unwrap();
    assert_eq!(
        execute_filelist_write_plan(&plan, &|| false).status,
        FileListWriteStatus::Completed
    );
    let list = original.join("FileList.txt");
    assert_eq!(fs::read_to_string(&list).unwrap(), "entry.txt\n");
    assert!(plan_for_link(&[], FileListWriteOptions::default()).is_err());
    let plan = plan_for_link(
        &[],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    point_at(&other);
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert!(report.committed.is_empty());
    assert_eq!(fs::read_to_string(list).unwrap(), "entry.txt\n");
    assert!(!other.join("FileList.txt").exists());
}

#[test]
fn tc_161_generated_unrepresentable_name_preserves_existing_filelist() {
    let temp = TempDir::new("unsafe-row");
    let root = temp.path();
    let list = root.join("FileList.txt");
    fs::write(&list, "keep\n").unwrap();
    for name in ["split\nrow", "embedded\rreturn"] {
        let error = write_filelist(root, &[root.join(name)], "FileList.txt", false).unwrap_err();
        assert!(error.to_string().contains("cannot represent"), "{error}");
        assert_eq!(fs::read(&list).unwrap(), b"keep\n");
    }
}

#[test]
fn tc_161_generated_child_reference_quotes_comment_prefix_once() {
    let temp = TempDir::new("quoted-child");
    let root = temp.path().join("#child");
    fs::create_dir(&root).unwrap();
    let list = temp.path().join("FileList.txt");
    fs::write(&list, "original\n").unwrap();
    for _ in 0..2 {
        write_filelist(&root, &[root.join("entry")], "FileList.txt", true).unwrap();
        let text = fs::read_to_string(&list).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert_eq!(
            parse_filelist(&list, temp.path(), true, true).unwrap(),
            [temp.path().join("original"), root.join("FileList.txt")]
        );
    }
}

#[test]
fn tc_161_same_directory_list_is_never_a_subtree_override() {
    let tmp = TempDir::new("same-level");
    let root = tmp.path().canonicalize().unwrap();
    let primary = root.join("FileList.txt");
    let alternate = root.join("filelist.txt");
    fs::write(&primary, "A.txt\nfilelist.txt\n").unwrap();
    let distinct = !alternate.exists();
    if distinct {
        fs::write(&alternate, "B.txt\n").unwrap();
    }
    let modified = alternate.metadata().unwrap().modified().unwrap();
    let found = find_filelist_in_first_level(&root).unwrap();
    assert_eq!(found, primary);
    for referenced in [true, false] {
        for time in [
            modified - Duration::from_secs(60),
            modified,
            modified + Duration::from_secs(60),
        ] {
            let mut entries = vec![root.join("A.txt")];
            if referenced {
                entries.push(alternate.clone());
            }
            let before = entries.clone();
            let changed = filelist_hierarchy::apply_nested_filelist_overrides(
                &primary,
                &root,
                Some(time),
                &mut entries,
                &filelist_reader::FileListSelection::new((true, true)),
                MaxDepth::unlimited(),
                &|| false,
            )
            .unwrap();
            assert!(!changed);
            assert_eq!(entries, before);
        }
    }
    if distinct {
        fs::File::options()
            .write(true)
            .open(&primary)
            .unwrap()
            .set_modified(modified - Duration::from_secs(60))
            .unwrap();
        let index = build_index_with_metadata(&root, true, true, true).unwrap();
        assert!(contains_path(&index.entries, &root.join("A.txt")));
        assert!(!contains_path(&index.entries, &root.join("B.txt")));
    }
}

#[test]
fn tc_180_nested_filters_do_not_retarget_entries() {
    let temp = TempDir::new("nested-stable");
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("sub/src")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("sub/src/project.rs"), "child").unwrap();
    fs::write(root.join("src/project.rs"), "other").unwrap();
    fs::write(root.join("sub/FileList.txt"), "src/project.rs\nsrc\n").unwrap();
    let parent = root.join("FileList.txt");
    fs::write(&parent, "sub/FileList.txt\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&parent)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        .unwrap();
    for files_only in [false, true] {
        for depth in [3, 2] {
            let rows = build_index_with_max_depth(
                &root,
                true,
                true,
                !files_only,
                MaxDepth::limited(depth).unwrap(),
            )
            .unwrap();
            assert_eq!(
                contains_path(&rows, &root.join("sub/src/project.rs")),
                depth == 3
            );
            assert!(!contains_path(&rows, &root.join("src/project.rs")));
        }
    }
    fs::remove_file(root.join("src/project.rs")).unwrap();
    fs::remove_dir(root.join("src")).unwrap();
    fs::write(root.join("src"), "not the directory").unwrap();
    let rows = build_index_with_max_depth(&root, true, true, false, MaxDepth::unlimited()).unwrap();
    assert!(!contains_path(&rows, &root.join("src")));
}

#[cfg(unix)]
#[test]
fn tc_001_discovered_symlink_keeps_the_selected_root_as_list_base() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("linked-manifest");
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("root");
    let alias = base.join("alias");
    let sub = root.join("store");
    fs::create_dir_all(&sub).unwrap();
    symlink(&root, &alias).unwrap();
    fs::write(root.join("same"), "root").unwrap();
    for store in [&sub, &base] {
        fs::write(store.join("same"), "different").unwrap();
        let target = store.join("manifest.txt");
        fs::write(&target, "same\n").unwrap();
        for name in ["FileList.txt", "filelist.txt"] {
            let list = root.join(name);
            symlink(&target, &list).unwrap();
            for selected in [&root, &alias] {
                for depth in [MaxDepth::unlimited(), MaxDepth::limited(1).unwrap()] {
                    let result =
                        build_index_with_metadata_from_discovery_cancellable_and_max_depth(
                            selected,
                            true,
                            Some(selected.join(name)),
                            true,
                            false,
                            depth,
                            || false,
                        )
                        .unwrap();
                    assert_eq!(result.entries.len(), 1);
                    assert!(
                        contains_path(&result.entries, &root.join("same")),
                        "{:?}",
                        result.entries
                    );
                    assert_eq!(result.source, IndexSource::FileList(list.clone()));
                }
            }
            fs::remove_file(list).unwrap();
        }
    }
}

#[test]
fn tc_161_case_only_rename_replaces_only_the_same_directory() {
    let root = test_root("nested-case-rename");
    let old = root.join("Reports");
    let child = root.join("reports");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("same.txt"), "a").unwrap();
    fs::rename(&old, root.join("renaming")).unwrap();
    fs::rename(root.join("renaming"), &child).unwrap();
    let separate = !old.exists();
    if separate {
        fs::create_dir(&old).unwrap();
        fs::write(old.join("same.txt"), "b").unwrap();
    }
    fs::write(
        root.join("FileList.txt"),
        "Reports/same.txt\nReports/stale.txt\nreports/FileList.txt\n",
    )
    .unwrap();
    sleep_for_timestamp_tick();
    fs::write(child.join("FileList.txt"), "same.txt\n").unwrap();
    let out = build_index_with_metadata(&root, true, true, true).unwrap();
    assert!(contains_path(&out.entries, &child.join("same.txt")));
    // contains_path canonicalizes and would treat the two spellings as equal.
    assert_eq!(
        out.entries
            .iter()
            .filter(|entry| entry.path.ends_with("same.txt"))
            .count(),
        1 + usize::from(separate)
    );
    assert_eq!(
        contains_path(&out.entries, &old.join("stale.txt")),
        separate
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn tc_161_case_variant_directory_links_keep_their_own_rows() {
    let root = test_root("nested-case-links");
    let child = root.join("reports");
    let other = root.join("Reports");
    fs::create_dir_all(&child).unwrap();
    if !other.exists() {
        std::os::unix::fs::symlink(&child, &other).unwrap();
        fs::write(child.join("new.txt"), "new").unwrap();
        fs::write(
            root.join("FileList.txt"),
            "Reports/other.txt\nreports/FileList.txt\n",
        )
        .unwrap();
        sleep_for_timestamp_tick();
        fs::write(child.join("FileList.txt"), "new.txt\n").unwrap();
        let out = build_index_with_metadata(&root, true, true, true).unwrap();
        assert!(contains_path(&out.entries, &other.join("other.txt")));
        assert!(contains_path(&out.entries, &child.join("new.txt")));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_161_case_variant_grandchild_obeys_the_nearest_active_list() {
    let root = test_root("nested-case-times");
    let child = root.join("reports");
    let old = root.join("Reports");
    fs::create_dir_all(child.join("sub")).unwrap();
    let separate = !old.exists();
    if separate {
        fs::create_dir_all(old.join("sub")).unwrap();
    }
    fs::write(child.join("sub/new.txt"), "new").unwrap();
    fs::write(old.join("sub/old.txt"), "old").unwrap();
    let write = |dir: &Path, text: &str, seconds: u64| {
        let list = dir.join("FileList.txt");
        fs::write(&list, text).unwrap();
        fs::File::options()
            .write(true)
            .open(list)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1700000000 + seconds),
            )
            .unwrap();
    };
    write(
        &root,
        "reports/FileList.txt\nReports/sub/FileList.txt\n",
        10,
    );
    write(&old.join("sub"), "old.txt\n", 20);
    write(&child, "sub/new.txt\n", 30);
    let out = build_index_with_metadata(&root, true, true, true).unwrap();
    assert!(
        contains_path(&out.entries, &child.join("sub/new.txt")),
        "{:?}",
        out.entries
    );
    assert_eq!(
        contains_path(&out.entries, &old.join("sub/old.txt")),
        separate
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc165_text_creation_always_synchronizes_a_portable_copy() {
    let tmp = TempDir::new("portable-text");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let cache = root.join("FileList.cache");
    let options = FileListWriteOptions {
        allow_root_overwrite: true,
        propagate_to_ancestors: false,
    };
    for name in ["first", "second", "third"] {
        let plan = plan_filelist_write(&root, &[root.join(name)], options).unwrap();
        let (report, skipped) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(
            report.status,
            FileListWriteStatus::Completed,
            "{}",
            report.summary()
        );
        assert_eq!(skipped, None);
        assert!(root.join("FileList.heatmap").is_file());
        let (text, _) = super::filelist_cache::standalone_snapshot(&cache, &|| false).unwrap();
        assert_eq!(text, fs::read(&list).unwrap());
        if name == "second" {
            fs::remove_file(&list).unwrap();
            assert_eq!(find_filelist(&root), Some(cache.clone()));
        }
    }
}

#[test]
fn tc165_confirmed_text_removal_is_last_and_restores_both_companions() {
    let tmp = TempDir::new("confirmed-cache-switch");
    let root = tmp.path().canonicalize().unwrap();
    let cache = root.join("FileList.cache");
    let maps = root.join("FileList.heatmap");
    let list = root.join("FileList.txt");
    let plan = |name: &str| {
        plan_filelist_write(
            &root,
            &[root.join(name)],
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
        )
        .unwrap()
    };
    assert_eq!(
        execute_filelist_write_plan(&plan("old"), &|| false).exit_code(),
        0
    );
    let old = fs::read(&cache).unwrap();
    let old_map = fs::read(&maps).unwrap();
    let change = plan("new");
    assert!(change.write_standalone(&|| false).is_err());
    let result = change.write_cache_replacing_text(&|| fs::read(&cache).unwrap() != old);
    assert_eq!(result.unwrap_err().exit_code(), 130);
    assert_eq!(fs::read(&cache).unwrap(), old);
    assert_eq!(fs::read(&maps).unwrap(), old_map);
    assert_eq!(fs::read(&list).unwrap(), b"old\n");
    let stale = plan("changed");
    fs::write(&list, b"peer\n").unwrap();
    assert!(stale.write_cache_replacing_text(&|| false).is_err());
    assert_eq!(fs::read(&list).unwrap(), b"peer\n");
    assert_eq!(fs::read(&cache).unwrap(), old);
    plan("new").write_cache_replacing_text(&|| false).unwrap();
    assert!(!list.exists());
    assert_eq!(
        build_index(&root, true, true, true).unwrap(),
        [root.join("new")]
    );
}

#[test]
fn tc165_confirmed_text_removal_rejects_conflicting_outputs() {
    for other in ["filelist.txt", "FileList.cache", "FileList.heatmap"] {
        let tmp = TempDir::new("cache-switch-conflict");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "keep\n").unwrap();
        let peer = root.join(other);
        if peer.exists() {
            continue;
        } // Case-insensitive filesystem.
        let plan = plan_filelist_write(
            &root,
            &[root.join("new")],
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
        )
        .unwrap();
        fs::write(&peer, "unrelated\n").unwrap();
        assert!(plan.write_cache_replacing_text(&|| false).is_err());
        assert_eq!(fs::read(&list).unwrap(), b"keep\n");
        assert_eq!(fs::read(&peer).unwrap(), b"unrelated\n");
    }
}

#[test]
fn tc165_confirmed_text_removal_can_convert_a_plain_lowercase_list() {
    let tmp = TempDir::new("cache-switch-plain");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("filelist.txt");
    fs::write(&list, "old\n").unwrap();
    let plan = plan_filelist_write(
        &root,
        &[root.join("fresh")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    plan.write_cache_replacing_text(&|| false).unwrap();
    assert!(!list.exists());
    assert_eq!(
        build_index(&root, true, true, true).unwrap(),
        [root.join("fresh")]
    );
}

#[test]
fn tc165_text_creation_leaves_unrelated_companions_untouched() {
    let tmp = TempDir::new("portable-conflict");
    let root = tmp.path().canonicalize().unwrap();
    let other = root.join("FileList.heatmap");
    fs::write(&other, "foreign").unwrap();
    let plan = plan_filelist_write(
        &root,
        &[root.join("fresh")],
        FileListWriteOptions::default(),
    )
    .unwrap();
    let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Completed);
    assert_eq!(skip, Some(CacheSkip::SharedStorage));
    assert_eq!(fs::read(&other).unwrap(), b"foreign");
    assert_eq!(fs::read(root.join("FileList.txt")).unwrap(), b"fresh\n");
    assert!(!root.join("FileList.cache").exists());
}

#[test]
fn tc165_text_creation_excludes_root_management_files_even_when_updates_are_off() {
    let tmp = TempDir::new("manual-companions");
    let root = tmp.path().canonicalize().unwrap();
    let entries = [
        "FileList.txt",
        ".filelist-auto.guard",
        ".filelist-auto.checked",
        ".filelist-auto.lock",
        "child/.filelist-auto.guard",
        ".ordinary",
    ]
    .map(|name| root.join(name));
    let plan = plan_filelist_write(&root, &entries, FileListWriteOptions::default()).unwrap();
    assert_eq!(plan.created_entries, 3);
    assert_eq!(execute_filelist_write_plan(&plan, &|| false).exit_code(), 0);
    let text = fs::read_to_string(root.join("FileList.txt")).unwrap();
    assert_eq!(
        text.replace('\\', "/"),
        "FileList.txt\nchild/.filelist-auto.guard\n.ordinary\n"
    );
}

#[test]
fn tc165_confirmed_text_removal_preserves_text_if_final_scan_loses_cache() {
    let tmp = TempDir::new("cache-switch-disappeared");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let cache = root.join("FileList.cache");
    let moved = root.join("peer");
    fs::write(&list, "manual\n").unwrap();
    let plan = plan_filelist_write(
        &root,
        &[root.join("fresh")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let checks = std::cell::Cell::new(0usize);
    let result = plan.write_cache_replacing_text(&|| {
        if cache.exists() {
            checks.set(checks.get() + 1);
            // After both file checks, during validation of the text selection.
            if checks.get() == 4 {
                fs::rename(&cache, &moved).unwrap();
            }
        }
        false
    });
    assert!(moved.exists(), "the peer must have moved the new cache");
    assert!(result.is_err());
    assert_eq!(fs::read(&list).unwrap(), b"manual\n");
    assert!(!cache.exists());
    assert!(!root.join("FileList.heatmap").exists());
}

#[test]
fn tc165_confirmed_text_removal_omits_deleted_text_from_staged_rows() {
    let tmp = TempDir::new("cache-switch-staged");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "manual\n").unwrap();
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    snapshot.push(list.clone(), Some(EntryKind::file()));
    for index in 0..12000 {
        snapshot.push(
            root.join(format!("document_{index:06}_from_scan.txt")),
            Some(EntryKind::file()),
        );
    }
    let mut plan = plan_walked_rows(
        &root,
        snapshot.rows(),
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
        snapshot.walked.as_ref(),
        &|_| true,
        &|| false,
    )
    .unwrap();
    plan.exclude_replaced_text(&|| false).unwrap();
    let plan = auto::creation_plan_cancellable(plan, Some(false), &|| false).unwrap();
    plan.write_cache_replacing_text(&|| false).unwrap();
    assert_eq!(plan.created_entries, 12000);
    assert!(!list.exists());
    assert_eq!(
        build_index(&root, true, true, true).unwrap(),
        snapshot.paths[1..]
    );
}

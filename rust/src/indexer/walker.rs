use std::path::{Path, PathBuf};

use super::{MaxDepth, WalkOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkCancelled;

impl std::fmt::Display for WalkCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("walk cancelled")
    }
}

impl std::error::Error for WalkCancelled {}

pub fn walk_files(root: &Path) -> Vec<PathBuf> {
    walk_entries(root, true, false)
}

pub fn walk_dirs(root: &Path) -> Vec<PathBuf> {
    walk_entries(root, false, true)
}

pub fn walk_entries(root: &Path, include_files: bool, include_dirs: bool) -> Vec<PathBuf> {
    walk_entries_with_max_depth(root, include_files, include_dirs, MaxDepth::unlimited())
}

pub fn walk_entries_with_max_depth(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
) -> Vec<PathBuf> {
    walk_entries_cancellable_with_max_depth(root, include_files, include_dirs, max_depth, || false)
        .expect("non-cancellable walker")
}

pub fn walk_entries_cancellable<C>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
) -> Result<Vec<PathBuf>, WalkCancelled>
where
    C: Fn() -> bool,
{
    walk_entries_cancellable_with_max_depth(
        root,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
    )
}

pub fn walk_entries_cancellable_with_max_depth<C>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<Vec<PathBuf>, WalkCancelled>
where
    C: Fn() -> bool,
{
    walk_entries_cancellable_with_options(
        root,
        include_files,
        include_dirs,
        max_depth.into(),
        should_cancel,
    )
}

pub fn walk_entries_cancellable_with_options<C>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
    should_cancel: C,
) -> Result<Vec<PathBuf>, WalkCancelled>
where
    C: Fn() -> bool,
{
    collect_entries(root, include_files, include_dirs, options, should_cancel)
        .map(|(paths, _)| paths)
}

pub(crate) fn complete_filelist_walk(
    root: &Path,
    follow_links: bool,
    on_start: impl FnOnce(&super::WalkedRoot) -> anyhow::Result<()>,
    should_cancel: impl Fn() -> bool,
) -> anyhow::Result<super::WalkSnapshot> {
    if should_cancel() {
        return Err(super::IndexBuildCancelled.into());
    }
    let walked = super::WalkedRoot::standalone(root)?;
    on_start(&walked)?;
    let resolved = walked.path.clone();
    let mut paths = super::WalkSnapshot {
        walked: Some(walked),
        ..Default::default()
    };
    let mut dirs = Vec::new();
    let errors = visit(
        &resolved,
        WalkOptions {
            max_depth: MaxDepth::unlimited(),
            follow_links,
        },
        true,
        true,
        &should_cancel,
        &mut |path, kind| {
            if kind.is_dir == Some(true) {
                dirs.push(path)
            } else {
                paths.push(path, Some(kind))
            }
        },
    )
    .map_err(|_| super::IndexBuildCancelled)?;
    anyhow::ensure!(errors == 0, "Walker scan incomplete ({errors} enumeration errors). No FileList was changed. Check access and retry.");
    for dir in dirs {
        paths.push(dir, Some(crate::entry::EntryKind::dir()));
    }
    Ok(paths)
}

fn collect_entries(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
    should_cancel: impl Fn() -> bool,
) -> Result<(Vec<PathBuf>, usize), WalkCancelled> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let errors = visit(
        root,
        options,
        include_files,
        include_dirs,
        &should_cancel,
        &mut |path, is_dir| {
            if is_dir.is_dir == Some(true) {
                dirs.push(path);
            } else {
                files.push(path);
            }
        },
    )?;
    files.extend(dirs);
    Ok((files, errors))
}

// Use the adaptive serial fast path for complete batch traversal. It shares
// Windows junction and special-file policy without adding thread startup cost
// or the interactive candidate cap to CLI output/FileList creation.
fn visit<F, C>(
    root: &Path,
    options: WalkOptions,
    include_files: bool,
    include_dirs: bool,
    should_cancel: &C,
    on_entry: &mut F,
) -> Result<usize, WalkCancelled>
where
    F: FnMut(PathBuf, crate::entry::EntryKind),
    C: Fn() -> bool,
{
    let canceled = std::cell::Cell::new(false);
    let stop = || {
        if canceled.get() || should_cancel() {
            canceled.set(true);
            true
        } else {
            false
        }
    };
    let metrics = crate::walker_runtime::walk_adaptive_with_options(
        root,
        1,
        1,
        include_files,
        include_dirs,
        options,
        |entry| {
            if stop() {
                return false;
            }
            if let Some((kind, _)) = crate::walker_runtime::classify_walker_entry(
                &entry.path,
                entry.file_type,
                include_files,
                include_dirs,
            ) {
                if stop() {
                    return false;
                }
                on_entry(entry.path, kind);
            }
            true
        },
        stop,
    );
    if stop() {
        Err(WalkCancelled)
    } else {
        Ok(metrics.read_dir_errors)
    }
}

pub fn walk_entries_stream<F>(root: &Path, include_files: bool, include_dirs: bool, mut on_entry: F)
where
    F: FnMut(PathBuf),
{
    let result =
        walk_entries_stream_cancellable(root, include_files, include_dirs, || false, &mut on_entry);
    debug_assert_eq!(result, Ok(()));
}

pub fn walk_entries_stream_with_max_depth<F>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    mut on_entry: F,
) where
    F: FnMut(PathBuf),
{
    let result = walk_entries_stream_cancellable_with_max_depth(
        root,
        include_files,
        include_dirs,
        max_depth,
        || false,
        &mut on_entry,
    );
    debug_assert_eq!(result, Ok(()));
}

pub fn walk_entries_stream_cancellable<F, C>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
    on_entry: F,
) -> Result<(), WalkCancelled>
where
    F: FnMut(PathBuf),
    C: Fn() -> bool,
{
    walk_entries_stream_cancellable_with_max_depth(
        root,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
        on_entry,
    )
}

pub fn walk_entries_stream_cancellable_with_max_depth<F, C>(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
    mut on_entry: F,
) -> Result<(), WalkCancelled>
where
    F: FnMut(PathBuf),
    C: Fn() -> bool,
{
    visit(
        root,
        max_depth.into(),
        include_files,
        include_dirs,
        &should_cancel,
        &mut |path, _| on_entry(path),
    )
    .map(|_| ())
}

pub fn walk_entries_with_options(
    root: &Path,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
) -> Vec<PathBuf> {
    walk_entries_cancellable_with_options(root, include_files, include_dirs, options, || false)
        .expect("non-cancellable walker")
}

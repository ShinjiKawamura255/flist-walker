#[cfg(test)]
pub(crate) use filelist_cache::{
    test_cached_paths, with_test_dir as with_test_filelist_cache, worker_test_cache,
};
pub(crate) use filelist_cache::{
    CacheSkip, Hit as CachedFileList, MAX_ROWS as MAX_FILELIST_CACHE_ROWS,
};
pub(crate) use filelist_writer::{
    auto, execute_filelist_write_plan_with_cache, plan_walked_rows, FileSystemObjectIdentity,
    WalkedRoot,
};
mod depth;
mod filelist_cache;
mod filelist_hierarchy;

pub(crate) fn is_cache_list(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == filelist_cache::CACHE_NAME)
}

// Keep one explicit reference to a child list. Never promote an auxiliary
// cache to a reference while either hierarchy text spelling is present.
fn standalone_child_cache(path: &Path) -> bool {
    is_cache_list(path)
        && ["FileList.txt", "filelist.txt"].iter().all(|name| {
            path.with_file_name(name)
                .symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        })
        && filelist_cache::standalone(path)
}

pub(crate) fn hierarchy_name_supported(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("FileList.txt" | "filelist.txt" | filelist_cache::CACHE_NAME)
    )
}

pub(crate) fn hierarchy_name_warning(path: &Path) -> Option<&'static str> {
    (!hierarchy_name_supported(path)).then_some("Parent lists only expand FileList.txt, filelist.txt or FileList.cache. Open this folder directly or use one of those names.")
}
mod filelist_reader;
mod filelist_writer;
mod walker;
pub(crate) use filelist_writer::plan_snapshot;
pub(crate) use walker::complete_filelist_walk;

use crate::entry::{EntryDisplayKind, EntryKind};

// Walker order is also the tie-break order in the persisted list.
#[derive(Default, Debug)]
pub(crate) struct WalkSnapshot {
    // Standalone creation walks own this identity. GUI index payloads
    // carry their WalkedRoot separately on the generating index.
    walked: Option<WalkedRoot>,
    pub(crate) paths: Vec<PathBuf>,
    kinds: Vec<u8>,
}
impl WalkSnapshot {
    #[cfg(test)]
    pub(crate) fn for_root(resolved: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            walked: Some(WalkedRoot::capture(resolved)?),
            ..Self::default()
        })
    }

    pub(crate) fn with_capacity(n: usize) -> Self {
        Self {
            walked: None,
            paths: Vec::with_capacity(n),
            kinds: Vec::with_capacity(n),
        }
    }
    pub(crate) fn push(&mut self, path: PathBuf, kind: Option<EntryKind>) {
        self.paths.push(path);
        self.kinds.push(kind_code(kind));
    }
    pub(crate) fn retain(&mut self, keep: impl Fn(&Path) -> bool) {
        let mut i = 0;
        let mut j = 0;
        self.paths.retain(|path| {
            let retain = keep(path);
            if retain {
                self.kinds[j] = self.kinds[i];
                j += 1;
            }
            i += 1;
            retain
        });
        self.kinds.truncate(j);
    }
    pub(crate) fn rows(&self) -> impl Iterator<Item = (&Path, u8)> {
        self.paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_path(), self.kinds.get(i).copied().unwrap_or_default()))
    }
}
impl std::ops::Deref for WalkSnapshot {
    type Target = Vec<PathBuf>;
    fn deref(&self) -> &Self::Target {
        &self.paths
    }
}
#[cfg(test)]
impl From<Vec<PathBuf>> for WalkSnapshot {
    fn from(paths: Vec<PathBuf>) -> Self {
        Self {
            walked: None,
            paths,
            kinds: Vec::new(),
        }
    }
}
#[cfg(test)]
impl PartialEq<Vec<PathBuf>> for WalkSnapshot {
    fn eq(&self, paths: &Vec<PathBuf>) -> bool {
        self.paths == *paths
    }
}

pub(crate) fn kind_code(kind: Option<EntryKind>) -> u8 {
    match kind.map(|k| k.display) {
        Some(EntryDisplayKind::File) => 1,
        Some(EntryDisplayKind::Dir) => 2,
        Some(EntryDisplayKind::Link) => match kind.and_then(EntryKind::snapshot_is_dir) {
            Some(false) => 4,
            Some(true) => 5,
            None => 3,
        },
        _ => 0,
    }
}

use crate::entry::Entry;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tracing::info;

// Hints only. Bound speculative allocations even for huge or duplicate-heavy
// lists. Both the writer and the cache can grow beyond these initial sizes.
const FILELIST_RESERVE_ROWS: usize = 1_000_000;
const FILELIST_ESTIMATED_ROW_BYTES: usize = 32;

pub use depth::MaxDepth;
pub use filelist_reader::{
    apply_filelist_hierarchy_overrides, apply_filelist_hierarchy_overrides_with_max_depth,
    build_entries_from_filelist_hierarchy, build_entries_from_filelist_hierarchy_with_max_depth,
    find_filelist, find_filelist_in_first_level, find_filelist_in_first_level_cancellable,
    parse_filelist, parse_filelist_stream, parse_filelist_stream_with_max_depth,
    parse_filelist_with_max_depth, FileListDiscoveryCanceled,
};
pub(crate) use filelist_reader::{
    higher_priority_text, FileListRow, FileListSelection, GuiRoot, HierarchyEntry,
};
pub use filelist_writer::{
    ancestor_filelist_propagation_needed, build_filelist_text, build_filelist_text_cancellable,
    execute_filelist_write_plan, has_ancestor_filelists, plan_filelist_write,
    plan_filelist_write_cancellable, write_filelist, write_filelist_cancellable,
    FileListWriteFailure, FileListWriteOptions, FileListWritePlan, FileListWriteReport,
    FileListWriteStatus, FileListWriteTarget, FileListWriteTargetKind,
};
#[cfg(test)]
pub(crate) use filelist_writer::{
    plan_filelist_write_cancellable_with_ancestor_boundary, plan_walked_filelist,
};
pub use walker::{
    walk_dirs, walk_entries, walk_entries_cancellable, walk_entries_cancellable_with_max_depth,
    walk_entries_cancellable_with_options, walk_entries_stream, walk_entries_stream_cancellable,
    walk_entries_stream_cancellable_with_max_depth, walk_entries_stream_with_max_depth,
    walk_entries_with_max_depth, walk_entries_with_options, walk_files, WalkCancelled,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexBuildCancelled;

impl std::fmt::Display for IndexBuildCancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("index build cancelled")
    }
}

impl std::error::Error for IndexBuildCancelled {}

pub fn is_index_build_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<IndexBuildCancelled>().is_some()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexSource {
    FileList(PathBuf),
    Walker,
    None,
}

/// Per-request traversal policy. FileList reads apply only the depth boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WalkOptions {
    pub max_depth: MaxDepth,
    pub follow_links: bool,
}

impl From<MaxDepth> for WalkOptions {
    fn from(max_depth: MaxDepth) -> Self {
        Self {
            max_depth,
            follow_links: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct IndexBuildResult {
    pub entries: Vec<Entry>,
    pub source: IndexSource,
}

pub fn build_index_with_metadata(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
) -> Result<IndexBuildResult> {
    build_index_with_metadata_and_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
    )
}

pub fn build_index_with_metadata_and_max_depth(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
) -> Result<IndexBuildResult> {
    build_index_with_metadata_cancellable_and_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        max_depth,
        || false,
    )
}

pub fn build_index_with_metadata_cancellable<C>(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
) -> Result<IndexBuildResult>
where
    C: Fn() -> bool,
{
    build_index_with_metadata_cancellable_and_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
    )
}

pub fn build_index_with_metadata_cancellable_and_max_depth<C>(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<IndexBuildResult>
where
    C: Fn() -> bool,
{
    build_index_with_metadata_cancellable_and_options(
        root,
        use_filelist,
        include_files,
        include_dirs,
        max_depth.into(),
        should_cancel,
    )
}

pub fn build_index_with_metadata_cancellable_and_options<C>(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
    should_cancel: C,
) -> Result<IndexBuildResult>
where
    C: Fn() -> bool,
{
    // Regression guard: an empty kind scope has no observable source and must
    // avoid even the cancellable FileList discovery wrapper.
    if !include_files && !include_dirs {
        return Ok(IndexBuildResult {
            entries: Vec::new(),
            source: IndexSource::None,
        });
    }
    let discovered_filelist = if use_filelist {
        find_filelist_in_first_level_cancellable(root, &should_cancel)
            .map_err(|_| anyhow::Error::new(IndexBuildCancelled))?
    } else {
        None
    };
    build_index_with_metadata_from_discovery_cancellable_and_options(
        root,
        use_filelist,
        discovered_filelist,
        include_files,
        include_dirs,
        options,
        should_cancel,
    )
}

/// Builds an index from a FileList discovery result owned by the caller.
///
/// Regression guard: callers that must inspect whether FileList is required
/// pass that same result here; rediscovering it can duplicate directory I/O and
/// let an obsolete TUI request continue after freshness changed.
pub fn build_index_with_metadata_from_discovery_cancellable_and_max_depth<C>(
    root: &Path,
    use_filelist: bool,
    discovered_filelist: Option<PathBuf>,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<IndexBuildResult>
where
    C: Fn() -> bool,
{
    build_index_with_metadata_from_discovery_cancellable_and_options(
        root,
        use_filelist,
        discovered_filelist,
        include_files,
        include_dirs,
        max_depth.into(),
        should_cancel,
    )
}

pub fn build_index_with_metadata_from_discovery_cancellable_and_options<C>(
    root: &Path,
    use_filelist: bool,
    discovered_filelist: Option<PathBuf>,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
    should_cancel: C,
) -> Result<IndexBuildResult>
where
    C: Fn() -> bool,
{
    build_from_discovery(
        root,
        use_filelist,
        discovered_filelist,
        (include_files, include_dirs),
        options,
        None,
        should_cancel,
    )
    .map(|(result, _)| result)
}

pub(crate) fn build_from_discovery(
    root: &Path,
    use_filelist: bool,
    discovered_filelist: Option<PathBuf>,
    (include_files, include_dirs): (bool, bool),
    options: WalkOptions,
    batch_query: Option<&str>,
    should_cancel: impl Fn() -> bool,
) -> Result<(IndexBuildResult, usize)> {
    let started_at = Instant::now();
    if !include_files && !include_dirs {
        return Ok((
            IndexBuildResult {
                entries: Vec::new(),
                source: IndexSource::None,
            },
            0,
        ));
    }
    if should_cancel() {
        return Err(IndexBuildCancelled.into());
    }

    let requested_root = root;
    let root = requested_root
        .canonicalize()
        .unwrap_or_else(|_| requested_root.to_path_buf());
    let discovered_filelist = discovered_filelist.map(|filelist| {
        // Rebase the discovery result just as the GUI does. Canonicalizing
        // the final component would move relative rows to a symlink's target
        // directory and turn a root list into a nested override.
        if let Ok(relative) = filelist.strip_prefix(requested_root) {
            root.join(relative)
        } else if let (Some(parent), Some(name)) = (filelist.parent(), filelist.file_name()) {
            // A caller may already have resolved the root (Windows verbatim
            // prefix, or another spelling of the same directory).
            parent
                .canonicalize()
                .map(|dir| dir.join(name))
                .unwrap_or(filelist)
        } else {
            filelist
        }
    });
    let mut filelist_total = None;
    let result = if use_filelist {
        if let Some(filelist) = discovered_filelist {
            let (entries, total) = filelist_reader::read_hierarchy(
                &filelist,
                &root,
                (include_files, include_dirs),
                options.max_depth,
                batch_query,
                &should_cancel,
            )
            .map_err(|error| {
                if should_cancel() {
                    anyhow::Error::new(IndexBuildCancelled)
                } else {
                    error
                }
            })?;
            filelist_total = Some(total);
            IndexBuildResult {
                entries: entries.into_iter().map(Entry::from).collect(),
                source: IndexSource::FileList(filelist),
            }
        } else {
            IndexBuildResult {
                entries: walk_entries_cancellable_with_options(
                    &root,
                    include_files,
                    include_dirs,
                    options,
                    &should_cancel,
                )
                .map_err(|_| anyhow::Error::new(IndexBuildCancelled))?
                .into_iter()
                .map(Entry::from)
                .collect(),
                source: IndexSource::Walker,
            }
        }
    } else {
        IndexBuildResult {
            entries: walk_entries_cancellable_with_options(
                &root,
                include_files,
                include_dirs,
                options,
                &should_cancel,
            )
            .map_err(|_| anyhow::Error::new(IndexBuildCancelled))?
            .into_iter()
            .map(Entry::from)
            .collect(),
            source: IndexSource::Walker,
        }
    };
    if should_cancel() {
        return Err(IndexBuildCancelled.into());
    }
    let total = filelist_total.unwrap_or(result.entries.len());
    info!(
        root = %root.display(),
        use_filelist,
        include_files,
        include_dirs,
        max_depth = ?options.max_depth.value(),
        entry_count = total,
        source = ?result.source,
        elapsed_ms = started_at.elapsed().as_millis(),
        "index build completed"
    );
    Ok((result, total))
}

pub fn build_index(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
) -> Result<Vec<PathBuf>> {
    build_index_cancellable(root, use_filelist, include_files, include_dirs, || false)
}

pub fn build_index_with_max_depth(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
) -> Result<Vec<PathBuf>> {
    build_index_cancellable_with_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        max_depth,
        || false,
    )
}

pub fn build_index_cancellable<C>(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    should_cancel: C,
) -> Result<Vec<PathBuf>>
where
    C: Fn() -> bool,
{
    build_index_cancellable_with_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        MaxDepth::unlimited(),
        should_cancel,
    )
}

pub fn build_index_cancellable_with_max_depth<C>(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    max_depth: MaxDepth,
    should_cancel: C,
) -> Result<Vec<PathBuf>>
where
    C: Fn() -> bool,
{
    Ok(build_index_with_metadata_cancellable_and_max_depth(
        root,
        use_filelist,
        include_files,
        include_dirs,
        max_depth,
        should_cancel,
    )?
    .entries
    .into_iter()
    .map(|entry| entry.path)
    .collect())
}

#[cfg(test)]
mod tests;

pub fn build_index_with_metadata_and_options(
    root: &Path,
    use_filelist: bool,
    include_files: bool,
    include_dirs: bool,
    options: WalkOptions,
) -> Result<IndexBuildResult> {
    build_index_with_metadata_cancellable_and_options(
        root,
        use_filelist,
        include_files,
        include_dirs,
        options,
        || false,
    )
}

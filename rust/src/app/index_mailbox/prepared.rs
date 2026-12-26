//! The index worker prepares the expensive part of each FileList batch before
//! publication. The original rows remain authoritative across policy changes,
//! stale routing and Active/Warm handoffs. Both travel in one mailbox slot.
use super::{FileListFilter, IndexResponseMailbox};
use crate::app::cache::{HintKeys, KindHints};
use crate::app::tab_state::TabBuildPayload;
use crate::app::Entry;
use crate::app::{FlistWalkerApp, IndexEntry, IndexSource};
use crate::entry::{EntryKind, EntryView};
use crate::ignore_list::IgnoreRules;
use crate::query::{CompiledIgnoreTerms, QueryScope};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

impl EntryView for IndexEntry {
    fn path(&self) -> &Path {
        &self.path
    }

    fn kind(&self) -> Option<EntryKind> {
        self.entry_kind()
    }
}

struct FileListPlan {
    root: PathBuf,
    rules: std::sync::Weak<IgnoreRules>,
    filter: FileListFilter,
    uses_ignore: bool,
    // A performance hint only. Each frame and boundary is checked even
    // if the helper hasn't seen the producer stop the ordered run yet.
    order_misses: AtomicUsize,
}

impl FileListPlan {
    fn ordered_hints(&self, rows: &[impl EntryView]) -> bool {
        if self.order_misses.load(Ordering::Relaxed) >= KindHints::MAX_ORDERED_RUNS {
            return false;
        }
        if rows.len() >= 32 && increasing_hints(rows) {
            return true;
        }
        // A single out-of-order path only disqualifies its own frame.
        // Bound unsuccessful scans on a repeatedly disordered stream.
        self.order_misses.fetch_add(1, Ordering::Relaxed);
        false
    }

    fn needs_candidates(&self) -> bool {
        self.uses_ignore || !self.filter.files || !self.filter.dirs
    }
}

pub(in crate::app) struct FileListBuilder {
    plan: Arc<FileListPlan>,
    rules: Arc<IgnoreRules>,
    ignore: Option<CompiledIgnoreTerms>,
}

pub(in crate::app) struct PreparedBatch {
    plan: Arc<FileListPlan>,
    pub(in crate::app) visible: Vec<Entry>,
    hints: Vec<(u64, usize)>,
    ordered: bool,
    packed: bool,
    filterable: bool,
}

impl FileListBuilder {
    pub(in crate::app) fn new(mailbox: &IndexResponseMailbox, root: &Path) -> Option<Self> {
        let input = mailbox.ignore_plan.get()?;
        let filter = input.filelist_filter?;
        let rules = mailbox
            .loaded_rules
            .get()
            .unwrap_or(&input.previous)
            .clone();
        let uses_ignore = filter.enabled && !rules.is_empty();
        Some(Self {
            plan: Arc::new(FileListPlan {
                root: root.to_owned(),
                rules: Arc::downgrade(&rules),
                filter,
                uses_ignore,
                order_misses: AtomicUsize::new(0),
            }),
            ignore: uses_ignore
                .then(|| CompiledIgnoreTerms::from_rules(&rules, filter.ignore_case)),
            rules,
        })
    }

    // Glob and path matching already occupy the preparation thread.
    // Leave path expansion on the receiver in that case.
    pub(in crate::app) fn can_expand_root(&self) -> bool {
        self.ignore.is_none() || self.rules.only_literal_file_names()
    }

    pub(in crate::app) fn can_prepare(row: &IndexEntry) -> bool {
        !row.kind_known && !(row.kind.is_link() && row.kind.is_dir.is_some())
    }

    pub(in crate::app) fn prepare(
        &self,
        entries: &[IndexEntry],
        current: impl Fn() -> bool,
    ) -> Result<Option<PreparedBatch>, ()> {
        let mut visible = Vec::with_capacity(if self.plan.needs_candidates() {
            entries.len()
        } else {
            0
        });
        let Some(mut batch) = self.scan(entries, false, current, Self::can_prepare, |i| {
            visible.push(Entry::from(entries[i].clone()));
        })?
        else {
            return Ok(None);
        };
        batch.visible = visible;
        Ok(Some(batch))
    }

    pub(in crate::app) fn prepare_frame(
        &self,
        rows: Vec<IndexEntry>,
        current: impl Fn() -> bool,
    ) -> Result<(PreparedBatch, Vec<Entry>), ()> {
        // Only the bounded helper can send us an owned frame. Scan before
        // moving paths so an excluded row needs no duplicate allocation.
        let mut selected = Vec::with_capacity(if self.plan.needs_candidates() {
            rows.len()
        } else {
            0
        });
        let mut bytes = 0;
        let mut batch = self
            .scan(
                &rows,
                self.plan.ordered_hints(&rows),
                current,
                Self::can_prepare,
                |i| {
                    selected.push(i);
                    bytes += rows[i].path.as_os_str().len();
                },
            )?
            .ok_or(())?;
        let entries = Entry::from_frame(rows, bytes);
        batch.visible = selected.into_iter().map(|i| entries[i].clone()).collect();
        Ok((batch, entries))
    }

    // Packed frames already own the original rows. Cloning a retained
    // handle keeps the same bytes alive, even across a filter change.
    pub(in crate::app) fn prepare_packed(
        &self,
        rows: Vec<Entry>,
        current: impl Fn() -> bool,
    ) -> Result<(PreparedBatch, Vec<Entry>), ()> {
        let mut visible = Vec::with_capacity(if self.plan.needs_candidates() {
            rows.len()
        } else {
            0
        });
        let mut batch = self
            .scan(
                &rows,
                self.plan.ordered_hints(&rows),
                current,
                |_| true,
                |i| {
                    visible.push(rows[i].clone());
                },
            )?
            .ok_or(())?;
        batch.visible = visible;
        batch.packed = true;
        Ok((batch, rows))
    }

    fn scan<R: EntryView>(
        &self,
        entries: &[R],
        ordered: bool,
        current: impl Fn() -> bool,
        eligible: impl Fn(&R) -> bool,
        mut retain: impl FnMut(usize),
    ) -> Result<Option<PreparedBatch>, ()> {
        let p = self.plan.filter;
        let filter = self.plan.needs_candidates();
        let mut hints = Vec::new();
        let mut keys = HintKeys::default();
        let mut filterable = false;
        let mut scratch = String::new();
        let scope = QueryScope {
            root: Some(&self.plan.root),
            prefer_relative: true,
            ignore_case: p.ignore_case,
        };
        for (offset, row) in entries.iter().enumerate() {
            if offset % 128 == 0 && !current() {
                return Err(());
            }
            // Probes can turn a directory marker back into an unresolved link.
            // Use the ordinary ingest path for those and live resolutions.
            if !eligible(row) {
                return Ok(None);
            }
            let path = row.path();
            let kind = row.kind();
            if let Some(hint) = kind.filter(|k| k.needs_resolution()) {
                if !ordered {
                    hints.push((keys.key(path), offset));
                }
                filterable |= hint.snapshot_is_dir().is_some();
            }
            if filter
                && crate::entry::Entry::kind_matches_filelist_filter(kind, p.files, p.dirs)
                && !self.ignore.as_ref().is_some_and(|ignore| {
                    ignore.matches_entry_buffered(path, scope, &mut scratch, || {
                        self.rules.is_directory_parts(path, kind)
                    })
                })
            {
                retain(offset);
            }
        }
        Ok(Some(PreparedBatch {
            plan: self.plan.clone(),
            visible: Vec::new(),
            hints,
            ordered,
            packed: false,
            filterable,
        }))
    }
}

// For a run of siblings the component comparison reduces to the name.
// Require an exact parent spelling ending in a separator. Mixed directories,
// dot segments and non-canonical suffixes use the ordinary component walk.
fn ordered_sibling_prefix(rows: &[impl EntryView]) -> usize {
    let Some(first) = rows.first() else {
        return 0;
    };
    let path = first.path();
    let Some(name) = path.file_name() else {
        return 0;
    };
    let Some(parent) = path
        .as_os_str()
        .as_encoded_bytes()
        .strip_suffix(name.as_encoded_bytes())
    else {
        return 0;
    };
    if !parent
        .last()
        .is_some_and(|&c| std::path::is_separator(c as char))
    {
        return 0;
    }
    let mut previous: &[u8] = &[];
    for (i, row) in rows.iter().enumerate() {
        if !row.kind().is_some_and(EntryKind::needs_resolution) {
            return i;
        }
        let Some(name) = row
            .path()
            .as_os_str()
            .as_encoded_bytes()
            .strip_prefix(parent)
        else {
            return i;
        };
        if previous >= name
            || matches!(name, b"." | b"..")
            || name.contains(&b'/')
            || (cfg!(windows) && name.contains(&b'\\'))
        {
            return i;
        }
        previous = name;
    }
    rows.len()
}

// Only called for a bounded frame on the preparation thread. Comparing
// full paths per row repeats the common parent walk for every sibling.
fn increasing_hints(rows: &[impl EntryView]) -> bool {
    let proven = ordered_sibling_prefix(rows);
    if proven == rows.len() {
        return true;
    }
    // Include the last proven row so a change of parent cannot hide
    // a duplicate or inversion at the boundary.
    let rows = &rows[proven.saturating_sub(1)..];
    let mut previous: Option<(&Path, &Path, &std::ffi::OsStr)> = None;
    for row in rows {
        if !row.kind().is_some_and(EntryKind::needs_resolution) {
            return false;
        }
        let path = row.path();
        let mut parts = path.components();
        let Some(std::path::Component::Normal(name)) = parts.next_back() else {
            return false;
        };
        let parent = parts.as_path();
        if let Some((prev, dir, file)) = previous {
            let increasing = if dir.as_os_str() == parent.as_os_str() {
                file < name
            } else {
                prev < path
            };
            if !increasing {
                return false;
            }
        }
        previous = Some((path, parent, name));
    }
    true
}

// On a growth boundary, use the remaining raw slots as an upper bound for
// additional candidates. Ignore sparse prefixes and avoid speculating far
// ahead of actual demand, even when the cache advertises millions of rows.
fn dense_candidate_target(
    raw_capacity: usize,
    seen: usize,
    retained: usize,
    capacity: usize,
) -> Option<usize> {
    const EXTRA_SLOTS: usize = (64 * 1024 * 1024) / size_of::<Entry>();
    // A normal doubling of the raw vector needs no matching speculation.
    if retained <= capacity
        || retained > seen
        || retained < seen - seen / 8
        || raw_capacity <= seen.saturating_mul(2)
    {
        return None;
    }
    let remaining = raw_capacity.checked_sub(seen)?;
    let target = retained.checked_add(remaining)?;
    let normal = capacity.saturating_mul(2);
    (target > normal && target <= retained.saturating_mul(8) && target - normal <= EXTRA_SLOTS)
        .then_some(target)
}

impl FileListPlan {
    // A prepared batch and either handoff must refer to the same build
    // policy. Ownership, filter coverage and remaining capacity differ
    // between consumers and are checked at the point of application.
    fn matches_input(
        &self,
        build: &TabBuildPayload,
        root: &Path,
        rules: &Arc<IgnoreRules>,
        filter: FileListFilter,
    ) -> bool {
        !build.filelist_reload
            && !build.creation_only
            && build.pending_entries.is_empty()
            && matches!(build.index.source, IndexSource::FileList(_))
            && !build.entry_kind_cache.hints.has_resolved
            && self.root == root
            && self.filter.files == filter.files
            && self.filter.dirs == filter.dirs
            && self.filter.ignore_case == filter.ignore_case
            && self.rules.as_ptr() == Arc::as_ptr(rules)
            && self.uses_ignore == (filter.enabled && !rules.is_empty())
    }

    fn compatible(&self, app: &FlistWalkerApp) -> bool {
        let runtime = &app.shell.runtime;
        self.matches_input(
            &app.shell.indexing.build,
            &runtime.root,
            &runtime.ignore_list_terms,
            FileListFilter {
                files: runtime.include_files,
                dirs: runtime.include_dirs,
                enabled: app.shell.ui.ignore_list_enabled,
                ignore_case: runtime.ignore_case,
            },
        )
            // A restored query can borrow these rows on the first frame
            // without allocating a second, identical candidate array.
            && (app.should_track_incremental_filtered_entries() == self.needs_candidates()
                || (!self.needs_candidates() && app.resuming_filelist_search()))
    }
}

mod assembly;
pub(in crate::app) use assembly::Assembly;
pub(super) use assembly::Offer;

impl PreparedBatch {
    pub(in crate::app) fn applicable(&self, app: &FlistWalkerApp, count: usize) -> bool {
        self.plan.compatible(app)
            && app
                .shell
                .indexing
                .build
                .borrowed_tail_len()
                .saturating_add(count)
                <= super::super::pipeline::MAX_PENDING_INDEX_ENTRIES
    }

    fn append_rows(
        mut self,
        build: &mut TabBuildPayload,
        current: bool,
        entries: Vec<impl Into<Entry>>,
    ) {
        let base = build.live_len();
        let initial = base == 0 && build.filtered_len() == 0;
        // Seed the first pair without guessing the final filter ratio.
        if initial && !self.visible.is_empty() {
            let slots = build.index.entries.capacity().min(2048);
            let _ = build.incremental_filtered_entries.try_reserve_exact(slots);
        }
        let capacity = build.live_capacity();
        let hints = &mut build.entry_kind_cache.hints;
        hints.filterable |= self.filterable;
        hints.prepare_filelist_batch(capacity, base, self.hints.len());
        for (key, offset) in self.hints {
            hints.insert_key(key, base + offset);
        }
        build
            .index
            .entries
            .extend(entries.into_iter().map(Into::into));
        let prefix = build
            .search_prefix
            .as_deref()
            .map_or(&[][..], Vec::as_slice);
        if self.ordered && !hints.extend_ordered(prefix, &build.index.entries, base) {
            // All run slots are in use. Hash this frame (and any already
            // in flight) here, then use normal helper hashing for the rest.
            self.plan
                .order_misses
                .store(KindHints::MAX_ORDERED_RUNS, Ordering::Relaxed);
            let mut keys = HintKeys::default();
            for (offset, entry) in build.index.entries[base - prefix.len()..]
                .iter()
                .enumerate()
            {
                hints.insert_key(keys.key(entry.path()), base + offset);
            }
        }
        // A borrowed prefix owns its original allocation. Never size a
        // temporary tail for the entire list.
        if current && build.filtered_prefix.is_none() && build.prefix().is_empty() {
            let candidates = &mut build.incremental_filtered_entries;
            if let Some(target) = dense_candidate_target(
                build.index.entries.capacity(),
                build.index.entries.len(),
                candidates.len() + self.visible.len(),
                candidates.capacity(),
            ) {
                // A failed speculative reservation falls back to normal growth.
                let _ = candidates.try_reserve_exact(target - candidates.len());
            }
        }
        build.incremental_filtered_entries.append(&mut self.visible);
    }
    pub(in crate::app) fn append(self, app: &mut FlistWalkerApp, entries: Vec<IndexEntry>) {
        let track = self.plan.needs_candidates();
        let current = app.incremental_entry_filter_current();
        let build = &mut app.shell.indexing.build;
        let initial = build.live_len() == 0 && build.filtered_len() == 0;
        self.append_rows(build, current, entries);
        if track && (initial || current) {
            app.mark_incremental_entry_filter_current();
        }
    }
}

#[cfg(test)]
#[test]
fn tc_151_prepared_filelist_limits_candidate_reservation() {
    let n = 32_768;
    // Don't reserve on a small sample, or until growth is actually needed.
    assert_eq!(dense_candidate_target(8 * n + 1, n, n, n / 2), None);
    assert_eq!(dense_candidate_target(8 * n, n, n, n), None);
    assert_eq!(dense_candidate_target(8 * n, n, n, n / 2), Some(8 * n));
    // Filtered-out rows never count towards the target. Avoid guessing
    // for sparse lists and for normally growing, unreserved input.
    assert_eq!(
        dense_candidate_target(4 * n, n, 7 * n / 8, n / 2),
        Some(4 * n - n / 8)
    );
    assert_eq!(dense_candidate_target(4 * n, n, 7 * n / 8 - 1, n / 2), None);
    assert_eq!(dense_candidate_target(4 * n, n, 0, 0), None);
    assert_eq!(dense_candidate_target(2 * n, n, n, n / 2), None);
    let limit = 64 * 1024 * 1024 / size_of::<Entry>();
    assert_eq!(
        dense_candidate_target(3 * limit, limit, limit, limit / 2),
        None
    );
}

#[test]
fn tc_151_prepared_filelist_order_matches_native_components() {
    fn row(name: impl Into<PathBuf>) -> IndexEntry {
        IndexEntry {
            path: name.into(),
            kind: crate::entry::EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        }
    }
    let mut samples = vec![
        row("a"),
        row("./a"),
        row("A"),
        row("a/"),
        row("a//./b"),
        row("a/b"),
        row("a/b/."),
        row("a/b/c"),
        row("a/z"),
        row("a/../z"),
        row("d/あ"),
        row("d/え"),
        row("d/Ａ"),
        row("/d/foo"),
        row("d/foo"),
    ];
    #[cfg(windows)]
    samples.extend([
        row(r"C:\d\File"),
        row(r"c:\d\file"),
        row(r"C:/d/File"),
        row(r"\\?\C:\d\File"),
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        samples.push(row(std::ffi::OsString::from_vec(b"d/\xff".to_vec())));
    }
    for left in &samples {
        for right in &samples {
            let pair = [left.clone(), right.clone()];
            assert_eq!(increasing_hints(&pair), left.path < right.path, "{pair:?}");
        }
    }
    assert!(!increasing_hints(&[row("a"), row("b/..")]));
    let unknown = IndexEntry {
        kind: crate::entry::EntryKind::other(),
        ..row("b")
    };
    assert!(!increasing_hints(&[row("a"), unknown]));
}

#[test]
fn tc_151_prepared_filelist_order_proves_only_strict_siblings() {
    let increasing_siblings = |rows: &[IndexEntry]| ordered_sibling_prefix(rows) == rows.len();
    let row = |path: PathBuf| IndexEntry {
        path,
        kind: crate::entry::EntryKind::filelist_hint(1).unwrap(),
        kind_known: false,
    };
    let mut rows: Vec<_> = (0..34)
        .map(|i| row(PathBuf::from(format!("folder/file{i:03}"))))
        .collect();
    rows.push(row("folder/z".into()));
    rows.push(row("folder/あ".into()));
    assert!(increasing_siblings(&rows));
    for other in [
        "folder/.",
        "folder/",
        "folder/..",
        "folder/あ",
        "folder/い/子",
        "folder/い/",
        "folder/z",
        "other/い",
    ] {
        let mut mixed = rows.clone();
        mixed.push(row(other.into()));
        assert_eq!(ordered_sibling_prefix(&mixed), rows.len(), "{other}");
        assert_eq!(
            increasing_hints(&mixed),
            mixed.windows(2).all(|pair| pair[0].path < pair[1].path),
            "{other}"
        );
    }
    let mut mixed = rows.clone();
    mixed.push(row("other/b".into()));
    mixed.push(row("other/a".into()));
    assert_eq!(ordered_sibling_prefix(&mixed), rows.len());
    assert!(!increasing_hints(&mixed));
    rows[32].kind_known = true;
    rows[32].kind = crate::entry::EntryKind::file();
    assert!(!increasing_siblings(&rows));
    // Raw path bytes and native component order can disagree here.
    assert!(!increasing_siblings(&[
        row("d/a.b".into()),
        row("d/a/z".into())
    ]));
    #[cfg(windows)]
    {
        for root in [r"C:\d", r"\\?\C:\d", r"\\server\share\d"] {
            assert!(increasing_siblings(&[
                row(PathBuf::from(root).join("a")),
                row(PathBuf::from(root).join("b"))
            ]));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let path = std::ffi::OsString::from_vec(b"folder/\xff".to_vec());
        assert!(increasing_siblings(&[
            row("folder/x".into()),
            row(path.into())
        ]));
    }
}

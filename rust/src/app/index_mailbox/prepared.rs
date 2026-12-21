//! The index worker prepares the expensive part of each FileList batch before
//! publication. The original rows remain authoritative across policy changes,
//! stale routing and Active/Warm handoffs. Both travel in one mailbox slot.
use super::IndexResponseMailbox;
use crate::app::cache::HintKeys;
use crate::app::Entry;
use crate::app::{FlistWalkerApp, IndexEntry, IndexSource};
use crate::ignore_list::IgnoreRules;
use crate::query::{CompiledIgnoreTerms, QueryScope};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct FileListPlan {
    root: PathBuf,
    rules: std::sync::Weak<IgnoreRules>,
    filter: super::FileListFilter,
    uses_ignore: bool,
}

impl FileListPlan {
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
            }),
            ignore: uses_ignore
                .then(|| CompiledIgnoreTerms::from_rules(&rules, filter.ignore_case)),
            rules,
        })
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
        let Some(mut batch) = self.scan(entries, current, |i| {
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
            .scan(&rows, current, |i| {
                selected.push(i);
                bytes += rows[i].path.as_os_str().len();
            })?
            .ok_or(())?;
        let entries = Entry::from_frame(rows, bytes);
        batch.visible = selected.into_iter().map(|i| entries[i].clone()).collect();
        Ok((batch, entries))
    }

    fn scan(
        &self,
        entries: &[IndexEntry],
        current: impl Fn() -> bool,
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
            if !Self::can_prepare(row) {
                return Ok(None);
            }
            if row.kind.needs_resolution() {
                hints.push((keys.key(&row.path), offset));
                filterable |= row.kind.snapshot_is_dir().is_some();
            }
            if filter {
                let kind = row.entry_kind();
                if crate::entry::Entry::kind_matches_filelist_filter(kind, p.files, p.dirs)
                    && !self.ignore.as_ref().is_some_and(|ignore| {
                        ignore.matches_entry_buffered(&row.path, scope, &mut scratch, || {
                            self.rules.is_directory_parts(&row.path, kind)
                        })
                    })
                {
                    retain(offset);
                }
            }
        }
        Ok(Some(PreparedBatch {
            plan: self.plan.clone(),
            visible: Vec::new(),
            hints,
            filterable,
        }))
    }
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
    fn compatible(&self, app: &FlistWalkerApp) -> bool {
        let runtime = &app.shell.runtime;
        let build = &app.shell.indexing.build;
        !build.filelist_reload
            && !app.collecting_filelist_only()
            && build.pending_entries.is_empty()
            && matches!(build.index.source, IndexSource::FileList(_))
            && !build.entry_kind_cache.hints.has_resolved
            && self.root == runtime.root
            && self.filter.files == runtime.include_files
            && self.filter.dirs == runtime.include_dirs
            && self.filter.ignore_case == runtime.ignore_case
            && self.rules.as_ptr() == Arc::as_ptr(&runtime.ignore_list_terms)
            && self.uses_ignore
                == (app.shell.ui.ignore_list_enabled && !runtime.ignore_list_terms.is_empty())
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
        build: &mut crate::app::tab_state::TabBuildPayload,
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
        let hints = &mut build.entry_kind_cache.hints;
        hints.filterable |= self.filterable;
        hints.prepare_filelist_batch(build.index.entries.capacity(), base, self.hints.len());
        for (key, offset) in self.hints {
            hints.insert_key(key, base + offset);
        }
        build
            .index
            .entries
            .extend(entries.into_iter().map(Into::into));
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

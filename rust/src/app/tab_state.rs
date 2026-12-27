pub(super) use super::query_state::TabQueryState;
use super::{
    normalize_windows_path_buf, EntryKindCacheState, FlistWalkerApp, PendingActiveIndexFinish,
    PendingIndexRefreshMode, ResultSortMode, ResultSortScope, SavedTabState, TabAccentColor,
};
use crate::app::worker::protocol::IndexEntry;
use crate::app::Entry;
use crate::entry::EntryKind;
use crate::indexer::IndexSource;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::mem;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone)]
pub(super) struct LiveIndex {
    pub(super) entries: Vec<Entry>,
    pub(super) source: IndexSource,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TabResourceLifecycle {
    #[default]
    Dormant,
    Loading,
    Ready,
    Refreshing,
    Failed,
    Evicted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct TabResourceState {
    lifecycle: TabResourceLifecycle,
    committed_snapshot_present: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabResourceTransition {
    Begin,
    Success,
    Failure,
    Cancel,
    Evict,
    ReclaimFullRollback(TabResourceState),
    SnapshotRemoved,
    SnapshotRestored,
    Dormant,
    Reset,
}

impl TabResourceState {
    pub(super) const fn new(
        lifecycle: TabResourceLifecycle,
        committed_snapshot_present: bool,
    ) -> Self {
        Self {
            lifecycle,
            committed_snapshot_present,
        }
    }

    const fn reduced(self, transition: TabResourceTransition) -> Self {
        match transition {
            TabResourceTransition::Begin => Self::new(
                if self.committed_snapshot_present {
                    TabResourceLifecycle::Refreshing
                } else {
                    TabResourceLifecycle::Loading
                },
                self.committed_snapshot_present,
            ),
            TabResourceTransition::Success => Self::new(TabResourceLifecycle::Ready, true),
            TabResourceTransition::Failure => Self::new(
                TabResourceLifecycle::Failed,
                self.committed_snapshot_present,
            ),
            TabResourceTransition::Cancel => Self::new(
                if self.committed_snapshot_present {
                    TabResourceLifecycle::Ready
                } else {
                    TabResourceLifecycle::Dormant
                },
                self.committed_snapshot_present,
            ),
            TabResourceTransition::Evict => Self::new(TabResourceLifecycle::Evicted, false),
            TabResourceTransition::ReclaimFullRollback(previous) => previous,
            TabResourceTransition::SnapshotRemoved => Self::new(self.lifecycle, false),
            TabResourceTransition::SnapshotRestored => Self::new(self.lifecycle, true),
            TabResourceTransition::Dormant => Self::new(
                TabResourceLifecycle::Dormant,
                self.committed_snapshot_present,
            ),
            TabResourceTransition::Reset => Self::new(TabResourceLifecycle::Dormant, false),
        }
    }

    pub(super) fn apply(&mut self, transition: TabResourceTransition) {
        *self = self.reduced(transition);
    }

    pub(super) const fn lifecycle(self) -> TabResourceLifecycle {
        self.lifecycle
    }

    pub(super) const fn committed_snapshot_present(self) -> bool {
        self.committed_snapshot_present
    }
}

// A declined transfer can race a reader that still owns the raw prefix.
// Forward the requested rows lazily without a second full allocation.
pub(super) struct ReplayRows {
    prefix: Option<Arc<Vec<Entry>>>,
    tail: Vec<Entry>,
}

impl ReplayRows {
    pub(super) fn into_rows(self) -> impl Iterator<Item = Entry> {
        self.prefix
            .into_iter()
            .flat_map(|rows| (0..rows.len()).map(move |i| rows[i].clone()))
            .chain(self.tail)
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct TabBuildPayload {
    pub(super) active_filter: Option<super::active_filter::ActiveFilterContinuation>,
    // A live search lends the immutable prefix to the existing search worker.
    // While borrowed, index.entries contains only newly ingested rows.
    pub(super) search_prefix: Option<Arc<Vec<Entry>>>,
    pub(super) filtered_prefix: Option<Arc<Vec<Entry>>>,
    pub(super) index: LiveIndex,
    pub(super) pending_entries: VecDeque<IndexEntry>,
    // A declined handoff replays the same ordered rows. Retain only the
    // count already shown for this request until ordinary ingestion catches up.
    pub(super) assembled_count: Option<(u64, usize)>,
    // Visible rows after the mirrored raw prefix. Never count them as
    // indexed rows, filtered membership, or part of a search snapshot.
    pub(super) assembly_page: Option<Box<super::active_filter::FileListDisplayPage>>,
    // Unlike progress, this proves the arrays were actually exchanged.
    pub(super) accepted_filelist: Option<(u64, usize)>,
    pub(super) pending_kind_paths: VecDeque<PathBuf>,
    pub(super) pending_kind_paths_set: HashSet<PathBuf>,
    pub(super) in_flight_kind_paths: HashSet<PathBuf>,
    pub(super) resolved_kind_updates: Vec<(PathBuf, EntryKind)>,
    pub(super) incremental_filtered_entries: Vec<Entry>,
    pub(super) incremental_filter_identity: Option<super::active_filter::IncrementalFilterIdentity>,
    pub(super) live_results_only: bool,
    // ReplaceAll retires this proof even if the replacement has the same length.
    pub(super) provisional: Option<std::sync::Weak<Vec<Entry>>>,
    pub(super) live_score: Option<Box<super::result_reducer::LiveScorePage>>,
    pub(super) creation_only: bool,
    // While streaming a replacement the build's kind cache still belongs
    // to the searchable, committed FileList.
    pub(super) filelist_reload: bool,
    pub(super) enabling_filelist: bool,
    pub(super) entry_kind_cache: EntryKindCacheState,
}

impl Default for TabBuildPayload {
    fn default() -> Self {
        Self {
            active_filter: None,
            search_prefix: None,
            filtered_prefix: None,
            index: LiveIndex {
                entries: Vec::new(),
                source: IndexSource::None,
            },
            pending_entries: VecDeque::new(),
            assembled_count: None,
            assembly_page: None,
            accepted_filelist: None,
            pending_kind_paths: VecDeque::new(),
            pending_kind_paths_set: HashSet::new(),
            in_flight_kind_paths: HashSet::new(),
            resolved_kind_updates: Vec::new(),
            incremental_filtered_entries: Vec::new(),
            incremental_filter_identity: None,
            live_results_only: false,
            provisional: None,
            live_score: None,
            creation_only: false,
            filelist_reload: false,
            enabling_filelist: false,
            entry_kind_cache: EntryKindCacheState::default(),
        }
    }
}

impl TabBuildPayload {
    pub(super) fn prefix(&self) -> &[Entry] {
        self.search_prefix.as_deref().map_or(&[], Vec::as_slice)
    }

    pub(super) fn search_prefix_in_use(&self) -> bool {
        [&self.search_prefix, &self.filtered_prefix]
            .into_iter()
            .any(|p| p.as_ref().is_some_and(|rows| Arc::strong_count(rows) > 1))
    }

    pub(super) fn assembled_rows(&self, request: Option<u64>) -> Option<usize> {
        self.assembled_count
            .filter(|(id, _)| Some(*id) == request)
            .map(|(_, n)| n)
    }

    pub(super) fn live_len(&self) -> usize {
        self.prefix().len() + self.index.entries.len()
    }

    pub(super) fn live_capacity(&self) -> usize {
        self.search_prefix
            .as_deref()
            .unwrap_or(&self.index.entries)
            .capacity()
    }

    pub(super) fn take_live_rows(&mut self) -> ReplayRows {
        ReplayRows {
            prefix: self.search_prefix.take(),
            tail: mem::take(&mut self.index.entries),
        }
    }

    pub(super) fn live_entry(&self, row: usize) -> &Entry {
        let prefix = self.prefix();
        if row < prefix.len() {
            &prefix[row]
        } else {
            &self.index.entries[row - prefix.len()]
        }
    }

    pub(super) fn filtered_parts(&self) -> (&[Entry], &[Entry]) {
        (
            self.filtered_prefix.as_deref().map_or(&[], Vec::as_slice),
            &self.incremental_filtered_entries,
        )
    }

    pub(super) fn filtered_len(&self) -> usize {
        let (prefix, tail) = self.filtered_parts();
        prefix.len() + tail.len()
    }

    pub(super) fn filtered_entry(&self, row: usize) -> &Entry {
        let (prefix, tail) = self.filtered_parts();
        prefix.get(row).unwrap_or_else(|| &tail[row - prefix.len()])
    }

    // Try both owners independently so that a busy reader cannot prevent
    // the other allocation from returning to the build.
    pub(super) fn try_join_search_prefix(&mut self) -> bool {
        let raw = Self::join(&mut self.search_prefix, &mut self.index.entries);
        let filtered = Self::join(
            &mut self.filtered_prefix,
            &mut self.incremental_filtered_entries,
        );
        raw && filtered
    }

    pub(super) fn borrowed_tail_len(&self) -> usize {
        let raw = if self.search_prefix.is_some() {
            self.index.entries.len()
        } else {
            0
        };
        let filtered = if self.filtered_prefix.is_some() {
            self.incremental_filtered_entries.len()
        } else {
            0
        };
        raw.max(filtered)
    }

    // Recover the allocation without cloning paths. The weak reference held
    // by the search cache belongs to the old (shorter) snapshot.
    fn join(prefix: &mut Option<Arc<Vec<Entry>>>, tail: &mut Vec<Entry>) -> bool {
        let Some(rows) = prefix.take() else {
            return true;
        };
        match Arc::try_unwrap(rows) {
            Ok(mut rows) => {
                rows.append(tail);
                *tail = rows;
                true
            }
            Err(rows) => {
                *prefix = Some(rows);
                false
            }
        }
    }

    fn lend(
        prefix: &mut Option<Arc<Vec<Entry>>>,
        tail: &mut Vec<Entry>,
    ) -> Option<Arc<Vec<Entry>>> {
        if !tail.is_empty() && !Self::join(prefix, tail) {
            return None;
        }
        Some(Arc::clone(
            prefix.get_or_insert_with(|| Arc::new(mem::take(tail))),
        ))
    }

    pub(super) fn lend_search_entries(&mut self) -> Option<Arc<Vec<Entry>>> {
        Self::lend(&mut self.search_prefix, &mut self.index.entries)
    }

    pub(super) fn lend_filtered_entries(&mut self) -> Option<Arc<Vec<Entry>>> {
        Self::lend(
            &mut self.filtered_prefix,
            &mut self.incremental_filtered_entries,
        )
    }

    pub(super) fn take_reclaimable(&mut self) -> Self {
        let mut payload = mem::take(self);
        mem::swap(&mut self.index.source, &mut payload.index.source);
        payload
    }

    pub(super) fn restore_reclaimable(&mut self, mut payload: Self) {
        mem::swap(&mut self.index.source, &mut payload.index.source);
        *self = payload;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.search_prefix.is_none()
            && self.filtered_prefix.is_none()
            && self.active_filter.is_none()
            && self.incremental_filter_identity.is_none()
            && self.provisional.is_none()
            && self.live_score.is_none()
            && self.assembly_page.is_none()
            && self.index.entries.capacity() == 0
            && self.pending_entries.capacity() == 0
            && self.pending_kind_paths.capacity() == 0
            && self.pending_kind_paths_set.capacity() == 0
            && self.in_flight_kind_paths.capacity() == 0
            && self.resolved_kind_updates.capacity() == 0
            && self.incremental_filtered_entries.capacity() == 0
            && self.entry_kind_cache.entries.capacity() == 0
            && self.entry_kind_cache.hints.len() == 0
    }

    pub(super) fn heavy_resource_weight(&self) -> usize {
        self.index
            .entries
            .capacity()
            .saturating_add(
                self.search_prefix
                    .as_ref()
                    .map_or(0, |rows| rows.capacity()),
            )
            .saturating_add(
                self.active_filter
                    .as_ref()
                    .map_or(0, |state| state.weight()),
            )
            .saturating_add(self.pending_entries.capacity())
            .saturating_add(self.pending_kind_paths.capacity())
            .saturating_add(self.pending_kind_paths_set.capacity())
            .saturating_add(self.in_flight_kind_paths.capacity())
            .saturating_add(self.resolved_kind_updates.capacity())
            .saturating_add(self.incremental_filtered_entries.capacity())
            .saturating_add(self.assembly_page.as_ref().map_or(0, |p| p.capacity()))
            .saturating_add(self.filtered_prefix.as_ref().map_or(0, |v| v.capacity()))
            .saturating_add(self.entry_kind_cache.entries.capacity())
            .saturating_add(self.entry_kind_cache.hints.len())
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct TabCommittedPayload {
    pub(super) freshness: Option<super::freshness::SnapshotFreshness>,
    // Owned by the same generation as all_entries, independent of build
    // scratch and the optional path-to-row map used for rendering.
    pub(super) cached_filelist_filters: bool,
    pub(super) ignore_probes: Option<Arc<crate::ignore_list::DirectoryProbes>>,
    pub(super) snapshot_rules: Option<Arc<crate::ignore_list::IgnoreRules>>,
    pub(super) all_entries: Arc<Vec<Entry>>,
    // Share the immutable row index only with tabs inheriting these exact rows.
    pub(super) walker_kinds: Option<Arc<super::cache::KindHints>>,
    pub(super) entries: Arc<Vec<Entry>>,
    // A search during ingestion can replace entries without replacing all_entries.
    // Only the tab owning that build can finish this candidate set.
    pub(super) provisional_entries: bool,
    pub(super) base_results: Vec<(PathBuf, f64)>,
    // Travels with the snapshot: AllMatches can replace both ranking and membership.
    pub(super) base_results_are_score_ranked: bool,
    pub(super) results: Vec<(PathBuf, f64)>,
    pub(super) preview: String,
    pub(super) preview_document: Option<Arc<crate::ui_model::PagedTextPreview>>,
    // Request that installed this document, preserved across appended pages.
    pub(super) preview_display_id: u64,
    pub(super) preview_page_error: Option<crate::ui_model::PreviewPageError>,
    pub(super) preview_stale: bool,
    pub(super) total_match_count: usize,
    pub(super) current_row: Option<usize>,
}

impl Default for TabCommittedPayload {
    fn default() -> Self {
        Self {
            freshness: None,
            cached_filelist_filters: false,
            ignore_probes: None,
            snapshot_rules: None,
            all_entries: Arc::new(Vec::new()),
            walker_kinds: None,
            entries: Arc::new(Vec::new()),
            provisional_entries: false,
            base_results: Vec::new(),
            base_results_are_score_ranked: true,
            results: Vec::new(),
            preview: String::new(),
            preview_document: None,
            preview_display_id: 0,
            preview_page_error: None,
            preview_stale: false,
            total_match_count: 0,
            current_row: None,
        }
    }
}

impl TabCommittedPayload {
    pub(super) fn take_index_kinds(&mut self, build: &mut TabBuildPayload) {
        // The previous committed payload has already been admitted for reclamation.
        debug_assert!(self.walker_kinds.is_none());
        let hints = &mut build.entry_kind_cache.hints;
        self.cached_filelist_filters =
            matches!(build.index.source, IndexSource::FileList(_)) && hints.can_filter();
        if matches!(build.index.source, IndexSource::Walker) {
            self.walker_kinds = hints.take_walker_rows();
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ignore_probes.is_none()
            && self.walker_kinds.is_none()
            && self.all_entries.capacity() == 0
            && self.entries.capacity() == 0
            && self.base_results.capacity() == 0
            && self.results.capacity() == 0
            && self.preview.capacity() == 0
            && self.preview_document.is_none()
    }

    pub(super) fn heavy_resource_weight(&self) -> usize {
        let committed_entries = if Arc::ptr_eq(&self.all_entries, &self.entries) {
            self.all_entries.capacity()
        } else {
            self.all_entries
                .capacity()
                .saturating_add(self.entries.capacity())
        };
        committed_entries
            .saturating_add(self.walker_kinds.as_ref().map_or(0, |kinds| kinds.len()))
            .saturating_add(self.ignore_probes.as_ref().map_or(0, |dirs| {
                dirs.try_lock().map_or(self.all_entries.len(), |d| d.len())
            }))
            .saturating_add(self.base_results.capacity())
            .saturating_add(self.results.capacity())
            .saturating_add(self.preview.capacity())
            .saturating_add(
                self.preview_document
                    .as_ref()
                    .map_or(0, |document| document.capacity_bytes()),
            )
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct TabIndexState {
    resource_state: TabResourceState,
    pub(super) build: TabBuildPayload,
    pub(super) pending_index_request_id: Option<u64>,
    pub(super) index_in_progress: bool,
    pub(super) pending_index_entries_request_id: Option<u64>,
    pub(super) pending_index_finish: Option<PendingActiveIndexFinish>,
    pub(super) build_reclaim_pending: bool,
    pub(super) build_reclaim_request_id: Option<u64>,
    pub(super) refresh_after_pending_finish: Option<PendingIndexRefreshMode>,
    pub(super) root_after_pending_finish: Option<PathBuf>,
    pub(super) kind_resolution_epoch: u64,
    pub(super) kind_resolution_in_progress: bool,
    pub(super) last_incremental_results_refresh: Instant,
    pub(super) last_search_snapshot_len: usize,
    pub(super) search_resume_pending: bool,
    pub(super) search_rerun_pending: bool,
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct TabResultState {
    pub(super) committed: TabCommittedPayload,
    pub(super) result_sort_mode: ResultSortMode,
    pub(super) result_sort_scope: ResultSortScope,
    pub(super) pending_sort_request_id: Option<u64>,
    pub(super) sort_in_progress: bool,
    pub(super) pending_sorted_total_match_count: Option<usize>,
    pub(super) pinned_paths: BTreeSet<PathBuf>,
    pub(super) evicted_selected_path: Option<PathBuf>,
    pub(super) results_compacted: bool,
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(crate) struct AppTabState {
    pub(super) id: u64,
    pub(super) root: PathBuf,
    pub(super) tab_accent: Option<TabAccentColor>,
    pub(super) protected: bool,
    pub(super) custom_title: Option<String>,
    pub(super) use_filelist: bool,
    // Preset-only policy stays with this tab, outside the saved session schema.
    pub(super) require_filelist: bool,
    pub(super) preset_filelist_kind: bool,
    pub(super) preset_ignore: Option<bool>,
    pub(super) ignore_rules: Arc<crate::ignore_list::IgnoreRules>,
    pub(super) reload_ignore: bool,
    pub(super) use_regex: bool,
    pub(super) ignore_case: bool,
    pub(super) include_files: bool,
    pub(super) include_dirs: bool,
    pub(super) max_depth: crate::indexer::MaxDepth,
    pub(super) follow_links: bool,
    pub(super) index_state: TabIndexState,
    pub(super) query_state: TabQueryState,
    pub(super) result_state: TabResultState,
    pub(super) notice: String,
    // Owned by this tab even while its visible payload lives in the shell.
    pub(super) filelist_notice_search_id: Option<u64>,
    pub(super) last_filelist_scan: Option<super::filelist::shared::ScanStamp>,
    pub(super) filelist_pause: Option<(PathBuf, String)>,
    pub(super) protection_notice_owner: Option<u64>,
    pub(super) pending_request_id: Option<u64>,
    pub(super) pending_preview_request_id: Option<u64>,
    pub(super) pending_action_request_id: Option<u64>,
    pub(super) search_in_progress: bool,
    pub(super) preview_in_progress: bool,
    pub(super) preview_reload_pending: bool,
    pub(super) action_in_progress: bool,
}

impl TabIndexState {
    pub(super) fn deferred_index_search(&self) -> bool {
        self.search_resume_pending
            && (self.pending_index_finish.is_some()
                || self
                    .build
                    .assembled_rows(self.pending_index_request_id)
                    .is_some())
    }

    pub(super) const fn lifecycle(&self) -> TabResourceLifecycle {
        self.resource_state.lifecycle()
    }

    pub(super) const fn committed_snapshot_present(&self) -> bool {
        self.resource_state.committed_snapshot_present()
    }

    pub(super) const fn resource_state(&self) -> TabResourceState {
        self.resource_state
    }

    pub(super) fn apply_resource_transition(&mut self, transition: TabResourceTransition) {
        self.resource_state.apply(transition);
    }

    #[cfg(test)]
    pub(super) fn set_resource_state_for_test(&mut self, state: TabResourceState) {
        self.resource_state = state;
    }

    #[cfg(test)]
    pub(super) fn set_lifecycle_for_test(&mut self, lifecycle: TabResourceLifecycle) {
        self.resource_state.lifecycle = lifecycle;
    }

    #[cfg(test)]
    pub(super) fn set_committed_snapshot_present_for_test(&mut self, present: bool) {
        self.resource_state.committed_snapshot_present = present;
    }

    pub(super) fn begin_index_request(&mut self, request_id: u64) {
        self.build.accepted_filelist = None;
        self.apply_resource_transition(TabResourceTransition::Begin);
        self.pending_index_request_id = Some(request_id);
        self.index_in_progress = true;
    }

    pub(super) fn clear_index_request_state(&mut self) {
        self.build.accepted_filelist = None;
        self.build.filelist_reload = false;
        self.pending_index_request_id = None;
        self.index_in_progress = false;
        self.pending_index_entries_request_id = None;
        self.pending_index_finish = None;
        self.search_resume_pending = false;
        self.search_rerun_pending = false;
    }

    pub(super) fn clear_kind_resolution_state(&mut self) {
        self.build.pending_kind_paths.clear();
        self.build.pending_kind_paths_set.clear();
        self.build.in_flight_kind_paths.clear();
        self.build.resolved_kind_updates.clear();
        self.kind_resolution_in_progress = false;
    }

    pub(super) fn refresh_kind_resolution_progress(&mut self) {
        self.kind_resolution_in_progress = !self.build.pending_kind_paths.is_empty()
            || !self.build.in_flight_kind_paths.is_empty();
    }

    #[cfg(test)]
    pub(super) fn from_shell(shell: &FlistWalkerApp) -> Self {
        Self {
            resource_state: shell.shell.indexing.resource_state(),
            build: shell.shell.indexing.build.clone(),
            pending_index_request_id: shell.shell.indexing.pending_request_id,
            index_in_progress: shell.shell.indexing.in_progress,
            pending_index_entries_request_id: shell.shell.indexing.pending_entries_request_id,
            pending_index_finish: shell.shell.indexing.pending_finish.clone(),
            build_reclaim_pending: shell.shell.indexing.build_reclaim_pending,
            build_reclaim_request_id: shell.shell.indexing.build_reclaim_request_id,
            refresh_after_pending_finish: shell.shell.indexing.refresh_after_pending_finish,
            root_after_pending_finish: shell.shell.indexing.root_after_pending_finish.clone(),
            kind_resolution_epoch: shell.shell.indexing.kind_resolution_epoch,
            kind_resolution_in_progress: shell.shell.indexing.kind_resolution_in_progress,
            last_incremental_results_refresh: shell.shell.indexing.last_incremental_results_refresh,
            last_search_snapshot_len: shell.shell.indexing.last_search_snapshot_len,
            search_resume_pending: shell.shell.indexing.search_resume_pending,
            search_rerun_pending: shell.shell.indexing.search_rerun_pending,
        }
    }

    #[cfg(test)]
    pub(super) fn apply_shell(&self, shell: &mut FlistWalkerApp) {
        shell.shell.indexing.build = self.build.clone();
        shell
            .shell
            .indexing
            .set_resource_state_for_test(self.resource_state);
        shell.shell.indexing.pending_request_id = self.pending_index_request_id;
        shell.shell.indexing.in_progress = self.index_in_progress;
        shell.shell.indexing.pending_entries_request_id = self.pending_index_entries_request_id;
        shell.shell.indexing.pending_finish = self.pending_index_finish.clone();
        shell.shell.indexing.build_reclaim_pending = self.build_reclaim_pending;
        shell.shell.indexing.build_reclaim_request_id = self.build_reclaim_request_id;
        shell.shell.indexing.refresh_after_pending_finish = self.refresh_after_pending_finish;
        shell.shell.indexing.root_after_pending_finish = self.root_after_pending_finish.clone();
        shell.shell.indexing.kind_resolution_epoch = self.kind_resolution_epoch;
        shell.shell.indexing.kind_resolution_in_progress = self.kind_resolution_in_progress;
        shell.shell.indexing.last_incremental_results_refresh =
            self.last_incremental_results_refresh;
        shell.shell.indexing.last_search_snapshot_len = self.last_search_snapshot_len;
        shell.shell.indexing.search_resume_pending = self.search_resume_pending;
        shell.shell.indexing.search_rerun_pending = self.search_rerun_pending;
    }

    pub(super) fn swap_shell(&mut self, shell: &mut FlistWalkerApp) {
        shell
            .shell
            .indexing
            .swap_resource_state(&mut self.resource_state);
        mem::swap(
            &mut self.pending_index_request_id,
            &mut shell.shell.indexing.pending_request_id,
        );
        mem::swap(
            &mut self.index_in_progress,
            &mut shell.shell.indexing.in_progress,
        );
        mem::swap(
            &mut self.pending_index_entries_request_id,
            &mut shell.shell.indexing.pending_entries_request_id,
        );
        mem::swap(
            &mut self.pending_index_finish,
            &mut shell.shell.indexing.pending_finish,
        );
        mem::swap(
            &mut self.build_reclaim_pending,
            &mut shell.shell.indexing.build_reclaim_pending,
        );
        mem::swap(
            &mut self.build_reclaim_request_id,
            &mut shell.shell.indexing.build_reclaim_request_id,
        );
        mem::swap(
            &mut self.refresh_after_pending_finish,
            &mut shell.shell.indexing.refresh_after_pending_finish,
        );
        mem::swap(
            &mut self.root_after_pending_finish,
            &mut shell.shell.indexing.root_after_pending_finish,
        );
        mem::swap(
            &mut self.kind_resolution_epoch,
            &mut shell.shell.indexing.kind_resolution_epoch,
        );
        mem::swap(
            &mut self.kind_resolution_in_progress,
            &mut shell.shell.indexing.kind_resolution_in_progress,
        );
        mem::swap(
            &mut self.last_incremental_results_refresh,
            &mut shell.shell.indexing.last_incremental_results_refresh,
        );
        mem::swap(
            &mut self.last_search_snapshot_len,
            &mut shell.shell.indexing.last_search_snapshot_len,
        );
        mem::swap(
            &mut self.search_resume_pending,
            &mut shell.shell.indexing.search_resume_pending,
        );
        mem::swap(
            &mut self.search_rerun_pending,
            &mut shell.shell.indexing.search_rerun_pending,
        );
    }
}

impl TabQueryState {
    #[cfg(test)]
    pub(super) fn from_shell(shell: &FlistWalkerApp) -> Self {
        shell.shell.runtime.query_state.tab.clone()
    }

    #[cfg(test)]
    pub(super) fn apply_shell(&self, shell: &mut FlistWalkerApp) {
        shell.shell.runtime.query_state.tab = self.clone();
    }

    pub(super) fn swap_shell(&mut self, shell: &mut FlistWalkerApp) {
        mem::swap(self, &mut shell.shell.runtime.query_state.tab);
    }
}

impl TabResultState {
    pub(super) fn clear_sort_request_state(&mut self) {
        self.pending_sort_request_id = None;
        self.sort_in_progress = false;
        self.pending_sorted_total_match_count = None;
    }

    #[cfg(test)]
    pub(super) fn from_shell(shell: &FlistWalkerApp) -> Self {
        Self {
            committed: (*shell.shell.runtime).clone(),
            result_sort_mode: shell.shell.runtime.result_sort_mode,
            result_sort_scope: shell.shell.runtime.result_sort_scope,
            pending_sort_request_id: shell.shell.worker_bus.sort.pending_request_id,
            sort_in_progress: shell.shell.worker_bus.sort.in_progress,
            pending_sorted_total_match_count: shell.shell.worker_bus.sort.pending_total_match_count,
            pinned_paths: shell.shell.runtime.pinned_paths.clone(),
            evicted_selected_path: shell.shell.runtime.evicted_selected_path.clone(),
            results_compacted: false,
        }
    }

    #[cfg(test)]
    pub(super) fn apply_shell(&self, shell: &mut FlistWalkerApp) {
        shell
            .shell
            .runtime
            .restore_committed_payload(self.committed.clone());
        shell.shell.runtime.result_sort_mode = self.result_sort_mode;
        shell.shell.runtime.result_sort_scope = self.result_sort_scope;
        shell.shell.worker_bus.sort.pending_request_id = self.pending_sort_request_id;
        shell.shell.worker_bus.sort.in_progress = self.sort_in_progress;
        shell.shell.worker_bus.sort.pending_total_match_count =
            self.pending_sorted_total_match_count;
        shell.shell.runtime.pinned_paths = self.pinned_paths.clone();
        shell.shell.runtime.evicted_selected_path = self.evicted_selected_path.clone();
    }

    pub(super) fn swap_shell(&mut self, shell: &mut FlistWalkerApp) {
        mem::swap(
            &mut self.result_sort_mode,
            &mut shell.shell.runtime.result_sort_mode,
        );
        mem::swap(
            &mut self.result_sort_scope,
            &mut shell.shell.runtime.result_sort_scope,
        );
        mem::swap(
            &mut self.pending_sort_request_id,
            &mut shell.shell.worker_bus.sort.pending_request_id,
        );
        mem::swap(
            &mut self.sort_in_progress,
            &mut shell.shell.worker_bus.sort.in_progress,
        );
        mem::swap(
            &mut self.pending_sorted_total_match_count,
            &mut shell.shell.worker_bus.sort.pending_total_match_count,
        );
        mem::swap(
            &mut self.pinned_paths,
            &mut shell.shell.runtime.pinned_paths,
        );
        mem::swap(
            &mut self.evicted_selected_path,
            &mut shell.shell.runtime.evicted_selected_path,
        );
    }
}

impl AppTabState {
    // A displaced Warm request can lose the worker-built prefix while its
    // earlier page still belongs to a different query. Restore from the
    // committed catalog on activation, or guard that page until rediscovery.
    pub(super) fn preserve_displaced_search(&mut self, next_request_id: u64) {
        if !self.index_state.deferred_index_search() {
            return;
        }
        if self.index_state.committed_snapshot_present() {
            self.result_state.committed.provisional_entries = true;
        } else {
            self.query_state.activation_index_floor = next_request_id;
        }
    }

    pub(super) fn begin_search_request(&mut self, request_id: u64) {
        self.pending_request_id = Some(request_id);
        self.search_in_progress = true;
    }

    pub(super) fn clear_search_request_state(&mut self) {
        self.pending_request_id = None;
        self.search_in_progress = false;
    }

    pub(super) fn clear_preview_request_state(&mut self) {
        self.pending_preview_request_id = None;
        self.preview_in_progress = false;
    }

    pub(super) fn mark_preview_reload_pending(&mut self) {
        self.preview_reload_pending = true;
    }

    pub(super) fn take_preview_reload_pending(&mut self) -> bool {
        mem::take(&mut self.preview_reload_pending)
    }

    pub(super) fn clear_preview_reload_pending(&mut self) {
        self.preview_reload_pending = false;
    }

    pub(super) fn clear_action_request_state(&mut self) {
        self.pending_action_request_id = None;
        self.action_in_progress = false;
    }

    #[cfg(test)]
    pub(super) fn from_shell(shell: &FlistWalkerApp, id: u64) -> Self {
        let tab = shell.shell.tabs.get(shell.shell.tabs.active_tab_index());
        Self {
            id,
            root: shell.shell.runtime.root.clone(),
            custom_title: tab.and_then(|tab| tab.custom_title.clone()),
            protected: tab.is_some_and(|tab| tab.protected),
            tab_accent: tab.and_then(|tab| tab.tab_accent),
            use_filelist: shell.shell.runtime.use_filelist,
            use_regex: shell.shell.runtime.use_regex,
            ignore_case: shell.shell.runtime.ignore_case,
            include_files: shell.shell.runtime.include_files,
            include_dirs: shell.shell.runtime.include_dirs,
            max_depth: shell.shell.runtime.max_depth,
            follow_links: shell.shell.runtime.follow_links,
            index_state: TabIndexState::from_shell(shell),
            query_state: TabQueryState::from_shell(shell),
            result_state: TabResultState::from_shell(shell),
            notice: shell.shell.runtime.notice.clone(),
            require_filelist: false,
            preset_filelist_kind: false,
            preset_ignore: None,
            ignore_rules: Arc::clone(&shell.shell.runtime.ignore_list_terms),
            reload_ignore: false,
            filelist_notice_search_id: None,
            last_filelist_scan: None,
            filelist_pause: None,
            protection_notice_owner: None,
            pending_request_id: shell.shell.search.pending_request_id(),
            pending_preview_request_id: shell.shell.worker_bus.preview.pending_request_id,
            pending_action_request_id: shell.shell.worker_bus.action.pending_request_id,
            search_in_progress: shell.shell.search.in_progress(),
            preview_in_progress: shell.shell.worker_bus.preview.in_progress,
            preview_reload_pending: false,
            action_in_progress: shell.shell.worker_bus.action.in_progress,
        }
    }

    pub(super) fn from_saved(shell: &FlistWalkerApp, id: u64, saved: &SavedTabState) -> Self {
        Self {
            id,
            root: normalize_windows_path_buf(PathBuf::from(&saved.root)),
            tab_accent: saved.tab_accent,
            protected: saved.protected,
            custom_title: saved.custom_title.clone(),
            use_filelist: saved.use_filelist,
            use_regex: saved.use_regex,
            ignore_case: saved.ignore_case,
            include_files: saved.include_files,
            include_dirs: saved.include_dirs,
            max_depth: saved.max_depth,
            follow_links: saved.follow_links,
            index_state: TabIndexState {
                resource_state: TabResourceState::default(),
                build: TabBuildPayload::default(),
                pending_index_request_id: None,
                index_in_progress: false,
                pending_index_entries_request_id: None,
                pending_index_finish: None,
                build_reclaim_pending: false,
                build_reclaim_request_id: None,
                refresh_after_pending_finish: None,
                root_after_pending_finish: None,
                kind_resolution_epoch: 1,
                kind_resolution_in_progress: false,
                last_incremental_results_refresh: Instant::now(),
                last_search_snapshot_len: 0,
                search_resume_pending: false,
                search_rerun_pending: false,
            },
            query_state: TabQueryState::new(
                saved.query.clone(),
                shell.shell.runtime.query_state.query_history.clone(),
            ),
            result_state: TabResultState {
                committed: TabCommittedPayload::default(),
                result_sort_mode: ResultSortMode::Score,
                result_sort_scope: ResultSortScope::ShownResults,
                pending_sort_request_id: None,
                sort_in_progress: false,
                pending_sorted_total_match_count: None,
                pinned_paths: BTreeSet::new(),
                evicted_selected_path: None,
                results_compacted: false,
            },
            notice: "Restored tab".to_string(),
            require_filelist: false,
            preset_filelist_kind: false,
            preset_ignore: None,
            ignore_rules: Arc::default(),
            reload_ignore: false,
            filelist_notice_search_id: None,
            last_filelist_scan: None,
            filelist_pause: None,
            protection_notice_owner: None,
            pending_request_id: None,
            pending_preview_request_id: None,
            pending_action_request_id: None,
            search_in_progress: false,
            preview_in_progress: false,
            preview_reload_pending: false,
            action_in_progress: false,
        }
    }

    pub(super) fn scratch_from_shell(shell: &FlistWalkerApp, id: u64) -> Self {
        let saved = Self::saved_from_shell(shell, false);
        Self::from_saved(shell, id, &saved)
    }

    pub(super) fn new_tab_from_shell(shell: &FlistWalkerApp, id: u64) -> Self {
        let runtime = &shell.shell.runtime;
        // Pending membership changes (for example Files only) also make
        // the previous visible set unsuitable for the inherited controls.
        let provisional_entries =
            runtime.provisional_entries || shell.active_entry_filter_pending();
        let entries = if provisional_entries {
            Arc::default()
        } else {
            Arc::clone(&runtime.entries)
        };
        let base_results = entries
            .iter()
            .take(shell.shell.runtime.limit)
            .map(|entry| (entry.path.to_path_buf(), 0.0))
            .collect::<Vec<_>>();
        let current_row = (!base_results.is_empty()).then_some(0);
        Self {
            id,
            root: shell.shell.runtime.root.clone(),
            tab_accent: None,
            protected: false,
            custom_title: None,
            use_filelist: true,
            use_regex: shell.shell.runtime.use_regex,
            ignore_case: shell.shell.runtime.ignore_case,
            include_files: shell.shell.runtime.include_files,
            include_dirs: shell.shell.runtime.include_dirs,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            index_state: TabIndexState {
                resource_state: TabResourceState::new(
                    if shell.shell.indexing.committed_snapshot_present() {
                        TabResourceLifecycle::Ready
                    } else {
                        TabResourceLifecycle::Dormant
                    },
                    shell.shell.indexing.committed_snapshot_present(),
                ),
                build: TabBuildPayload {
                    index: LiveIndex {
                        entries: Vec::new(),
                        source: shell.shell.indexing.build.index.source.clone(),
                    },
                    ..TabBuildPayload::default()
                },
                pending_index_request_id: None,
                index_in_progress: false,
                pending_index_entries_request_id: None,
                pending_index_finish: None,
                build_reclaim_pending: false,
                build_reclaim_request_id: None,
                refresh_after_pending_finish: None,
                root_after_pending_finish: None,
                kind_resolution_epoch: 1,
                kind_resolution_in_progress: false,
                last_incremental_results_refresh: Instant::now(),
                last_search_snapshot_len: entries.len(),
                search_resume_pending: false,
                search_rerun_pending: false,
            },
            query_state: TabQueryState::new(
                String::new(),
                shell.shell.runtime.query_state.query_history.clone(),
            ),
            result_state: TabResultState {
                committed: TabCommittedPayload {
                    freshness: shell.shell.runtime.freshness.clone(),
                    cached_filelist_filters: shell.shell.runtime.cached_filelist_filters,
                    ignore_probes: shell.shell.runtime.ignore_probes.clone(),
                    snapshot_rules: shell.shell.runtime.snapshot_rules.clone(),
                    all_entries: Arc::clone(&shell.shell.runtime.all_entries),
                    walker_kinds: runtime.walker_kinds.clone(),
                    provisional_entries,
                    results: base_results.clone(),
                    base_results,
                    total_match_count: entries.len(),
                    entries,
                    current_row,
                    ..TabCommittedPayload::default()
                },
                result_sort_mode: ResultSortMode::Score,
                result_sort_scope: shell.shell.runtime.result_sort_scope,
                pending_sort_request_id: None,
                sort_in_progress: false,
                pending_sorted_total_match_count: None,
                pinned_paths: BTreeSet::new(),
                evicted_selected_path: None,
                results_compacted: false,
            },
            notice: "Opened new tab".to_string(),
            require_filelist: false,
            preset_filelist_kind: false,
            preset_ignore: None,
            ignore_rules: Arc::clone(&shell.shell.runtime.ignore_list_terms),
            reload_ignore: false,
            filelist_notice_search_id: None,
            last_filelist_scan: None,
            filelist_pause: None,
            protection_notice_owner: None,
            pending_request_id: None,
            pending_preview_request_id: None,
            pending_action_request_id: None,
            search_in_progress: false,
            preview_in_progress: false,
            preview_reload_pending: false,
            action_in_progress: false,
        }
    }

    pub(super) fn sync_small_fields_from_shell(&mut self, shell: &FlistWalkerApp) {
        self.root.clone_from(&shell.shell.runtime.root);
        self.use_filelist = shell.shell.runtime.use_filelist;
        self.use_regex = shell.shell.runtime.use_regex;
        self.ignore_case = shell.shell.runtime.ignore_case;
        self.ignore_rules = Arc::clone(&shell.shell.runtime.ignore_list_terms);
        self.include_files = shell.shell.runtime.include_files;
        self.include_dirs = shell.shell.runtime.include_dirs;
        self.max_depth = shell.shell.runtime.max_depth;
        self.follow_links = shell.shell.runtime.follow_links;
    }

    pub(super) fn apply_small_fields_to_shell(&self, shell: &mut FlistWalkerApp) {
        shell.shell.runtime.root.clone_from(&self.root);
        shell.shell.runtime.use_filelist = self.use_filelist;
        shell.shell.ui.activate_preset_ignore(self.preset_ignore);
        shell.shell.runtime.use_regex = self.use_regex;
        shell.shell.runtime.ignore_case = self.ignore_case;
        shell.shell.runtime.ignore_list_terms = Arc::clone(&self.ignore_rules);
        shell.shell.runtime.include_files = self.include_files;
        shell.shell.runtime.include_dirs = self.include_dirs;
        shell.shell.runtime.max_depth = self.max_depth;
        shell.shell.runtime.follow_links = self.follow_links;
    }

    pub(super) fn swap_payload_with_shell(&mut self, shell: &mut FlistWalkerApp) {
        mem::swap(&mut self.index_state.build, &mut shell.shell.indexing.build);
        shell
            .shell
            .runtime
            .swap_committed_payload(&mut self.result_state.committed);
        self.index_state.swap_shell(shell);
        self.query_state.swap_shell(shell);
        self.result_state.swap_shell(shell);
        mem::swap(&mut self.notice, &mut shell.shell.runtime.notice);

        let shell_search_request_id = shell.shell.search.pending_request_id();
        shell
            .shell
            .search
            .set_pending_request_id(self.pending_request_id);
        self.pending_request_id = shell_search_request_id;
        mem::swap(
            &mut self.pending_preview_request_id,
            &mut shell.shell.worker_bus.preview.pending_request_id,
        );
        mem::swap(
            &mut self.pending_action_request_id,
            &mut shell.shell.worker_bus.action.pending_request_id,
        );

        let shell_search_in_progress = shell.shell.search.in_progress();
        shell.shell.search.set_in_progress(self.search_in_progress);
        self.search_in_progress = shell_search_in_progress;
        mem::swap(
            &mut self.preview_in_progress,
            &mut shell.shell.worker_bus.preview.in_progress,
        );
        mem::swap(
            &mut self.action_in_progress,
            &mut shell.shell.worker_bus.action.in_progress,
        );
    }

    #[cfg(test)]
    pub(super) fn apply_shell(&self, shell: &mut FlistWalkerApp) {
        shell.shell.runtime.root = self.root.clone();
        shell.shell.runtime.use_filelist = self.use_filelist;
        shell.shell.ui.activate_preset_ignore(self.preset_ignore);
        shell.shell.runtime.use_regex = self.use_regex;
        shell.shell.runtime.ignore_case = self.ignore_case;
        shell.shell.runtime.ignore_list_terms = Arc::clone(&self.ignore_rules);
        shell.shell.runtime.include_files = self.include_files;
        shell.shell.runtime.include_dirs = self.include_dirs;
        shell.shell.runtime.max_depth = self.max_depth;
        shell.shell.runtime.follow_links = self.follow_links;
        self.index_state.apply_shell(shell);
        self.query_state.apply_shell(shell);
        self.result_state.apply_shell(shell);
        shell.shell.runtime.notice = self.notice.clone();
        shell
            .shell
            .search
            .set_pending_request_id(self.pending_request_id);
        shell.shell.worker_bus.preview.pending_request_id = self.pending_preview_request_id;
        shell.shell.worker_bus.action.pending_request_id = self.pending_action_request_id;
        shell.shell.search.set_in_progress(self.search_in_progress);
        shell.shell.worker_bus.preview.in_progress = self.preview_in_progress;
        shell.shell.worker_bus.action.in_progress = self.action_in_progress;
    }

    pub(super) fn to_saved(&self, history_persist_disabled: bool) -> SavedTabState {
        SavedTabState {
            root: self.root.to_string_lossy().to_string(),
            use_filelist: self.use_filelist,
            use_regex: self.use_regex,
            ignore_case: self.ignore_case,
            include_files: self.include_files,
            include_dirs: self.include_dirs,
            max_depth: self.max_depth,
            follow_links: self.follow_links,
            query: self.query_state.query.clone(),
            query_history: if history_persist_disabled {
                Vec::new()
            } else {
                self.query_state.query_history.iter().cloned().collect()
            },
            tab_accent: self.tab_accent,
            protected: self.protected,
            custom_title: self.custom_title.clone(),
        }
    }

    pub(super) fn saved_from_shell(
        shell: &FlistWalkerApp,
        history_persist_disabled: bool,
    ) -> SavedTabState {
        let tab = shell.shell.tabs.get(shell.shell.tabs.active_tab_index());
        SavedTabState {
            root: shell.shell.runtime.root.to_string_lossy().to_string(),
            use_filelist: shell.shell.runtime.use_filelist,
            use_regex: shell.shell.runtime.use_regex,
            ignore_case: shell.shell.runtime.ignore_case,
            include_files: shell.shell.runtime.include_files,
            include_dirs: shell.shell.runtime.include_dirs,
            max_depth: shell.shell.runtime.max_depth,
            follow_links: shell.shell.runtime.follow_links,
            query: shell.shell.runtime.query_state.query.clone(),
            query_history: if history_persist_disabled {
                Vec::new()
            } else {
                shell
                    .shell
                    .runtime
                    .query_state
                    .query_history
                    .iter()
                    .cloned()
                    .collect()
            },
            custom_title: tab.and_then(|tab| tab.custom_title.clone()),
            protected: tab.is_some_and(|tab| tab.protected),
            tab_accent: tab.and_then(|tab| tab.tab_accent),
        }
    }
}

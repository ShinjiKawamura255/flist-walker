//! Tab-owned, budgeted candidate preparation. Publication and retirement are one
//! transaction: a full reclaimer never makes the UI destroy the previous owner.
pub(super) mod ignore;
use super::tab_resources::RetiredIndexBuildResources;
use super::{Entry, FlistWalkerApp};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

// Unknown discovery, synchronous small-input work and inline retirement keep
// their original limits; known-candidate throughput has a separate frame budget.
pub(super) const ACTIVE_FILTER_ENTRY_BUDGET: usize = 512;
const ACTIVE_FILTER_SYNC_THRESHOLD: usize = 512;
const ACTIVE_FILTER_INLINE_RETIRE_THRESHOLD: usize = 512;
const ACTIVE_FILTER_KNOWN_MAX: usize = 32_768;
const ACTIVE_FILTER_TIME_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);
const ACTIVE_FILTER_KIND_BACKLOG: usize = 4096;

/// Proves that ingestion has filtered the entire live prefix under this policy.
/// Query/sort changes do not invalidate membership; kind and filter changes do.
#[derive(Clone, Debug)]
pub(super) struct IncrementalFilterIdentity {
    tab_id: Option<u64>,
    root: PathBuf,
    request_id: Option<u64>,
    source_len: usize,
    filtered_len: usize,
    include_files: bool,
    include_dirs: bool,
    ignore_enabled: bool,
    ignore_case: bool,
    prefer_relative: bool,
    ignore_source: std::sync::Weak<crate::ignore_list::IgnoreRules>,
    kind_epoch: u64,
    kind_revision: usize,
}

impl IncrementalFilterIdentity {
    pub(super) fn capture(app: &FlistWalkerApp) -> Self {
        Self {
            tab_id: app.current_tab_id(),
            root: app.shell.runtime.root.clone(),
            request_id: app.shell.indexing.pending_request_id,
            source_len: app.shell.indexing.build.live_len(),
            filtered_len: app.shell.indexing.build.filtered_len(),
            include_files: app.shell.runtime.include_files,
            include_dirs: app.shell.runtime.include_dirs,
            ignore_enabled: app.shell.ui.ignore_list_enabled,
            ignore_case: app.shell.runtime.ignore_case,
            prefer_relative: app.prefer_relative_display(),
            ignore_source: Arc::downgrade(&app.shell.runtime.ignore_list_terms),
            kind_epoch: app.shell.indexing.kind_resolution_epoch,
            kind_revision: app.shell.indexing.build.resolved_kind_updates.len(),
        }
    }

    pub(super) fn extend_warm_filelist(&mut self, source_len: usize, filtered_len: usize) {
        self.source_len = source_len;
        self.filtered_len = filtered_len;
    }

    pub(super) fn covers_warm_filelist(&self, tab: &super::AppTabState, ignore: bool) -> bool {
        let index = &tab.index_state;
        self.tab_id == Some(tab.id)
            && self.request_id == index.pending_index_request_id
            && self.root == tab.root
            && self.source_len == index.build.live_len()
            && self.filtered_len == index.build.filtered_len()
            && self.include_files == tab.include_files
            && self.include_dirs == tab.include_dirs
            && (self.ignore_enabled && !tab.ignore_rules.is_empty()) == ignore
            && self.ignore_case == tab.ignore_case
            && self.ignore_source.as_ptr() == Arc::as_ptr(&tab.ignore_rules)
            && self.prefer_relative
            // The display resolver only updates labels for snapshot rows.
            && index.build.filelist_display_checks_only(tab.include_files, tab.include_dirs)
    }

    fn matches(&self, app: &FlistWalkerApp) -> bool {
        self.source_len == app.shell.indexing.build.live_len()
            && self.filtered_len == app.shell.indexing.build.filtered_len()
            && self.matches_policy(app)
    }

    // A live search can finish before the last append. Replacements retire
    // the entire build, including any proof attached to its displayed page.
    pub(super) fn is_prefix_of(&self, app: &FlistWalkerApp) -> bool {
        // Unfiltered completion can already have retired its temporary
        // filtered array. The raw prefix is still owned by this build.
        self.source_len <= app.shell.indexing.build.live_len() && self.matches_policy(app)
    }

    fn matches_policy(&self, app: &FlistWalkerApp) -> bool {
        self.tab_id == app.current_tab_id()
            && self.root == app.shell.runtime.root
            && self.request_id == app.shell.indexing.pending_request_id
            && self.include_files == app.shell.runtime.include_files
            && self.include_dirs == app.shell.runtime.include_dirs
            && self.ignore_enabled == app.shell.ui.ignore_list_enabled
            && self.ignore_case == app.shell.runtime.ignore_case
            && self.prefer_relative == app.prefer_relative_display()
            && self.ignore_source.as_ptr() == Arc::as_ptr(&app.shell.runtime.ignore_list_terms)
            && (!app.kind_resolution_needed_for_filters()
                || (self.kind_epoch == app.shell.indexing.kind_resolution_epoch
                    && self.kind_revision == app.shell.indexing.build.resolved_kind_updates.len()))
    }
}

// A sparse first page can contain matches from beyond the raw prefix
// mirrored to the GUI. These paths are for display only. The producer
// still owns every indexed row and every candidate in original order.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct FileListDisplayPage {
    prefix: IncrementalFilterIdentity,
    extra: Vec<Entry>,
    hints: super::cache::KindHints,
    matches: usize,
}

impl FileListDisplayPage {
    pub(super) fn capacity(&self) -> usize {
        self.extra.capacity().saturating_add(self.hints.len())
    }
}

impl FlistWalkerApp {
    fn current_assembly_page(&self) -> Option<&FileListDisplayPage> {
        let index = &self.shell.indexing;
        let page = index.build.assembly_page.as_deref()?;
        index.build.assembled_rows(index.pending_request_id)?;
        page.prefix.is_prefix_of(self).then_some(page)
    }

    pub(super) fn assembly_page_hint(
        &self,
        path: &std::path::Path,
    ) -> Option<crate::entry::EntryKind> {
        let page = self.current_assembly_page()?;
        if !self.shell.runtime.query_state.query.trim().is_empty()
            || self.shell.indexing.build.filtered_len()
                >= page.prefix.filtered_len + page.extra.len()
        {
            return None;
        }
        // Look up by path even after a shown-only sort. Use the same
        // last-wins rule for duplicates as the rest of the FileList.
        page.hints.get_split(path, &[], &page.extra)
    }

    pub(super) fn save_assembly_page(&mut self, mut extra: Vec<Entry>, count: usize) {
        let build = &mut self.shell.indexing.build;
        // A full first page needs no extra rows, but its filtered count
        // can already include work beyond the mirrored prefix. Keep that
        // count under the same request and policy as the displayed rows.
        if !extra.is_empty()
            || (build.assembly_page.is_none()
                && build
                    .incremental_filter_identity
                    .as_ref()
                    .is_some_and(|prefix| prefix.filtered_len < count))
        {
            let page = build.assembly_page.get_or_insert_with(|| {
                Box::new(FileListDisplayPage {
                    prefix: build
                        .incremental_filter_identity
                        .clone()
                        .expect("validated FileList filter"),
                    extra: Vec::new(),
                    hints: Default::default(),
                    matches: count,
                })
            });
            for (offset, entry) in extra.iter().enumerate() {
                if entry.kind.is_some_and(|kind| kind.needs_resolution()) {
                    page.hints.insert_key(
                        super::cache::KindHints::key(entry.path()),
                        page.extra.len() + offset,
                    );
                }
            }
            page.extra.append(&mut extra);
        }
        if let Some(page) = &mut build.assembly_page {
            page.matches = count;
        }
    }
}

#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct ActiveFilterContinuation {
    tab_id: Option<u64>,
    root: PathBuf,
    request_id: Option<u64>,
    source: Option<Arc<Vec<Entry>>>,
    source_len: usize,
    captured_live_prefix_len: usize,
    reuse_incremental: bool,
    include_files: bool,
    include_dirs: bool,
    ignore_enabled: bool,
    ignore_case: bool,
    ignore_source: Arc<crate::ignore_list::IgnoreRules>,
    kind_epoch: u64,
    kind_revision: usize,
    pub(super) cursor: usize,
    entries: Vec<Entry>,
    incremental: Vec<Entry>,
    ready_entries: Option<Arc<Vec<Entry>>>,
    snapshot: Option<Arc<ignore::Snapshot>>,
    job: Option<ignore::Output>,
    retired_visible: Option<Arc<Vec<Entry>>>,
    retired_incremental: Vec<Entry>,
    retired_prefix: Option<Arc<Vec<Entry>>>,
    retry_lend: bool,
    keep_scroll: bool,
    restart: bool,
    results_only: bool,
    discarded_kind_paths: VecDeque<PathBuf>,
    discarded_kind_set: HashSet<PathBuf>,
    discarded_inflight: HashSet<PathBuf>,
}

impl ActiveFilterContinuation {
    pub(super) fn reads_committed_entries(&self) -> bool {
        self.source.is_some()
    }

    pub(super) fn weight(&self) -> usize {
        self.entries
            .capacity()
            .saturating_add(self.incremental.capacity())
            .saturating_add(self.source.as_ref().map_or(0, |v| v.capacity()))
            .saturating_add(if self.job.is_some() {
                self.source_len
            } else {
                0
            })
            .saturating_add(self.ready_entries.as_ref().map_or(0, |v| v.capacity()))
            .saturating_add(self.retired_visible.as_ref().map_or(0, |v| v.capacity()))
            .saturating_add(self.retired_incremental.capacity())
            .saturating_add(self.retired_prefix.as_ref().map_or(0, |v| v.capacity()))
            .saturating_add(self.discarded_kind_paths.len())
            .saturating_add(self.discarded_kind_set.len())
            .saturating_add(self.discarded_inflight.len())
    }

    fn matches(&self, app: &FlistWalkerApp) -> bool {
        !self.restart
            && self.snapshot.as_ref().is_none_or(|s| s.matches(app))
            && self.tab_id == app.current_tab_id()
            && self.root == app.shell.runtime.root
            && self.request_id == app.shell.indexing.pending_request_id
            && self.include_files == app.shell.runtime.include_files
            && self.include_dirs == app.shell.runtime.include_dirs
            && self.ignore_enabled == app.shell.ui.ignore_list_enabled
            && self.ignore_case == app.shell.runtime.ignore_case
            && Arc::ptr_eq(
                &self.ignore_source,
                app.shell.runtime.rules_for_entries(self.source.is_some()),
            )
            && self.kind_epoch == app.shell.indexing.kind_resolution_epoch
            && (!self.results_only
                || !super::result_policy::needs_search_worker(
                    &app.shell.runtime.query_state.query,
                    app.shell.runtime.result_sort_mode,
                    app.shell.runtime.result_sort_scope,
                ))
            && (self.ready_entries.is_none()
                || !app.kind_resolution_needed_for_filters()
                || self.kind_revision == app.shell.indexing.build.resolved_kind_updates.len())
            && match &self.source {
                Some(source) => Arc::ptr_eq(source, &app.shell.runtime.all_entries),
                None => {
                    self.captured_live_prefix_len == app.shell.indexing.build.live_len()
                        && (!self.reuse_incremental
                            || (self.source_len == app.shell.indexing.build.filtered_len()
                                && app.incremental_entry_filter_current()))
                }
            }
    }
}

impl FlistWalkerApp {
    pub(super) fn incremental_entry_filter_current(&self) -> bool {
        self.shell
            .indexing
            .build
            .incremental_filter_identity
            .as_ref()
            .is_some_and(|identity| identity.matches(self))
    }

    pub(super) fn mark_incremental_entry_filter_current(&mut self) {
        self.shell.indexing.build.incremental_filter_identity =
            Some(IncrementalFilterIdentity::capture(self));
    }

    pub(super) fn try_publish_live_empty_query_results(&mut self, keep_scroll: bool) -> bool {
        let index = &self.shell.indexing;
        let waiting_for_live_snapshot =
            index.pending_finish.is_some() && index.build.live_results_only;
        if !(index.in_progress || waiting_for_live_snapshot)
            || self.collecting_filelist_only()
            || self.shell.indexing.build.live_len() == 0
            || !self.shell.runtime.query_state.query.trim().is_empty()
            || self.shell.runtime.result_sort_mode != super::ResultSortMode::Score
        {
            return false;
        }
        let needs_filter = !self.shell.runtime.include_files
            || !self.shell.runtime.include_dirs
            || (self.shell.ui.ignore_list_enabled
                && !self.shell.runtime.ignore_list_terms.is_empty());
        if needs_filter && !self.incremental_entry_filter_current() {
            return false;
        }
        // Only an append to the displayed FileList can be a count update.
        // Edits, filter publication and a pending selection still take the full
        // reducer path, including preview revalidation.
        let count_only = keep_scroll
            && index.in_progress
            && index.build.live_results_only
            && matches!(
                index.build.index.source,
                crate::indexer::IndexSource::FileList(_)
            )
            && !self.active_entry_filter_pending()
            && !self.shell.search.in_progress()
            && !self.shell.worker_bus.sort.in_progress
            && self.shell.runtime.evicted_selected_path.is_none()
            && !self.shell.runtime.query_state.sort_failed
            && self.shell.runtime.query_state.search_error.is_none();
        self.shell.search.clear_active_request_state();
        self.shell.indexing.search_resume_pending = false;
        self.shell.indexing.search_rerun_pending = false;
        if !needs_filter
            && !self.active_entry_filter_pending()
            && (self.shell.indexing.build.filtered_prefix.is_some()
                || self
                    .shell
                    .indexing
                    .build
                    .incremental_filtered_entries
                    .capacity()
                    > 0)
        {
            self.start_active_entry_filter(keep_scroll, false);
        }
        // Cancellation must not destroy a partially built large snapshot on the UI.
        // A full reclaimer retains the owner and retries through the frame poll.
        if let Some(mut pending) = self.shell.indexing.build.active_filter.take() {
            if !needs_filter {
                pending.retired_prefix = self.shell.indexing.build.filtered_prefix.take();
                pending.retired_incremental =
                    std::mem::take(&mut self.shell.indexing.build.incremental_filtered_entries);
            }
            if let Err(mut pending) = self.retire_active_filter(pending) {
                if !needs_filter {
                    self.shell.indexing.build.filtered_prefix = pending.retired_prefix.take();
                    self.shell.indexing.build.incremental_filtered_entries =
                        std::mem::take(&mut pending.retired_incremental);
                }
                self.shell.indexing.build.active_filter = Some(*pending);
                return true;
            }
        }
        if !needs_filter {
            self.shell.indexing.build.incremental_filter_identity = None;
        }
        let build = &self.shell.indexing.build;
        let (prefix, tail) = if needs_filter {
            build.filtered_parts()
        } else {
            (build.prefix(), build.index.entries.as_slice())
        };
        let mut count = prefix.len() + tail.len();
        // Replaying raw frames fills the real filtered prefix in order.
        // Keep the remainder visible without duplicating replayed matches
        // or briefly clamping the selection to a shorter page on edits.
        let extra: &[Entry] = if !needs_filter {
            // With no filter every reported row is a match, even while
            // the producer owns the allocation or is replaying it.
            if let Some(known) = build.assembled_rows(self.shell.indexing.pending_request_id) {
                count = count.max(known);
            }
            &[]
        } else if let Some(page) = self.current_assembly_page() {
            let replayed = count.saturating_sub(page.prefix.filtered_len);
            count = count.max(page.matches);
            page.extra.get(replayed..).unwrap_or_default()
        } else {
            &[]
        };
        let runtime = &self.shell.runtime;
        let shown = prefix.iter().chain(tail).chain(extra).take(runtime.limit);
        // Path equality normalizes components. Require exact spelling, order
        // and scores on both lists, including duplicates and non-UTF-8 paths.
        let same_rows = |rows: &[(PathBuf, f64)]| {
            rows.len() == runtime.limit
                && shown.clone().zip(rows).all(|(entry, (path, score))| {
                    *score == 0.0 && entry.path.as_os_str() == path.as_os_str()
                })
        };
        let unchanged = count_only
            && count >= runtime.total_match_count
            && runtime.total_match_count >= runtime.limit
            && runtime.base_results_are_score_ranked
            && runtime.current_row.is_some_and(|row| row < runtime.limit)
            && same_rows(&runtime.results)
            && same_rows(&runtime.base_results);
        if unchanged {
            self.shell.runtime.set_total_match_count(count);
            self.refresh_status_line();
        } else {
            let results = shown.map(|entry| (entry.path.to_path_buf(), 0.0)).collect();
            self.shell.indexing.build.live_results_only = true;
            self.publish_prepared_filter_results(results, count, keep_scroll);
        }
        self.shell.indexing.last_search_snapshot_len = count;
        self.shell.indexing.last_incremental_results_refresh = std::time::Instant::now();
        true
    }

    pub(super) fn request_kind_entry_refilter(&mut self) {
        // Let discovery finish before replaying with the resolved cache. Restarting
        // at every response batch repeatedly rescans the same large prefix.
        if !self.active_entry_filter_pending() {
            self.request_active_entry_filter(true);
        }
    }
    pub(super) fn active_entry_filter_pending(&self) -> bool {
        self.shell.indexing.build.active_filter.is_some()
    }

    pub(super) fn request_active_entry_filter(&mut self, keep_scroll: bool) {
        self.shell.search.clear_active_request_state();
        self.clear_active_sort_request();
        if let Some(pending) = self.shell.indexing.build.active_filter.as_ref() {
            let reuse = pending.snapshot.is_some() && pending.matches(self);
            let pending = self.shell.indexing.build.active_filter.as_mut().unwrap();
            pending.restart = !reuse;
            pending.keep_scroll = keep_scroll;
            return;
        }
        self.start_active_entry_filter(keep_scroll, false);
        // Small inputs retain their synchronous contract. Large inputs are only
        // scheduled here, and run once per rendered frame through the poll hook.
        if self
            .shell
            .indexing
            .build
            .active_filter
            .as_ref()
            .is_some_and(|pending| {
                pending.source_len <= ACTIVE_FILTER_SYNC_THRESHOLD
                    || pending.ready_entries.is_some()
            })
        {
            self.poll_active_entry_filter();
        }
    }

    pub(super) fn retry_live_search_after_cancel(&mut self) {
        self.shell.search.clear_active_request_state();
        self.clear_active_sort_request();
        self.start_active_entry_filter(false, true);
    }

    fn start_active_entry_filter(&mut self, keep_scroll: bool, retry_lend: bool) {
        let (discarded_kind_paths, discarded_kind_set, discarded_inflight) =
            if !self.kind_resolution_needed_for_filters() {
                self.shell.indexing.kind_resolution_epoch =
                    self.shell.indexing.kind_resolution_epoch.saturating_add(1);
                self.shell.indexing.kind_resolution_in_progress = false;
                if let Some(tab_id) = self.current_tab_id() {
                    if let Ok(mut latest) = self.shell.indexing.latest_kind_epochs.lock() {
                        latest.insert(tab_id, self.shell.indexing.kind_resolution_epoch);
                    }
                }
                (
                    std::mem::take(&mut self.shell.indexing.build.pending_kind_paths),
                    std::mem::take(&mut self.shell.indexing.build.pending_kind_paths_set),
                    std::mem::take(&mut self.shell.indexing.build.in_flight_kind_paths),
                )
            } else {
                (VecDeque::new(), HashSet::new(), HashSet::new())
            };
        let live = self.shell.indexing.in_progress
            && !self.collecting_filelist_only()
            && self.shell.indexing.build.live_len() != 0;
        let source = (!live).then(|| Arc::clone(&self.shell.runtime.all_entries));
        let rules = Arc::clone(self.shell.runtime.rules_for_entries(!live));
        let needs_filter = !self.shell.runtime.include_files
            || !self.shell.runtime.include_dirs
            || (self.shell.ui.ignore_list_enabled && !rules.is_empty());
        let captured_live_prefix_len = self.shell.indexing.build.live_len();
        let reuse_incremental = live && needs_filter && self.incremental_entry_filter_current();
        let source_len = if reuse_incremental {
            self.shell.indexing.build.filtered_len()
        } else {
            source
                .as_ref()
                .map_or(captured_live_prefix_len, |source| source.len())
        };
        let results_only = live
            && !needs_filter
            && !super::result_policy::needs_search_worker(
                &self.shell.runtime.query_state.query,
                self.shell.runtime.result_sort_mode,
                self.shell.runtime.result_sort_scope,
            );
        let snapshot = if !live && source_len > ACTIVE_FILTER_SYNC_THRESHOLD {
            ignore::Snapshot::capture(self).map(Arc::new)
        } else {
            None
        };
        let ready_entries = if snapshot.is_some()
            && self
                .shell
                .cache
                .ignore_matcher
                .published
                .as_ref()
                .is_some_and(|prior| prior.matches(self))
        {
            Some(Arc::clone(&self.shell.runtime.entries))
        } else if !needs_filter && !live {
            source.as_ref().map(Arc::clone)
        } else if results_only {
            Some(Arc::new(Vec::new()))
        } else {
            None
        };
        let job = if ready_entries.is_none() {
            snapshot
                .as_ref()
                .and_then(|policy| ignore::Task::submit(self, policy))
        } else {
            None
        };
        let capacity = if retry_lend || ready_entries.is_some() || job.is_some() {
            0
        } else {
            source_len
        };
        self.shell.indexing.build.active_filter = Some(ActiveFilterContinuation {
            tab_id: self.current_tab_id(),
            root: self.shell.runtime.root.clone(),
            request_id: self.shell.indexing.pending_request_id,
            source,
            source_len,
            captured_live_prefix_len,
            reuse_incremental,
            include_files: self.shell.runtime.include_files,
            include_dirs: self.shell.runtime.include_dirs,
            ignore_enabled: self.shell.ui.ignore_list_enabled,
            ignore_case: self.shell.runtime.ignore_case,
            ignore_source: rules,
            kind_epoch: self.shell.indexing.kind_resolution_epoch,
            kind_revision: self.shell.indexing.build.resolved_kind_updates.len(),
            cursor: 0,
            entries: Vec::with_capacity(capacity),
            incremental: Vec::with_capacity(if live && !reuse_incremental {
                capacity
            } else {
                0
            }),
            ready_entries,
            snapshot,
            job,
            retired_visible: None,
            retired_incremental: Vec::new(),
            retired_prefix: None,
            retry_lend,
            keep_scroll,
            restart: false,
            results_only,
            discarded_kind_paths,
            discarded_kind_set,
            discarded_inflight,
        });
    }

    fn retire_active_filter(
        &mut self,
        pending: ActiveFilterContinuation,
    ) -> Result<(), Box<ActiveFilterContinuation>> {
        if pending.weight() <= ACTIVE_FILTER_INLINE_RETIRE_THRESHOLD {
            return Ok(());
        }
        self.shell
            .tabs
            .try_retire_index_build_resources(RetiredIndexBuildResources::from_active_filter(
                pending,
            ))
            .map_err(|mut resources| Box::new(resources.take_active_filter()))
    }

    pub(super) fn poll_active_entry_filter(&mut self) {
        self.poll_active_entry_filter_with_budget(ACTIVE_FILTER_TIME_BUDGET);
    }

    pub(super) fn poll_active_entry_filter_with_budget(&mut self, budget: std::time::Duration) {
        if self.active_entry_filter_pending() {
            let keep_scroll = self
                .shell
                .indexing
                .build
                .active_filter
                .as_ref()
                .unwrap()
                .keep_scroll;
            if self.try_publish_live_empty_query_results(keep_scroll) {
                return;
            }
        }
        let Some(mut pending) = self.shell.indexing.build.active_filter.take() else {
            return;
        };
        let replacing = self.shell.indexing.pending_finish.is_some()
            && !self.shell.indexing.build.filelist_reload;
        if !pending.matches(self) || replacing {
            let keep_scroll = pending.keep_scroll;
            match self.retire_active_filter(pending) {
                Ok(()) if !replacing => self.start_active_entry_filter(keep_scroll, false),
                Ok(()) => {}
                Err(pending) => self.shell.indexing.build.active_filter = Some(*pending),
            }
            return;
        }
        // The cancelled reader normally releases before the next frame.
        // A slow reader still gets the bounded copy fallback, without a spin.
        if pending.retry_lend {
            let build = &mut self.shell.indexing.build;
            if build.try_join_search_prefix() {
                if let Err(pending) = self.retire_active_filter(pending) {
                    self.shell.indexing.build.active_filter = Some(*pending);
                    return;
                }
                self.enqueue_search_request();
                return;
            }
            pending.retry_lend = false;
            pending.entries.reserve_exact(pending.source_len);
            if !pending.reuse_incremental {
                pending.incremental.reserve_exact(pending.source_len);
            }
        }
        if let Some(job) = pending.job.take() {
            match Arc::try_unwrap(job) {
                Err(job) => {
                    pending.job = Some(job);
                    self.shell.indexing.build.active_filter = Some(pending);
                    return;
                }
                // A lost worker leaves the slot empty. Resume the bounded
                // continuation from row zero, never publish partial output.
                Ok(slot) => {
                    if let Some(rows) = slot.into_inner() {
                        pending.cursor = pending.source_len;
                        pending.ready_entries = Some(Arc::new(rows));
                    }
                }
            }
        }
        if pending.ready_entries.is_none() {
            let compiled = self.compiled_ignore_terms(pending.source.is_some());
            let end = pending
                .source_len
                .min(pending.cursor.saturating_add(ACTIVE_FILTER_KNOWN_MAX));
            let started = std::time::Instant::now();
            let mut unknown_count = 0;
            while pending.cursor < end && started.elapsed() < budget {
                let entry = match &pending.source {
                    Some(source) => &source[pending.cursor],
                    None if pending.reuse_incremental => {
                        self.shell.indexing.build.filtered_entry(pending.cursor)
                    }
                    None => self.shell.indexing.build.live_entry(pending.cursor),
                };
                let unknown = !pending.reuse_incremental
                    && self.kind_resolution_needed_for_filters()
                    && entry.kind.is_none_or(|kind| kind.needs_resolution())
                    && self
                        .find_entry_kind(entry.path())
                        .is_none_or(|kind| kind.needs_resolution());
                if unknown && unknown_count == ACTIVE_FILTER_ENTRY_BUDGET {
                    break;
                }
                if unknown
                    && self.shell.indexing.build.pending_kind_paths.len()
                        + self.shell.indexing.build.in_flight_kind_paths.len()
                        >= ACTIVE_FILTER_KIND_BACKLOG
                    && !self
                        .shell
                        .indexing
                        .build
                        .pending_kind_paths_set
                        .contains(entry.path())
                    && !self
                        .shell
                        .indexing
                        .build
                        .in_flight_kind_paths
                        .contains(entry.path())
                {
                    break;
                }
                // Ingestion already established membership under the same policy.
                // The proof is checked by matches() on every poll and retry.
                let visible = pending.reuse_incremental
                    || self.is_entry_visible_for_rules(
                        entry,
                        compiled.as_deref(),
                        &pending.ignore_source,
                    );
                if visible {
                    pending.entries.push(entry.clone());
                    if pending.source.is_none() && !pending.reuse_incremental {
                        pending.incremental.push(entry.clone());
                    }
                }
                let path = unknown.then(|| entry.path.to_path_buf());
                if let Some(path) = path {
                    self.queue_kind_resolution(path);
                    unknown_count += 1;
                }
                pending.cursor += 1;
            }
            if pending.cursor < pending.source_len {
                self.shell.indexing.build.active_filter = Some(pending);
                return;
            }
            if self.kind_resolution_needed_for_filters()
                && pending.kind_revision != self.shell.indexing.build.resolved_kind_updates.len()
            {
                if !self.shell.indexing.build.pending_kind_paths.is_empty()
                    || !self.shell.indexing.build.in_flight_kind_paths.is_empty()
                {
                    self.shell.indexing.build.active_filter = Some(pending);
                    return;
                }
                pending.restart = true;
                self.shell.indexing.build.active_filter = Some(pending);
                return;
            }
            pending.ready_entries = Some(Arc::new(std::mem::take(&mut pending.entries)));
        }
        let keep_scroll = pending.keep_scroll;
        let results_only = pending.results_only;
        let live_filtered = pending.source.is_none() && !results_only;
        if !results_only {
            pending.retired_visible = Some(
                self.shell.runtime.exchange_visible_entries(
                    pending
                        .ready_entries
                        .take()
                        .expect("prepared visible snapshot"),
                ),
            );
        }
        let snapshot = pending.snapshot.clone();
        let reuse_incremental = pending.reuse_incremental;
        if !reuse_incremental {
            pending.retired_prefix = self.shell.indexing.build.filtered_prefix.take();
            std::mem::swap(
                &mut pending.incremental,
                &mut self.shell.indexing.build.incremental_filtered_entries,
            );
        }
        match self.retire_active_filter(pending) {
            Ok(()) => {}
            Err(mut pending) => {
                if !reuse_incremental {
                    self.shell.indexing.build.filtered_prefix = pending.retired_prefix.take();
                    std::mem::swap(
                        &mut pending.incremental,
                        &mut self.shell.indexing.build.incremental_filtered_entries,
                    );
                }
                if let Some(previous) = pending.retired_visible.take() {
                    pending.ready_entries =
                        Some(self.shell.runtime.exchange_visible_entries(previous));
                }
                self.shell.indexing.build.active_filter = Some(*pending);
                return;
            }
        }
        // Only update provenance after retirement succeeds. A blocked
        // exchange above restores the previous candidates and their owner.
        if !results_only {
            self.shell
                .runtime
                .mark_visible_entries_provisional(live_filtered);
        }
        if let Some(snapshot) = snapshot {
            self.shell.cache.ignore_matcher.published = Some(ignore::Published::new(
                snapshot,
                &self.shell.runtime.entries,
            ));
        }
        self.shell.indexing.build.provisional =
            live_filtered.then(|| Arc::downgrade(&self.shell.runtime.entries));
        if live_filtered {
            self.mark_incremental_entry_filter_current();
        } else {
            self.shell.indexing.build.incremental_filter_identity = None;
        }
        self.shell.indexing.build.live_results_only = results_only;
        self.shell.indexing.search_rerun_pending = false;
        self.shell.indexing.search_resume_pending = false;
        self.shell.indexing.last_incremental_results_refresh = std::time::Instant::now();
        if results_only {
            let build = &self.shell.indexing.build;
            let count = build.live_len();
            let results = build
                .prefix()
                .iter()
                .chain(&build.index.entries)
                .take(self.shell.runtime.limit)
                .map(|entry| (entry.path.to_path_buf(), 0.0))
                .collect();
            self.shell.indexing.last_search_snapshot_len = count;
            self.publish_prepared_filter_results(results, count, keep_scroll);
        } else {
            self.shell.indexing.last_search_snapshot_len = self.shell.runtime.entries.len();
            if super::result_policy::needs_search_worker(
                &self.shell.runtime.query_state.query,
                self.shell.runtime.result_sort_mode,
                self.shell.runtime.result_sort_scope,
            ) {
                self.update_results();
            } else {
                let results = self
                    .shell
                    .runtime
                    .entries
                    .iter()
                    .take(self.shell.runtime.limit)
                    .map(|entry| (entry.path.to_path_buf(), 0.0))
                    .collect();
                let count = self.shell.runtime.entries.len();
                self.publish_prepared_filter_results(results, count, keep_scroll);
            }
        }
    }

    fn publish_prepared_filter_results(
        &mut self,
        results: Vec<(PathBuf, f64)>,
        count: usize,
        keep_scroll: bool,
    ) {
        if self.shell.runtime.result_sort_mode != super::ResultSortMode::Score {
            self.shell.runtime.replace_base_results(results, false);
            let outcome = if self.shell.runtime.base_results.is_empty() {
                self.apply_results_with_selection_policy(Vec::new(), keep_scroll, false);
                super::result_reducer::ResultSortApplyOutcome::Applied
            } else {
                super::result_reducer::apply_result_sort(self, keep_scroll)
            };
            match outcome {
                super::result_reducer::ResultSortApplyOutcome::Applied => {
                    self.shell.runtime.set_total_match_count(count)
                }
                super::result_reducer::ResultSortApplyOutcome::Pending => {
                    self.shell.worker_bus.sort.pending_total_match_count = Some(count);
                    return;
                }
                super::result_reducer::ResultSortApplyOutcome::Failed => return,
            }
        } else {
            self.shell.runtime.set_total_match_count(count);
            self.replace_results_snapshot(results, keep_scroll);
        }
        if !self.shell.indexing.in_progress && self.shell.indexing.pending_finish.is_none() {
            super::result_reducer::clear_unrestored_evicted_selection(self);
        }
    }
}

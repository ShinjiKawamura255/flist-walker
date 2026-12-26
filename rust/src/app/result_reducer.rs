use super::{
    AppTabState, FlistWalkerApp, PreviewResponse, ResultSortMode, SearchResponse, SortMetadata,
    SortMetadataRequest, SortMetadataResponse,
};
use crate::indexer::IndexSource;
use std::path::PathBuf;
use std::sync::Arc;

/// Retaining visible rows requires a confirmed response. Scores published
/// by a current request can be merged earlier, without holding its candidates.
#[derive(Clone, Debug)]
pub(super) struct LiveScorePage {
    request_id: u64,
    confirmed: bool,
    filelist_page: Option<super::worker::protocol::SearchPage>,
    membership: super::active_filter::IncrementalFilterIdentity,
    source: IndexSource,
    query: Box<str>,
    use_regex: bool,
    limit: usize,
    scope: super::ResultSortScope,
}

impl LiveScorePage {
    pub(super) fn requested(app: &FlistWalkerApp, req: &super::SearchRequest) -> Option<Box<Self>> {
        let build = &app.shell.indexing.build;
        if !matches!(build.index.source, IndexSource::FileList(_))
            || req.sort_mode != ResultSortMode::Score
            || req.query.trim().is_empty()
        {
            return None;
        }
        // A timer-driven refresh may be superseded by the terminal request
        // before its reply is polled. The already visible page is still valid
        // for this exact query and append-only catalog.
        let confirmed = build
            .live_score
            .as_ref()
            .is_some_and(|page| page.matches(app));
        Some(Box::new(Self {
            request_id: req.request_id,
            confirmed,
            filelist_page: match &req.filelist {
                Some(super::worker::protocol::FileListPageWork::Capture(page)) => {
                    Some(page.clone())
                }
                _ => None,
            },
            membership: super::active_filter::IncrementalFilterIdentity::capture(app),
            source: build.index.source.clone(),
            query: req.query.as_str().into(),
            use_regex: req.use_regex,
            limit: req.limit,
            scope: req.sort_scope,
        }))
    }

    // The response may arrive while the requesting tab is inactive.
    // Preserve only the page that actually supplied the visible rows.
    fn accept_response(
        slot: &mut Option<Box<Self>>,
        request_id: u64,
        update: &super::result_policy::SearchResultUpdate,
    ) {
        if let Some(page) = slot.as_mut().filter(|page| {
            page.request_id == request_id
                && !update.failed
                && update.sort_mode == ResultSortMode::Score
                && update
                    .visible_results
                    .as_ref()
                    .is_some_and(|rows| !rows.is_empty())
        }) {
            page.confirmed = true;
        } else {
            *slot = None;
        }
    }

    pub(super) fn display_hint(
        &self,
        app: &FlistWalkerApp,
        row: usize,
        path: &std::path::Path,
    ) -> Option<crate::entry::EntryKind> {
        let kind = self
            .filelist_page
            .as_ref()?
            .get()?
            .kinds
            .get(row)
            .copied()
            .flatten()?;
        // Cached confirmation of a previous page is not confirmation of
        // an in-flight request. Only the accepted score page owns these rows.
        (kind.needs_resolution()
            && !app.shell.search.in_progress()
            && self.matches(app)
            && app
                .shell
                .runtime
                .base_results
                .get(row)
                .is_some_and(|(base, _)| base == path))
        .then_some(kind)
    }

    fn matches(&self, app: &FlistWalkerApp) -> bool {
        self.confirmed && !app.shell.runtime.results.is_empty() && self.same_inputs(app)
    }

    fn same_inputs(&self, app: &FlistWalkerApp) -> bool {
        let runtime = &app.shell.runtime;
        self.source == app.shell.indexing.build.index.source
            && self.membership.is_prefix_of(app)
            && self.query.as_ref() == runtime.query_state.query
            && self.use_regex == runtime.use_regex
            && self.limit == runtime.limit
            && self.scope == runtime.result_sort_scope
            && runtime.result_sort_mode == ResultSortMode::Score
            && runtime.query_state.search_error.is_none()
            && !runtime.query_state.sort_failed
            && !app.shell.worker_bus.sort.in_progress
    }

    pub(super) fn completion_prefix(
        &self,
        app: &FlistWalkerApp,
        finish: &super::PendingActiveIndexFinish,
    ) -> Option<Arc<crate::search::RankedPrefix>> {
        let prefix = self.filelist_page.as_ref()?.get()?.prefix.as_ref()?;
        let build = &app.shell.indexing.build;
        // The worker can publish the scores just before the GUI polls
        // its response. Only the current, uncancelled search may supply
        // such scores. They do not authorize retaining unconfirmed rows.
        let available = if app.shell.search.pending_request_id().is_some() {
            app.shell.search.active_request_is_current(self.request_id) && self.same_inputs(app)
        } else {
            self.matches(app)
        };
        (available
            && build.accepted_filelist == Some((finish.request_id, build.live_len()))
            && self.current_finish(app, finish))
        .then(|| Arc::clone(prefix))
    }

    pub(super) fn can_retain(
        &self,
        app: &FlistWalkerApp,
        finish: &super::PendingActiveIndexFinish,
    ) -> bool {
        self.matches(app) && self.current_finish(app, finish)
    }

    fn current_finish(
        &self,
        app: &FlistWalkerApp,
        finish: &super::PendingActiveIndexFinish,
    ) -> bool {
        let index = &app.shell.indexing;
        (index.build.live_results_only || app.shell.runtime.provisional_entries)
            && index.pending_request_id == Some(finish.request_id)
            && self.source == finish.source
            && !index.search_resume_pending
            && !app.shell.search.worker_unavailable()
            && app
                .shell
                .search
                .pending_request_id()
                .is_none_or(|id| id == self.request_id)
    }
}

fn clear_tab_result_selection(tab: &mut AppTabState) {
    tab.result_state.committed.current_row = None;
    tab.result_state.committed.preview.clear();
    tab.clear_preview_request_state();
}

fn normalized_result_row(current_row: Option<usize>, results_len: usize) -> Option<usize> {
    if results_len == 0 {
        return None;
    }
    // Regression guard: a visible non-empty Results snapshot must never lose its
    // cursor; programmatic replacement selects row zero when no prior row exists.
    Some(current_row.unwrap_or(0).min(results_len - 1))
}

fn clamp_tab_result_selection(tab: &mut AppTabState) {
    if tab.result_state.committed.results.is_empty() {
        clear_tab_result_selection(tab);
        return;
    }
    tab.result_state.committed.current_row = normalized_result_row(
        tab.result_state.committed.current_row,
        tab.result_state.committed.results.len(),
    );
}

pub(super) fn restore_tab_result_selection(tab: &mut AppTabState, response_failed: bool) {
    if let Some(row) = tab.query_state.pending_query_row.take() {
        tab.result_state.committed.current_row = Some(row);
    }
    if let Some(selected) = tab.result_state.evicted_selected_path.clone() {
        let selected_row = tab
            .result_state
            .committed
            .results
            .iter()
            .position(|(path, _)| *path == selected);
        // Finished can be parked in the mailbox while all finalizers
        // are busy. Its request still owns the missing rows.
        if selected_row.is_some()
            || (!response_failed
                && !tab.index_state.index_in_progress
                && tab.index_state.pending_index_request_id.is_none()
                && tab.index_state.pending_index_finish.is_none())
        {
            tab.result_state.evicted_selected_path = None;
        }
        tab.result_state.committed.current_row = selected_row
            .or_else(|| normalized_result_row(None, tab.result_state.committed.results.len()));
        if tab.result_state.committed.results.is_empty() {
            clear_tab_result_selection(tab);
        }
    } else {
        clamp_tab_result_selection(tab);
    }
}

fn selected_tab_path(tab: &AppTabState) -> Option<&PathBuf> {
    let results = if tab.result_state.results_compacted {
        &tab.result_state.committed.base_results
    } else {
        &tab.result_state.committed.results
    };
    tab.result_state
        .committed
        .current_row
        .and_then(|row| results.get(row).map(|(path, _)| path))
}

fn invalidate_background_preview_if_selection_changed(
    tab: &mut AppTabState,
    previous_path: Option<&PathBuf>,
) -> bool {
    if selected_tab_path(tab) == previous_path {
        // Keep the confirmed pages and any in-flight load. The tab consumes
        // this coalesced check on activation, just like a background index.
        if previous_path.is_some() && tab.result_state.committed.preview_document.is_some() {
            tab.mark_preview_reload_pending();
        }
        return false;
    }
    // Regression guard: an inactive tab may receive search/sort after its preview.
    // Never carry that old path's preview or request ownership into activation.
    tab.result_state.committed.preview.clear();
    tab.clear_preview_request_state();
    tab.mark_preview_reload_pending();
    true
}

pub(super) fn apply_results_with_selection_policy(
    app: &mut FlistWalkerApp,
    results: Vec<(PathBuf, f64)>,
    keep_scroll_position: bool,
    preserve_selected_path: bool,
) {
    let evicted_selected_path = app.shell.runtime.evicted_selected_path.clone();
    let selected_path = evicted_selected_path.clone().or_else(|| {
        preserve_selected_path
            .then(|| {
                app.shell.runtime.current_row.and_then(|row| {
                    app.shell
                        .runtime
                        .results
                        .get(row)
                        .map(|(path, _)| path.clone())
                })
            })
            .flatten()
    });
    // Reverting a previous sort during an edit still shows the old rows.
    let previous_row = if preserve_selected_path {
        app.shell.runtime.current_row
    } else {
        app.shell
            .runtime
            .query_state
            .pending_query_row
            .take()
            .or(app.shell.runtime.current_row)
    };
    app.shell.runtime.query_state.sort_failed = false;
    app.shell.indexing.build.live_score = None;
    app.shell.runtime.replace_results(results);
    let total_match_count = app
        .shell
        .runtime
        .total_match_count
        .max(app.shell.runtime.results.len());
    app.shell.runtime.set_total_match_count(total_match_count);
    if app.shell.runtime.results.is_empty() {
        app.shell.runtime.set_current_row(None);
        app.clear_paged_preview();
        app.shell.runtime.clear_preview();
        app.shell.worker_bus.preview.clear_request();
    } else {
        let previous_row = normalized_result_row(previous_row, app.shell.runtime.results.len());
        let selected_row = selected_path.as_ref().and_then(|selected| {
            app.shell
                .runtime
                .results
                .iter()
                .position(|(path, _)| path == selected)
        });
        if evicted_selected_path.is_some() && selected_row.is_some() {
            app.shell.runtime.evicted_selected_path = None;
        }
        app.shell
            .runtime
            .set_current_row(selected_row.or(previous_row));
        app.refresh_preview_for_current();
        if !keep_scroll_position {
            app.request_scroll_to_current();
        }
    }
    app.refresh_status_line();
}

pub(super) fn clear_unrestored_evicted_selection(app: &mut FlistWalkerApp) {
    // Finished stops the progress indicator before the last drain, prefix
    // return and retirement. An intervening result can still be partial.
    let index = &app.shell.indexing;
    if !index.in_progress && index.pending_request_id.is_none() && index.pending_finish.is_none() {
        app.shell.runtime.evicted_selected_path = None;
    }
}

pub(super) fn apply_background_search_response(
    app: &mut FlistWalkerApp,
    tab_id: u64,
    response: SearchResponse,
) {
    let Some(tab_index) = app.find_tab_index_by_id(tab_id) else {
        return;
    };
    if tab_index == app.shell.tabs.active_tab_index() {
        return;
    }
    let Some(tab) = app.shell.tabs.get_mut(tab_index) else {
        return;
    };
    let previous_path = selected_tab_path(tab)
        .cloned()
        .or_else(|| tab.result_state.evicted_selected_path.clone());
    let previous_sort = tab.result_state.pending_sort_request_id;
    tab.clear_search_request_state();
    let update = super::result_policy::SearchResultUpdate::prepare(
        &tab.query_state.query,
        response.results,
        response.total_match_count,
        response.sort_mode,
        response.sort_scope,
        response.error,
    );
    LiveScorePage::accept_response(
        &mut tab.index_state.build.live_score,
        response.request_id,
        &update,
    );
    tab.query_state.sort_failed = false;
    tab.query_state.search_error = update.search_error;
    let response_failed = update.failed;
    if tab.filelist_notice_search_id.take() != Some(response.request_id) || response_failed {
        tab.notice = update.notice;
    }
    let response_total_match_count = update.total_match_count;
    let local_sort = update.visible_results.is_none();
    let preserve_visible_until_local_sort = local_sort;
    tab.result_state.committed.base_results_are_score_ranked = update.base_results_are_score_ranked;
    tab.result_state.committed.base_results = update.base_results;
    if let Some(results) = update.visible_results {
        tab.result_state.committed.results = results;
        tab.result_state.committed.total_match_count = response_total_match_count;
    }
    tab.result_state.results_compacted = false;
    tab.result_state.result_sort_mode = update.sort_mode;
    tab.result_state.result_sort_scope = update.sort_scope;
    tab.result_state.clear_sort_request_state();
    let missing_paths = if local_sort && response.sort_mode.uses_metadata() {
        tab.result_state
            .committed
            .base_results
            .iter()
            .filter(|(path, _)| !app.shell.cache.sort_metadata.contains(path))
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if local_sort && missing_paths.is_empty() {
        tab.result_state.committed.results = FlistWalkerApp::build_sorted_results_from(
            &tab.result_state.committed.base_results,
            response.sort_mode,
            app.shell.cache.sort_metadata.get_map(),
        );
        tab.result_state.committed.total_match_count = response_total_match_count;
    }
    // Until metadata arrives, the displayed rows still belong to the old snapshot.
    if missing_paths.is_empty() {
        restore_tab_result_selection(tab, response_failed);
    }
    let preview_invalidated =
        invalidate_background_preview_if_selection_changed(tab, previous_path.as_ref());
    FlistWalkerApp::trim_inactive_tab_preview(tab);
    if preview_invalidated {
        app.shell
            .tabs
            .clear_preview_response_routing_for_tab(tab_id);
    }
    if let Some(id) = previous_sort {
        app.take_sort_request_tab(id);
    }
    if !missing_paths.is_empty() {
        request_background_sort_metadata(
            app,
            tab_id,
            response.sort_mode,
            missing_paths,
            preserve_visible_until_local_sort.then_some(response_total_match_count),
        );
    }
}

pub(super) fn apply_active_search_response(
    app: &mut FlistWalkerApp,
    response: SearchResponse,
) -> bool {
    if Some(response.request_id) != app.shell.search.pending_request_id() {
        return false;
    }
    app.shell.search.clear_active_request_state();
    let mut page = app.shell.indexing.build.live_score.take();
    let update = super::result_policy::SearchResultUpdate::prepare(
        &app.shell.runtime.query_state.query,
        response.results,
        response.total_match_count,
        response.sort_mode,
        response.sort_scope,
        response.error,
    );
    LiveScorePage::accept_response(&mut page, response.request_id, &update);
    app.shell.runtime.query_state.search_error = update.search_error;
    let response_failed = update.failed;
    // Completing the refresh search must not clear the save result or
    // restore it over a more recent notice. A search error takes priority.
    let active = app.shell.tabs.active_tab_index();
    let refresh = app
        .shell
        .tabs
        .get_mut(active)
        .and_then(|tab| tab.filelist_notice_search_id.take());
    if refresh != Some(response.request_id) || response_failed {
        app.set_notice(update.notice);
    }
    let response_total_match_count = update.total_match_count;
    app.shell.runtime.result_sort_mode = update.sort_mode;
    app.shell.runtime.result_sort_scope = update.sort_scope;
    let preserve_visible_until_local_sort = update.visible_results.is_none();
    app.shell
        .runtime
        .replace_base_results(update.base_results, update.base_results_are_score_ranked);
    if let Some(results) = update.visible_results {
        app.shell
            .runtime
            .set_total_match_count(response_total_match_count);
        app.clear_active_sort_request();
        apply_results_with_selection_policy(app, results, false, false);
        app.shell.indexing.build.live_score = page;
    }
    if preserve_visible_until_local_sort {
        let sort_outcome =
            if preserve_visible_until_local_sort && app.shell.runtime.base_results.is_empty() {
                apply_results_with_selection_policy(app, Vec::new(), false, false);
                ResultSortApplyOutcome::Applied
            } else {
                apply_result_sort(app, false)
            };
        if preserve_visible_until_local_sort {
            match sort_outcome {
                ResultSortApplyOutcome::Applied => app
                    .shell
                    .runtime
                    .set_total_match_count(response_total_match_count),
                ResultSortApplyOutcome::Pending => {
                    app.shell.worker_bus.sort.pending_total_match_count =
                        Some(response_total_match_count);
                }
                ResultSortApplyOutcome::Failed => {}
            }
        }
    }
    if !response_failed && !app.shell.worker_bus.sort.in_progress {
        clear_unrestored_evicted_selection(app);
    }
    if matches!(app.shell.indexing.build.index.source, IndexSource::Walker) {
        // Search results can arrive after index completion. Queue kind resolution
        // from the newly installed result snapshot so deferred LINK entries are
        // not lost when the finish-time snapshot was stale.
        app.queue_unknown_kind_paths_for_visible_results();
    }
    // An edit sent before discovery can still be running when the first
    // FileList rows arrive. Resume that first page without the timer or
    // another batch, including an unfiltered build with no candidate copy.
    let first_page = app.resuming_filelist_search() && app.shell.indexing.build.live_len() != 0;
    if app.shell.indexing.search_rerun_pending
        && !app.shell.runtime.query_state.query.trim().is_empty()
        && app.shell.indexing.in_progress
        && (first_page || app.should_refresh_incremental_search())
    {
        app.shell.indexing.search_rerun_pending = false;
        app.shell.indexing.search_resume_pending = first_page;
        if !app.active_entry_filter_pending() {
            app.maybe_refresh_incremental_search();
        }
    }
    true
}

pub(super) fn replace_results_snapshot(
    app: &mut FlistWalkerApp,
    results: Vec<(PathBuf, f64)>,
    keep_scroll_position: bool,
) {
    replace_results_snapshot_with_ranking(app, results, keep_scroll_position, true);
}

fn replace_results_snapshot_with_ranking(
    app: &mut FlistWalkerApp,
    results: Vec<(PathBuf, f64)>,
    keep_scroll_position: bool,
    base_results_are_score_ranked: bool,
) {
    app.clear_active_sort_request();
    app.shell
        .runtime
        .replace_base_results(results.clone(), base_results_are_score_ranked);
    // Regression guard: search refreshes must keep the cursor on the same row number.
    // Following the previous path here makes the highlight jump when the query changes.
    apply_results_with_selection_policy(app, results, keep_scroll_position, false);
}

pub(super) fn invalidate_result_sort(app: &mut FlistWalkerApp, keep_scroll_position: bool) {
    // An edit supersedes any path restoration queued for the retained results.
    // During indexing a not-yet-visible selection may still need restoring.
    if !app.shell.indexing.in_progress && !app.shell.runtime.results.is_empty() {
        clear_unrestored_evicted_selection(app);
    }
    let had_non_score_sort = app.shell.runtime.result_sort_mode != ResultSortMode::Score;
    app.clear_active_sort_request();
    app.shell.runtime.result_sort_mode = ResultSortMode::Score;
    app.shell.runtime.result_sort_scope = super::ResultSortScope::ShownResults;
    if had_non_score_sort
        && !app.shell.runtime.base_results.is_empty()
        && app.shell.runtime.results != app.shell.runtime.base_results
    {
        apply_results_with_selection_policy(
            app,
            app.shell.runtime.base_results.clone(),
            keep_scroll_position,
            true,
        );
    } else {
        app.refresh_status_line();
    }
}

pub(super) const SORT_UNAVAILABLE: &str = "Sort worker is unavailable";

pub(super) fn fail_active_sort(app: &mut FlistWalkerApp) {
    if app.shell.worker_bus.sort.pending_request_id.is_some() {
        app.clear_active_sort_request();
        app.shell.runtime.query_state.sort_failed = true;
        app.set_notice(SORT_UNAVAILABLE);
        app.refresh_status_line();
    }
}

// Another tab can clear or evict shared cache entries during I/O.
// Keep only this request's hits, and only for a partially warm result set.
fn bind_sort_inputs(
    app: &mut FlistWalkerApp,
    request_id: u64,
    tab_index: usize,
    missing: usize,
) -> std::sync::Weak<()> {
    let tab = app.shell.tabs.get(tab_index).expect("live sort owner");
    let tab_id = tab.id;
    let base = if tab_index == app.shell.tabs.active_tab_index() {
        &app.shell.runtime.base_results
    } else {
        &tab.result_state.committed.base_results
    };
    let cache = app.shell.cache.sort_metadata.get_map();
    let hits = if missing < base.len() {
        base.iter()
            .filter_map(|(path, _)| cache.get(path).map(|metadata| (path.clone(), *metadata)))
            .collect()
    } else {
        std::collections::HashMap::new()
    };
    let route = app.bind_sort_request_to_tab(request_id, tab_id);
    *app.shell
        .tabs
        .sort_cached_inputs(request_id)
        .expect("just bound") = hits;
    route
}

// Complete cold requests normally sort directly from the shared cache.
// Partial or oversized requests must survive eviction, even by their own reply.
fn sort_snapshot(
    app: &mut FlistWalkerApp,
    response: &SortMetadataResponse,
) -> Option<std::collections::HashMap<PathBuf, SortMetadata>> {
    let hits = app.shell.tabs.sort_cached_inputs(response.request_id)?;
    let cache = app.shell.cache.sort_metadata.get_map();
    if hits.is_empty()
        && (cache.len() < FlistWalkerApp::SORT_METADATA_CACHE_MAX
            || (response.entries.len() <= cache.len()
                && response
                    .entries
                    .iter()
                    .all(|(path, _)| cache.contains_key(path))))
    {
        return None;
    }
    let mut snapshot = std::mem::take(hits);
    snapshot.extend(response.entries.iter().cloned());
    Some(snapshot)
}

fn request_sort_metadata(
    app: &mut FlistWalkerApp,
    mode: ResultSortMode,
    missing_paths: Vec<PathBuf>,
) -> bool {
    let request_id = app.shell.worker_bus.sort.begin_request();
    let index = app.shell.tabs.active_tab_index();
    if app.shell.tabs.get(index).is_none() {
        fail_active_sort(app);
        return false;
    }
    let route = bind_sort_inputs(app, request_id, index, missing_paths.len());
    #[cfg(test)]
    app.shell.indexing.perf_aux_dispatch(
        "sort",
        request_id,
        app.current_tab_id().unwrap_or_default(),
        app.shell.indexing.kind_resolution_epoch,
        None,
        missing_paths.len(),
    );
    app.refresh_status_line();
    if app
        .shell
        .worker_bus
        .sort
        .tx
        .send(SortMetadataRequest {
            request_id,
            route,
            paths: missing_paths,
            mode,
        })
        .is_err()
    {
        fail_active_sort(app);
        return false;
    }
    true
}

pub(super) fn request_background_sort_metadata(
    app: &mut FlistWalkerApp,
    tab_id: u64,
    mode: ResultSortMode,
    paths: Vec<PathBuf>,
    pending_total_match_count: Option<usize>,
) -> bool {
    let request_id = app.shell.worker_bus.sort.next_request_id;
    app.shell.worker_bus.sort.next_request_id = request_id.saturating_add(1);
    let Some(index) = app.find_tab_index_by_id(tab_id) else {
        return false;
    };
    let route = bind_sort_inputs(app, request_id, index, paths.len());
    if app
        .shell
        .worker_bus
        .sort
        .tx
        .send(SortMetadataRequest {
            request_id,
            route,
            paths,
            mode,
        })
        .is_err()
    {
        app.take_sort_request_tab(request_id);
        if let Some(tab) = app.shell.tabs.get_mut(index) {
            tab.result_state.clear_sort_request_state();
            tab.query_state.sort_failed = true;
            tab.notice = SORT_UNAVAILABLE.into();
        }
        return false;
    }
    // Background completion must not borrow the active tab's pending sort slot.
    let tab = app.shell.tabs.get_mut(index).expect("live background tab");
    tab.result_state.pending_sort_request_id = Some(request_id);
    tab.result_state.sort_in_progress = true;
    tab.result_state.pending_sorted_total_match_count = pending_total_match_count;
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ResultSortApplyOutcome {
    Applied,
    Pending,
    Failed,
}

pub(super) fn apply_result_sort(
    app: &mut FlistWalkerApp,
    keep_scroll_position: bool,
) -> ResultSortApplyOutcome {
    if app.shell.runtime.result_sort_mode == ResultSortMode::Score
        && !app.shell.runtime.base_results_are_score_ranked
    {
        // AllMatches may have removed Score's best candidates before applying limit.
        // Sorting that subset cannot restore them; rebuild from current entries.
        app.clear_active_sort_request();
        app.update_results();
        return ResultSortApplyOutcome::Pending;
    }
    if app.shell.runtime.result_sort_scope == super::ResultSortScope::AllMatches
        && app.shell.runtime.result_sort_mode != ResultSortMode::Score
    {
        app.clear_active_sort_request();
        app.enqueue_search_request();
        return ResultSortApplyOutcome::Pending;
    }
    if app.shell.runtime.base_results.is_empty() {
        app.clear_active_sort_request();
        apply_results_with_selection_policy(app, Vec::new(), keep_scroll_position, false);
        return ResultSortApplyOutcome::Applied;
    }
    if !app.shell.runtime.result_sort_mode.uses_metadata() {
        let sorted = app.build_sorted_results(app.shell.runtime.result_sort_mode);
        app.clear_active_sort_request();
        apply_results_with_selection_policy(app, sorted, keep_scroll_position, false);
        return ResultSortApplyOutcome::Applied;
    }

    let missing_paths = app
        .shell
        .runtime
        .base_results
        .iter()
        .filter(|(path, _)| !app.shell.cache.sort_metadata.contains(path))
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    if missing_paths.is_empty() {
        let sorted = app.build_sorted_results(app.shell.runtime.result_sort_mode);
        app.clear_active_sort_request();
        apply_results_with_selection_policy(app, sorted, keep_scroll_position, false);
        return ResultSortApplyOutcome::Applied;
    }

    if request_sort_metadata(app, app.shell.runtime.result_sort_mode, missing_paths) {
        ResultSortApplyOutcome::Pending
    } else {
        ResultSortApplyOutcome::Failed
    }
}

fn apply_changed_sort(app: &mut FlistWalkerApp, pending_search: bool) {
    if pending_search {
        // Preserve a pending query change while replacing its sort request identity.
        app.update_results();
        if app.shell.search.in_progress() {
            return;
        }
        // Empty-query Shown results are rebuilt without a worker response.
    }
    let _ = apply_result_sort(app, false);
}

pub(super) fn set_result_sort_mode(app: &mut FlistWalkerApp, mode: ResultSortMode) {
    if app.shell.runtime.result_sort_mode == mode {
        return;
    }
    app.shell.tabs.mark_active_tab_meaningfully_engaged();
    let pending_search = app.shell.search.in_progress();
    app.shell.search.clear_active_request_state();
    app.clear_active_sort_request();
    app.shell.runtime.result_sort_mode = mode;
    apply_changed_sort(app, pending_search);
}

pub(super) fn set_result_sort_scope(app: &mut FlistWalkerApp, scope: super::ResultSortScope) {
    if app.shell.runtime.result_sort_scope == scope {
        return;
    }
    app.shell.tabs.mark_active_tab_meaningfully_engaged();
    let pending_search = app.shell.search.in_progress();
    app.shell.search.clear_active_request_state();
    app.clear_active_sort_request();
    app.shell.runtime.result_sort_scope = scope;
    apply_changed_sort(app, pending_search);
}

pub(super) fn apply_background_preview_response(
    app: &mut FlistWalkerApp,
    response: PreviewResponse,
) {
    let Some(tab_id) = app.take_preview_request_tab(response.request_id) else {
        return;
    };
    let Some(tab_index) = app.find_tab_index_by_id(tab_id) else {
        return;
    };
    if tab_index == app.shell.tabs.active_tab_index() {
        return;
    }
    if app
        .shell
        .tabs
        .get(tab_index)
        .is_none_or(|tab| tab.pending_preview_request_id != Some(response.request_id))
    {
        return;
    }
    if response.canceled {
        if let Some(tab) = app.shell.tabs.get_mut(tab_index) {
            tab.clear_preview_request_state();
            tab.result_state.committed.preview.clear();
            tab.mark_preview_reload_pending();
        }
        return;
    }
    if response.document.is_none() && response.page_error.is_none() {
        app.cache_preview(response.path.clone(), response.preview.clone());
    }
    if let Some(tab) = app.shell.tabs.get_mut(tab_index) {
        tab.clear_preview_request_state();
        let current_path = if tab.result_state.results_compacted {
            tab.result_state.committed.current_row.and_then(|row| {
                tab.result_state
                    .committed
                    .base_results
                    .get(row)
                    .map(|(path, _)| path)
            })
        } else {
            tab.result_state.committed.current_row.and_then(|row| {
                tab.result_state
                    .committed
                    .results
                    .get(row)
                    .map(|(path, _)| path)
            })
        };
        if current_path.is_some_and(|current_path| *current_path == response.path) {
            if let Some(document) = response.document {
                if !tab
                    .result_state
                    .committed
                    .preview_document
                    .as_ref()
                    .is_some_and(|current| std::sync::Arc::ptr_eq(current, &document))
                {
                    tab.result_state.committed.preview.clear();
                    if !response.is_more {
                        tab.result_state.committed.preview_display_id = response.request_id;
                    }
                    tab.result_state.committed.preview_document = Some(document);
                    tab.result_state.committed.preview_page_error = None;
                }
            } else if let Some(error) = response.page_error {
                if !response.is_more {
                    tab.result_state.committed.preview =
                        super::paged_preview_flow::initial_preview_error_text(
                            &response.preview,
                            error,
                        );
                    tab.result_state.committed.preview_document = None;
                }
                tab.result_state.committed.preview_page_error = Some(error);
            } else {
                tab.result_state.committed.preview = response.preview;
                tab.result_state.committed.preview_document = None;
                tab.result_state.committed.preview_page_error = None;
            }
        }
    }
}

pub(super) fn apply_active_preview_response(
    app: &mut FlistWalkerApp,
    response: &PreviewResponse,
) -> bool {
    if Some(response.request_id) != app.shell.worker_bus.preview.pending_request_id {
        return false;
    }
    #[cfg(test)]
    app.shell.indexing.perf_aux_delivered(
        "preview",
        response.request_id,
        app.current_tab_id().unwrap_or_default(),
        app.shell.indexing.kind_resolution_epoch,
        Some(&response.path),
        !response.canceled
            && response.page_error.is_none()
            && (response.document.is_some() || !response.preview.is_empty())
            && app
                .shell
                .runtime
                .current_row
                .and_then(|row| app.shell.runtime.results.get(row))
                .is_some_and(|(path, _)| path == &response.path),
    );
    app.take_preview_request_tab(response.request_id);
    app.shell.worker_bus.preview.clear_request();
    if response.canceled {
        let keep_document = app.preview_view_matches_current(&response.path)
            && app.paged_preview_for_current().is_some();
        if response.is_more {
            if keep_document {
                // Keep display identity and any coalesced index revalidation.
                app.settle_text_preview();
            } else {
                app.clear_paged_preview();
            }
            return true;
        }
        if keep_document {
            // The tab can return before its canceled revalidation is delivered.
            // Retry against the committed document instead of reloading page one.
            app.refresh_preview_for_current();
        } else {
            app.shell.runtime.clear_preview();
            app.request_preview_for_current();
        }
        return true;
    }
    if response.document.is_some() || response.page_error.is_some() {
        app.apply_paged_preview_response(response);
        return true;
    }
    app.settle_text_preview();
    app.cache_preview(response.path.clone(), response.preview.clone());
    if let Some(row) = app.shell.runtime.current_row {
        if let Some((current_path, _)) = app.shell.runtime.results.get(row) {
            if *current_path == response.path {
                app.shell.runtime.set_preview(response.preview.clone());
            }
        }
    }
    true
}

pub(super) fn apply_background_sort_response(
    app: &mut FlistWalkerApp,
    response: SortMetadataResponse,
) {
    let snapshot = sort_snapshot(app, &response);
    let Some(tab_id) = app.take_sort_request_tab(response.request_id) else {
        return;
    };
    let Some(tab_index) = app.find_tab_index_by_id(tab_id) else {
        return;
    };
    if tab_index == app.shell.tabs.active_tab_index() {
        return;
    }
    let sort_metadata = snapshot
        .as_ref()
        .unwrap_or(app.shell.cache.sort_metadata.get_map());
    let Some(tab) = app.shell.tabs.get_mut(tab_index) else {
        return;
    };
    if Some(response.request_id) != tab.result_state.pending_sort_request_id {
        return;
    }
    let pending_total_match_count = tab.result_state.pending_sorted_total_match_count.take();
    tab.result_state.clear_sort_request_state();
    if response.mode == tab.result_state.result_sort_mode {
        tab.query_state.sort_failed = false;
        let previous_path = selected_tab_path(tab)
            .cloned()
            .or_else(|| tab.result_state.evicted_selected_path.clone());
        tab.result_state.committed.results = FlistWalkerApp::build_sorted_results_from(
            &tab.result_state.committed.base_results,
            tab.result_state.result_sort_mode,
            sort_metadata,
        );
        let total_match_count = pending_total_match_count
            .unwrap_or(tab.result_state.committed.total_match_count)
            .max(tab.result_state.committed.results.len());
        tab.result_state.committed.total_match_count = total_match_count;
        tab.result_state.results_compacted = false;
        restore_tab_result_selection(tab, false);
        let preview_invalidated =
            invalidate_background_preview_if_selection_changed(tab, previous_path.as_ref());
        FlistWalkerApp::trim_inactive_tab_preview(tab);
        if preview_invalidated {
            app.shell
                .tabs
                .clear_preview_response_routing_for_tab(tab_id);
        }
    }
}

pub(super) fn apply_active_sort_response(
    app: &mut FlistWalkerApp,
    response: &SortMetadataResponse,
) -> bool {
    if Some(response.request_id) != app.shell.worker_bus.sort.pending_request_id {
        return false;
    }
    #[cfg(test)]
    app.shell.indexing.perf_aux_delivered(
        "sort",
        response.request_id,
        app.current_tab_id().unwrap_or_default(),
        app.shell.indexing.kind_resolution_epoch,
        None,
        response.mode == app.shell.runtime.result_sort_mode && !response.entries.is_empty(),
    );
    let pending_total_match_count = app.shell.worker_bus.sort.pending_total_match_count.take();
    let snapshot = sort_snapshot(app, response);
    app.clear_active_sort_request();
    if response.mode == app.shell.runtime.result_sort_mode {
        let restoring = app.shell.runtime.evicted_selected_path.is_some();
        let sorted = FlistWalkerApp::build_sorted_results_from(
            &app.shell.runtime.base_results,
            response.mode,
            snapshot
                .as_ref()
                .unwrap_or(app.shell.cache.sort_metadata.get_map()),
        );
        apply_results_with_selection_policy(app, sorted, restoring, false);
        clear_unrestored_evicted_selection(app);
        let total_match_count = pending_total_match_count
            .unwrap_or(app.shell.runtime.total_match_count)
            .max(app.shell.runtime.results.len());
        app.shell.runtime.set_total_match_count(total_match_count);
    } else {
        app.refresh_status_line();
    }
    true
}

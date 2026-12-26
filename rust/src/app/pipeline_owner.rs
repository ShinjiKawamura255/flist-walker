use super::{result_reducer, AppTabState, FlistWalkerApp, ResultSortMode, SearchRequest};
use crate::app::search_coordinator::SearchResponseRoute;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;

pub(super) struct PipelineOwner<'a> {
    app: &'a mut FlistWalkerApp,
}

impl<'a> PipelineOwner<'a> {
    pub(super) fn new(app: &'a mut FlistWalkerApp) -> Self {
        Self { app }
    }

    pub(super) fn apply_results_with_selection_policy(
        &mut self,
        results: Vec<(PathBuf, f64)>,
        keep_scroll_position: bool,
        preserve_selected_path: bool,
    ) {
        result_reducer::apply_results_with_selection_policy(
            self.app,
            results,
            keep_scroll_position,
            preserve_selected_path,
        );
    }

    pub(super) fn enqueue_search_request(&mut self) {
        self.enqueue_search_with_prefix(None);
    }

    pub(super) fn enqueue_search_with_prefix(
        &mut self,
        prefix: Option<Arc<crate::search::RankedPrefix>>,
    ) {
        if self.app.request_assembly_for_search() {
            return;
        }
        // The current query is retained in runtime; preparation completion
        // submits it with the authoritative candidate snapshot exactly once.
        if self.app.active_entry_filter_pending() {
            return;
        }
        // Finished can precede the last batch or return of a lent prefix.
        // The terminal publisher will dispatch the latest query once the
        // live membership is installed. runtime.entries is still last-good.
        if self.app.shell.indexing.pending_finish.is_some()
            && self.app.shell.indexing.build.live_results_only
            && !self.app.collecting_filelist_only()
        {
            self.app.shell.search.clear_active_request_state();
            self.app.clear_active_sort_request();
            self.app.shell.indexing.search_resume_pending = true;
            return;
        }
        let mut live_entries = None;
        let index = &self.app.shell.indexing;
        let runtime = &self.app.shell.runtime;
        let filtered = !runtime.include_files
            || !runtime.include_dirs
            || (self.app.shell.ui.ignore_list_enabled && !runtime.ignore_list_terms.is_empty());
        // An explicit edit must include arrivals since the previous search,
        // independently of the timer used for automatic refresh.
        let live = index.in_progress
            && !self.app.collecting_filelist_only()
            && index.build.live_len() != 0
            && super::result_policy::needs_search_worker(
                &runtime.query_state.query,
                runtime.result_sort_mode,
                runtime.result_sort_scope,
            );
        // A provisional array can outlive its build. Reuse only the one
        // published by this build under the current policy, with no new matches.
        let provisional = live
            && !index.build.live_results_only
            && runtime.provisional_entries
            && self.app.incremental_entry_filter_current()
            && index.build.filtered_len() == runtime.entries.len()
            && index
                .build
                .provisional
                .as_ref()
                .is_some_and(|owner| owner.as_ptr() == Arc::as_ptr(&runtime.entries));
        if live && !provisional {
            if filtered && !self.app.incremental_entry_filter_current() {
                self.app.request_active_entry_filter(false);
                return;
            }
            let build = &mut self.app.shell.indexing.build;
            live_entries = if filtered {
                build.lend_filtered_entries()
            } else {
                build.lend_search_entries()
            };
            if live_entries.is_none() {
                self.app.retry_live_search_after_cancel();
                return;
            }
        }
        use super::worker::protocol::FileListPageWork;
        let filelist = if !live {
            prefix.map(FileListPageWork::Resume)
        } else if filtered
            && live_entries.is_some()
            && self.app.shell.indexing.build.accepted_filelist.is_some()
            && runtime.limit <= 1024
            && runtime.result_sort_mode == super::ResultSortMode::Score
        {
            // EOF may beat the GUI to a loan. The first search then
            // already covers the entire accepted array.
            Some(FileListPageWork::Capture(Default::default()))
        } else {
            None
        };
        self.start_search(live, live_entries, filelist);
    }

    pub(super) fn search_assembled_prefix(&mut self, entries: Arc<Vec<super::Entry>>) {
        let capture = super::worker::protocol::FileListPageWork::Capture(Default::default());
        self.start_search(true, Some(entries), Some(capture));
    }

    fn start_search(
        &mut self,
        live: bool,
        live_entries: Option<Arc<Vec<super::Entry>>>,
        filelist: Option<super::worker::protocol::FileListPageWork>,
    ) {
        if let Some(entries) = &live_entries {
            let index = &mut self.app.shell.indexing;
            index.build.live_results_only = true;
            index.last_search_snapshot_len = entries.len();
            index.last_incremental_results_refresh = std::time::Instant::now();
            index.search_resume_pending = false;
            index.search_rerun_pending = false;
        }
        self.app.shell.runtime.query_state.search_error = None;
        self.app.commit_query_history_if_needed(false);
        let current_tab_id = self.app.current_tab_id();
        let (request_id, cancel) = self.app.shell.search.begin_active_request(current_tab_id);
        self.app.refresh_status_line();

        let req = self.build_active_search_request(request_id, cancel, live_entries, filelist);
        self.app.shell.indexing.build.live_score = if live {
            result_reducer::LiveScorePage::requested(self.app, &req)
        } else {
            None
        };
        #[cfg(test)]
        self.app.shell.search.observe_perf_dispatch(
            request_id,
            req.entries.len(),
            &req.cancel,
            &req.query,
        );
        #[cfg(test)]
        if self.app.shell.indexing.perf_observe_aux {
            self.app.shell.indexing.perf_search_bindings.push(
                super::index_coordinator::SearchDispatchBinding {
                    request_id,
                    tab_id: current_tab_id.unwrap_or_default(),
                    root: req.root.clone(),
                    query: req.query.clone(),
                    candidates: req.entries.len(),
                    candidate_ptr: Arc::as_ptr(&req.entries) as usize,
                    sort_mode: req.sort_mode,
                    sort_scope: req.sort_scope,
                    epoch: self.app.shell.indexing.kind_resolution_epoch,
                    at: std::time::Instant::now(),
                },
            );
        }
        #[cfg(test)]
        if req.sort_scope == super::ResultSortScope::AllMatches
            && req.sort_mode != super::ResultSortMode::Score
        {
            self.app.shell.indexing.perf_aux_dispatch(
                "search-sort",
                request_id,
                current_tab_id.unwrap_or_default(),
                self.app.shell.indexing.kind_resolution_epoch,
                None,
                req.entries.len(),
            );
        }
        if self.app.shell.search.worker_unavailable() || self.app.shell.search.tx.send(req).is_err()
        {
            self.poll_search_response();
            self.fail_search_worker();
        }
    }

    fn fail_search_worker(&mut self) {
        let active_pending = self.app.shell.search.in_progress()
            || self.app.shell.search.pending_request_id().is_some();
        self.app.shell.search.mark_worker_unavailable();
        if active_pending {
            self.app.shell.runtime.query_state.search_error = Some((
                self.app.shell.runtime.query_state.query.clone(),
                "Search worker is unavailable".into(),
            ));
            self.app.set_notice("Search worker is unavailable");
        }
        let active_index = self.app.shell.tabs.active_tab_index();
        for (index, tab) in self.app.shell.tabs.iter_mut().enumerate() {
            if index != active_index && (tab.search_in_progress || tab.pending_request_id.is_some())
            {
                tab.query_state.search_error = Some((
                    tab.query_state.query.clone(),
                    "Search worker is unavailable".into(),
                ));
                tab.notice = "Search worker is unavailable".into();
            }
            // Clear the active tab's saved state too: it may contain an older
            // request snapshot and must not resurrect it during a later swap.
            tab.clear_search_request_state();
        }
        self.app.refresh_status_line();
    }

    pub(super) fn poll_search_response(&mut self) {
        if self.app.shell.search.worker_unavailable() {
            return;
        }
        loop {
            let response = match self.app.shell.search.rx.try_recv() {
                Ok(response) => response,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.fail_search_worker();
                    break;
                }
            };
            #[cfg(test)]
            if self.app.shell.indexing.perf_observe_aux {
                if let Some(binding) = self
                    .app
                    .shell
                    .indexing
                    .perf_search_bindings
                    .iter()
                    .find(|b| b.request_id == response.request_id)
                {
                    let epoch = binding.epoch;
                    let tab = self.app.current_tab_id().unwrap_or_default();
                    let successful = response.sort_mode == self.app.shell.runtime.result_sort_mode
                        && response.sort_scope == self.app.shell.runtime.result_sort_scope
                        && self.app.shell.indexing.perf_search_sort_owned(
                            &response,
                            super::index_coordinator::PerfSearchSortIdentity {
                                tab,
                                epoch,
                                root: &self.app.shell.runtime.root,
                                query: &self.app.shell.runtime.query_state.query,
                            },
                        );
                    self.app.shell.indexing.perf_aux_delivered(
                        "search-sort",
                        response.request_id,
                        tab,
                        epoch,
                        None,
                        successful,
                    );
                    if let Some(o) =
                        self.app.shell.indexing.perf_aux.iter_mut().find(|o| {
                            o.flow == "search-sort" && o.request_id == response.request_id
                        })
                    {
                        o.received_kind_epoch = Some(self.app.shell.indexing.kind_resolution_epoch);
                    }
                }
            }
            let route = self.app.shell.search.route_response(response.request_id);
            #[cfg(test)]
            if let Some(o) = self
                .app
                .shell
                .indexing
                .perf_aux
                .iter_mut()
                .find(|o| o.flow == "search-sort" && o.request_id == response.request_id)
            {
                o.route = Some(match &route {
                    SearchResponseRoute::Active => "Active",
                    SearchResponseRoute::Background(_) => "Background",
                    SearchResponseRoute::Stale => "Stale",
                });
            }
            match route {
                SearchResponseRoute::Active => {
                    result_reducer::apply_active_search_response(self.app, response);
                }
                SearchResponseRoute::Background(tab_id) => {
                    // A refresh may install empty-query results without a
                    // successor search to supersede the old worker route.
                    let pending = self
                        .app
                        .shell
                        .tabs
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .and_then(|tab| tab.pending_request_id);
                    if pending == Some(response.request_id) {
                        self.app.apply_background_search_response(tab_id, response);
                    }
                }
                SearchResponseRoute::Stale => continue,
            }
        }
    }

    pub(super) fn update_results(&mut self) {
        if self.app.shell.runtime.query_state.query.trim().is_empty() {
            self.app.shell.search.clear_active_request_state();
            if self.app.try_publish_live_empty_query_results(false) {
                return;
            }
        }
        if self.app.active_entry_filter_pending() {
            return;
        }
        let needs_search_worker = super::result_policy::needs_search_worker(
            &self.app.shell.runtime.query_state.query,
            self.app.shell.runtime.result_sort_mode,
            self.app.shell.runtime.result_sort_scope,
        );
        if !needs_search_worker {
            self.app.shell.search.clear_active_request_state();
            let results = self
                .app
                .shell
                .runtime
                .entries
                .iter()
                .take(self.app.shell.runtime.limit)
                .map(|entry| (entry.path.to_path_buf(), 0.0))
                .collect();
            let count = self.app.shell.runtime.entries.len();
            self.app.shell.runtime.set_total_match_count(count);
            self.app.replace_results_snapshot(results, false);
            return;
        }
        self.enqueue_search_request();
    }

    pub(super) fn apply_entry_filters(&mut self, keep_scroll_position: bool) {
        self.app.request_active_entry_filter(keep_scroll_position);
    }

    pub(super) fn apply_incremental_empty_query_results(&mut self) {
        if self.app.try_publish_live_empty_query_results(true) {
            return;
        }
        if self.app.active_entry_filter_pending() {
            return;
        }
        if self.app.shell.indexing.in_progress
            && self.app.shell.runtime.result_sort_mode != ResultSortMode::Score
        {
            // A preserve-sort refresh keeps the sorted last-good snapshot visible.
            // The terminal snapshot is installed only when its selected sort can
            // be applied synchronously or handed to the bounded sort worker.
            return;
        }
        self.app.request_active_entry_filter(true);
    }

    pub(super) fn maybe_refresh_incremental_search(&mut self) {
        if self.app.active_entry_filter_pending() {
            return;
        }
        if self.app.shell.runtime.query_state.query.trim().is_empty() {
            return;
        }

        if self.app.shell.indexing.search_resume_pending {
            if self.app.shell.search.in_progress() {
                self.app.shell.indexing.search_rerun_pending = true;
                return;
            }
            if self.app.resuming_filelist_search() && self.app.shell.indexing.build.live_len() != 0
            {
                // Reuse the edit path. It lends the raw or filtered prefix
                // and schedules preparation if membership is no longer valid.
                self.enqueue_search_request();
            } else {
                self.app.request_active_entry_filter(true);
            }
            return;
        }

        if self.app.should_refresh_incremental_search() {
            if self.app.shell.search.in_progress() {
                self.app.shell.indexing.search_rerun_pending = true;
                return;
            }
            if self.app.shell.indexing.build.live_results_only {
                self.enqueue_search_request();
            } else {
                self.app.request_active_entry_filter(true);
            }
        }
    }

    fn build_search_request_for_tab(
        tab: &AppTabState,
        request_id: u64,
        limit: usize,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> SearchRequest {
        SearchRequest {
            request_id,
            background: true,
            filelist: None,
            query: tab.query_state.query.clone(),
            entries: Arc::clone(&tab.result_state.committed.entries),
            limit,
            use_regex: tab.use_regex,
            ignore_case: tab.ignore_case,
            root: tab.root.clone(),
            prefer_relative: FlistWalkerApp::prefer_relative_display_for(
                &tab.index_state.build.index.source,
            ),
            sort_mode: tab.result_state.result_sort_mode,
            sort_scope: tab.result_state.result_sort_scope,
            cancel,
        }
    }

    fn build_active_search_request(
        &self,
        request_id: u64,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        live_entries: Option<Arc<Vec<super::Entry>>>,
        filelist: Option<super::worker::protocol::FileListPageWork>,
    ) -> SearchRequest {
        SearchRequest {
            request_id,
            background: false,
            filelist,
            query: self.app.shell.runtime.query_state.query.clone(),
            entries: live_entries.unwrap_or_else(|| Arc::clone(&self.app.shell.runtime.entries)),
            limit: self.app.shell.runtime.limit,
            use_regex: self.app.shell.runtime.use_regex,
            ignore_case: self.app.shell.runtime.ignore_case,
            root: self.app.shell.runtime.root.clone(),
            prefer_relative: self.app.prefer_relative_display(),
            sort_mode: self.app.shell.runtime.result_sort_mode,
            sort_scope: self.app.shell.runtime.result_sort_scope,
            cancel,
        }
    }

    pub(super) fn enqueue_search_request_for_tab_index(&mut self, tab_index: usize) {
        let limit = self.app.shell.runtime.limit;
        let req = {
            let shell = &mut self.app.shell;
            let (tabs, search) = (&mut shell.tabs, &mut shell.search);
            let Some(tab) = tabs.get_mut(tab_index) else {
                return;
            };
            let (request_id, cancel) = search.begin_tab_request(tab);
            tab.query_state.search_error = None;
            Self::build_search_request_for_tab(tab, request_id, limit, cancel)
        };
        if self.app.shell.search.worker_unavailable() || self.app.shell.search.tx.send(req).is_err()
        {
            self.poll_search_response();
            self.fail_search_worker();
        }
    }
}

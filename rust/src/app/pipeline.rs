use super::{
    result_reducer, BackgroundIndexState, Entry, FlistWalkerApp, IndexCoordinator, IndexEntry,
    IndexRequest, IndexResponse, IndexSource, PendingActiveIndexFinish, PipelineOwner,
    ResultSortMode,
};
use crate::app::index_coordinator::IndexResponseRoute;
use crate::app::index_response_arbitration::FrameMailboxArbitrator;
use crate::app::index_response_effects::{
    IndexFrameCompletionEffect, IndexResponseApplicationOwner, IndexResponseLoopControl,
    RoutedIndexResponse,
};
use crate::app::tab_state::TabResourceTransition;
use crate::app::tabs::BackgroundIndexResponseEffect;
use crate::path_utils::path_key;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const MAX_PENDING_INDEX_ENTRIES: usize = 32_768;

impl super::PendingBackgroundIndexFinalize {
    // Keep the filter that selected these rows, including the owner tab's case setting.
    pub(super) fn filelist_input(
        &self,
        entries: crate::indexer::WalkSnapshot,
    ) -> super::FileListInput {
        super::FileListInput::Paths {
            entries,
            ignore_terms: self
                .ignore_list_enabled
                .then(|| Arc::clone(&self.ignore_terms_source)),
            ignore_case: self.ignore_case,
        }
    }
}

impl FlistWalkerApp {
    fn pipeline_owner(&mut self) -> PipelineOwner<'_> {
        PipelineOwner::new(self)
    }

    fn cancel_stale_pending_after_index_for_active_root(&mut self) {
        let current_tab_id = self.current_tab_id().unwrap_or_default();
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .is_some_and(|pending| {
                pending.tab_id == current_tab_id
                    && path_key(&pending.root) != path_key(&self.shell.runtime.root)
            })
        {
            self.shell.features.filelist.workflow.pending_after_index = None;
            self.set_notice("Deferred Create File List canceled because root changed");
        }
    }

    fn reset_active_index_refresh_state(&mut self, creation_only: bool) {
        debug_assert_eq!(self.shell.indexing.build.index.entries.capacity(), 0);
        if !creation_only {
            self.shell.indexing.build.index.source = IndexSource::None;
            self.clear_preview_cache();
            self.clear_highlight_cache();
        }
        debug_assert_eq!(
            self.shell
                .indexing
                .build
                .entry_kind_cache
                .entries
                .capacity(),
            0
        );
        debug_assert_eq!(
            self.shell.indexing.build.resolved_kind_updates.capacity(),
            0
        );
        debug_assert_eq!(
            self.shell
                .indexing
                .build
                .incremental_filtered_entries
                .capacity(),
            0
        );
        debug_assert_eq!(self.shell.indexing.build.pending_entries.capacity(), 0);
        self.shell.indexing.pending_entries_request_id = None;
        debug_assert!(self.shell.indexing.pending_finish.is_none());
        if !creation_only {
            debug_assert_eq!(self.shell.indexing.build.pending_kind_paths.capacity(), 0);
            debug_assert_eq!(
                self.shell.indexing.build.pending_kind_paths_set.capacity(),
                0
            );
            debug_assert_eq!(self.shell.indexing.build.in_flight_kind_paths.capacity(), 0);
        }
        self.reset_kind_resolution_state();
        if !creation_only || !self.shell.indexing.committed_snapshot_present() {
            self.shell.worker_bus.preview.pending_request_id = None;
            self.shell.worker_bus.preview.in_progress = false;
        }
        self.shell.indexing.last_incremental_results_refresh = Instant::now();
        self.shell.indexing.last_search_snapshot_len = 0;
    }

    fn prepare_active_index_refresh_request(&mut self, request_id: u64, creation_only: bool) {
        // A dedicated walk owns only the scratch build. The committed
        // catalog and its in-flight search still belong to the current tab.
        self.shell.indexing.build.creation_only = creation_only;
        if !creation_only {
            if let Some(snapshot) = self.shell.runtime.snapshot_freshness_mut() {
                snapshot.reusable_walker_follow_links = None;
            }
            self.shell.search.clear_active_request_state();
        }
        let query_non_empty = !self.shell.runtime.query_state.query.trim().is_empty();
        self.shell
            .indexing
            .begin_active_refresh(request_id, !creation_only && query_non_empty);
        self.shell.indexing.refresh_after_pending_finish = None;
        self.shell.indexing.root_after_pending_finish = None;
        self.reset_active_index_refresh_state(creation_only);
    }

    pub(super) fn request_index_refresh(&mut self) {
        self.request_index_refresh_with_mode(super::PendingIndexRefreshMode::Normal);
    }

    // Called only for the idle index generation that owned the maintenance
    // reply. Keep search, sort, preview and kind resolution on that generation.
    pub(super) fn reload_filelist_in_background(&mut self) {
        let Some(tab_id) = self.current_tab_id() else {
            return;
        };
        let runtime = &self.shell.runtime;
        let snapshot_filter = !self.active_preset_owns_kind();
        let indexing = &mut self.shell.indexing;
        debug_assert!(indexing.pending_request_id.is_none());
        debug_assert!(indexing.build.index.entries.is_empty());
        // Never replace the previous list with a Walker if it disappears.
        let request_id = indexing.allocate_index_request(Some(tab_id), true, snapshot_filter);
        indexing.begin_active_refresh(request_id, false);
        indexing.build.enabling_filelist = false;
        indexing.build.filelist_reload = true;
        indexing
            .background_states
            .insert(request_id, BackgroundIndexState::default());
        let req = IndexRequest {
            request_id,
            tab_id,
            root: runtime.root.clone(),
            use_filelist: true,
            include_files: runtime.include_files,
            include_dirs: runtime.include_dirs,
            max_depth: runtime.max_depth,
            follow_links: runtime.follow_links,
            complete_walker_snapshot: false,
        };
        self.enqueue_index_request(req);
        self.dispatch_index_queue();
        self.refresh_status_line();
    }

    // Both explicit Refresh Index buttons keep sort and selection but read
    // the current root rules, just like the Index menu. A completed list
    // write alone must not change the filter policy.
    pub(super) fn refresh_changed_filelist(&mut self) {
        self.mark_ignore_rules_for_reload();
        self.reload_written_filelist();
    }

    pub(super) fn reload_written_filelist(&mut self) {
        if self.shell.runtime.query_state.pending_query_row.is_none() {
            self.shell.runtime.evicted_selected_path = self
                .shell
                .runtime
                .current_row
                .and_then(|row| self.shell.runtime.results.get(row))
                .map(|(path, _)| path.clone());
        }
        self.restart_current_index_with_mode(super::PendingIndexRefreshMode::PreserveSort);
    }

    fn request_index_refresh_preserving_sort(&mut self) {
        self.request_index_refresh_with_mode(super::PendingIndexRefreshMode::PreserveSort);
    }

    pub(super) fn resume_index_refresh(&mut self, mode: super::PendingIndexRefreshMode) {
        match mode {
            super::PendingIndexRefreshMode::Normal
            | super::PendingIndexRefreshMode::EnableFileList => {
                self.request_index_refresh_with_mode(mode)
            }
            super::PendingIndexRefreshMode::PreserveSort => {
                self.request_index_refresh_preserving_sort()
            }
            super::PendingIndexRefreshMode::CreateFileListWalker => {
                self.request_create_filelist_walker_refresh()
            }
        }
    }

    fn remember_pending_index_refresh(&mut self, mode: super::PendingIndexRefreshMode) {
        if matches!(mode, super::PendingIndexRefreshMode::PreserveSort)
            && self
                .shell
                .indexing
                .refresh_after_pending_finish
                .is_some_and(|pending| {
                    !matches!(pending, super::PendingIndexRefreshMode::PreserveSort)
                })
        {
            return;
        }
        self.shell.indexing.refresh_after_pending_finish = Some(mode);
    }

    pub(super) fn guard_interrupted_results(&mut self) {
        if self.shell.search.in_progress()
            || self.shell.search.pending_request_id().is_some()
            || self.shell.worker_bus.sort.in_progress
            || self.active_entry_filter_pending()
            || self.shell.indexing.deferred_index_search()
        {
            self.shell.runtime.query_state.activation_index_floor =
                self.shell.indexing.next_request_id;
        }
    }

    pub(super) fn guard_interrupted_tab_results(&mut self, index: usize) {
        if index == self.shell.tabs.active_tab {
            self.guard_interrupted_results();
        } else if let Some(tab) = self.shell.tabs.get_mut(index) {
            if tab.search_in_progress
                || tab.pending_request_id.is_some()
                || tab.result_state.sort_in_progress
                || tab.index_state.build.active_filter.is_some()
                || tab.index_state.deferred_index_search()
            {
                tab.query_state.activation_index_floor = self.shell.indexing.next_request_id;
            }
        }
    }

    fn request_index_refresh_with_mode(&mut self, mode: super::PendingIndexRefreshMode) {
        self.guard_interrupted_results();
        if self
            .current_tab_id()
            .is_some_and(|tab| !self.shell.indexing.index_start_admitted(tab))
        {
            return;
        }
        debug_assert!(!matches!(
            mode,
            super::PendingIndexRefreshMode::CreateFileListWalker
        ));
        if self.shell.indexing.pending_finish.is_some() {
            self.remember_pending_index_refresh(mode);
            self.set_notice("Waiting for background tab resource reclamation");
            return;
        }
        if let Some(root) = self.shell.indexing.root_after_pending_finish.clone() {
            self.remember_pending_index_refresh(mode);
            self.apply_root_change_direct(root);
            return;
        }
        if !self.try_retire_active_index_build_resources() {
            self.remember_pending_index_refresh(mode);
            return;
        }
        self.ensure_entry_filters();
        self.clear_active_sort_request();
        self.clear_sort_metadata_cache();
        self.cancel_stale_pending_filelist_confirmations_for_active_root();
        self.cancel_stale_pending_after_index_for_active_root();
        let tab_id = self.current_tab_id();
        let snapshot_filter = self.shell.runtime.use_filelist && !self.active_preset_owns_kind();
        let request_id = self.shell.indexing.allocate_index_request(
            tab_id,
            self.requires_filelist(),
            snapshot_filter,
        );
        self.prepare_active_index_refresh_request(request_id, false);
        self.shell.indexing.build.enabling_filelist =
            matches!(mode, super::PendingIndexRefreshMode::EnableFileList);
        if !matches!(mode, super::PendingIndexRefreshMode::PreserveSort) {
            // Reset the old index epoch before reapplying retained results.
            // That can request a preview and start kind resolution in the new epoch.
            self.invalidate_result_sort(true);
        }
        self.refresh_status_line();

        let req = IndexRequest {
            request_id,
            tab_id: tab_id.unwrap_or_default(),
            root: self.shell.runtime.root.clone(),
            use_filelist: self.shell.runtime.use_filelist,
            include_files: self.shell.runtime.include_files,
            include_dirs: self.shell.runtime.include_dirs,
            max_depth: self.shell.runtime.max_depth,
            follow_links: self.shell.runtime.follow_links,
            complete_walker_snapshot: false,
        };
        self.enqueue_index_request(req);
        self.dispatch_index_queue();
    }

    // The dedicated walk is input to the writer, not a refresh of the
    // currently searchable FileList. A tab transition cancels its intent.
    pub(super) fn collecting_filelist_only(&self) -> bool {
        self.shell.indexing.build.creation_only
    }

    pub(super) fn request_create_filelist_walker_refresh(&mut self) {
        if self
            .current_tab_id()
            .is_some_and(|tab| !self.shell.indexing.index_start_admitted(tab))
        {
            self.shell.features.filelist.workflow.pending_after_index = None;
            self.set_notice("Create File List did not start. Retry when indexing is available");
            return;
        }
        if self.shell.indexing.pending_finish.is_some() {
            self.shell.indexing.refresh_after_pending_finish =
                Some(super::PendingIndexRefreshMode::CreateFileListWalker);
            self.set_notice("Waiting for background tab resource reclamation");
            return;
        }
        if let Some(root) = self.shell.indexing.root_after_pending_finish.clone() {
            self.shell.indexing.refresh_after_pending_finish =
                Some(super::PendingIndexRefreshMode::CreateFileListWalker);
            self.apply_root_change_direct(root);
            return;
        }
        if !self.try_retire_active_index_build_resources() {
            self.shell.indexing.refresh_after_pending_finish =
                Some(super::PendingIndexRefreshMode::CreateFileListWalker);
            return;
        }
        self.cancel_stale_pending_filelist_confirmations_for_active_root();
        self.cancel_stale_pending_after_index_for_active_root();
        let tab_id = self.current_tab_id();
        let request_id = self.shell.indexing.allocate_request_id(tab_id);
        if let Some(pending) = self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_mut()
        {
            if pending.tab_id == tab_id.unwrap_or_default()
                && path_key(&pending.root) == path_key(&self.shell.runtime.root)
            {
                pending.index_request_id = Some(request_id);
            }
        }
        self.prepare_active_index_refresh_request(request_id, true);
        self.refresh_status_line();

        let req = IndexRequest {
            request_id,
            tab_id: tab_id.unwrap_or_default(),
            root: self.shell.runtime.root.clone(),
            use_filelist: false,
            // Always write the complete tree without changing the search tab.
            include_files: true,
            include_dirs: true,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: self.shell.runtime.follow_links,
            complete_walker_snapshot: true,
        };
        self.enqueue_index_request(req);
        self.dispatch_index_queue();
    }

    pub(super) fn request_background_index_refresh_for_tab(&mut self, tab_index: usize) {
        self.request_background_index_refresh_for_tab_with_mode(
            tab_index,
            super::PendingIndexRefreshMode::Normal,
        );
    }

    fn request_background_index_refresh_for_tab_with_mode(
        &mut self,
        tab_index: usize,
        mode: super::PendingIndexRefreshMode,
    ) {
        let Some(tab_id) = self.shell.tabs.get(tab_index).map(|tab| tab.id) else {
            return;
        };
        if !self.shell.indexing.index_start_admitted(tab_id) {
            return;
        }
        let pending_root = self
            .shell
            .tabs
            .get(tab_index)
            .and_then(|tab| tab.index_state.root_after_pending_finish.clone());
        if let Some(root) = pending_root {
            if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                tab.index_state.refresh_after_pending_finish = Some(mode);
            }
            let root_matches = self
                .shell
                .tabs
                .get(tab_index)
                .is_some_and(|tab| path_key(&tab.root) == path_key(&root));
            if root_matches {
                if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                    tab.index_state.root_after_pending_finish = None;
                }
            } else if !self.try_retire_inactive_root_resources(tab_index, root) {
                return;
            }
        }
        if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
            if tab.index_state.pending_index_finish.is_some() {
                tab.index_state.refresh_after_pending_finish = Some(mode);
                tab.notice = "Waiting for background tab resource reclamation".to_string();
                return;
            }
        }
        if !self
            .shell
            .tabs
            .enforce_resource_budget(self.current_tab_id(), Some(tab_id))
        {
            if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                tab.index_state.refresh_after_pending_finish = Some(mode);
                tab.notice = "Waiting for background tab resource reclamation".to_string();
            }
            return;
        }
        self.guard_interrupted_tab_results(tab_index);
        if !self.try_retire_tab_index_build_resources(tab_index) {
            if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                tab.index_state.refresh_after_pending_finish = Some(mode);
            }
            return;
        }
        let shell = &mut self.shell;
        let (tabs, indexing) = (&mut shell.tabs, &mut shell.indexing);
        indexing.replace_warm_tab(Some(tab_id));
        let Some(tab) = tabs.get_mut(tab_index) else {
            return;
        };
        let request_id = indexing.allocate_index_request(
            Some(tab_id),
            tab.require_filelist
                && !matches!(mode, super::PendingIndexRefreshMode::CreateFileListWalker),
            tab.use_filelist
                && !tab.preset_filelist_kind
                && !matches!(mode, super::PendingIndexRefreshMode::CreateFileListWalker),
        );
        if matches!(mode, super::PendingIndexRefreshMode::CreateFileListWalker) {
            if let Some(pending) = shell
                .features
                .filelist
                .workflow
                .pending_after_index
                .as_mut()
            {
                if pending.tab_id == tab_id && path_key(&pending.root) == path_key(&tab.root) {
                    pending.index_request_id = Some(request_id);
                }
            }
        }
        tab.index_state.refresh_after_pending_finish = None;
        tab.index_state.root_after_pending_finish = None;
        if let Some(snapshot) = tab.result_state.committed.freshness.as_mut() {
            snapshot.reusable_walker_follow_links = None;
        }
        indexing.begin_background_refresh(tab, request_id, "Refreshing from created FileList");
        tab.index_state.build.enabling_filelist =
            matches!(mode, super::PendingIndexRefreshMode::EnableFileList);

        let req = IndexRequest {
            request_id,
            tab_id,
            root: tab.root.clone(),
            use_filelist: match mode {
                super::PendingIndexRefreshMode::Normal
                | super::PendingIndexRefreshMode::EnableFileList
                | super::PendingIndexRefreshMode::PreserveSort => tab.use_filelist,
                super::PendingIndexRefreshMode::CreateFileListWalker => false,
            },
            include_files: matches!(mode, super::PendingIndexRefreshMode::CreateFileListWalker)
                || tab.include_files,
            include_dirs: matches!(mode, super::PendingIndexRefreshMode::CreateFileListWalker)
                || tab.include_dirs,
            follow_links: tab.follow_links,
            max_depth: match mode {
                super::PendingIndexRefreshMode::Normal
                | super::PendingIndexRefreshMode::EnableFileList
                | super::PendingIndexRefreshMode::PreserveSort => tab.max_depth,
                super::PendingIndexRefreshMode::CreateFileListWalker => {
                    crate::indexer::MaxDepth::unlimited()
                }
            },
            complete_walker_snapshot: matches!(
                mode,
                super::PendingIndexRefreshMode::CreateFileListWalker
            ),
        };
        self.enqueue_index_request(req);
        self.dispatch_index_queue();
    }

    fn handle_index_worker_unavailable(&mut self) {
        let notice = "Index worker is unavailable".to_string();
        let active_request_id = self.shell.indexing.pending_request_id;
        {
            let shell = &mut self.shell;
            let (tabs, indexing, features) =
                (&mut shell.tabs, &mut shell.indexing, &mut shell.features);
            let affected_tab_ids: HashSet<u64> = indexing.request_tabs.values().copied().collect();

            features.filelist.workflow.pending_after_index = None;
            features
                .filelist
                .workflow
                .pending_index_completion_notices
                .clear();
            indexing.pending_queue.clear();
            indexing.inflight_requests.clear();

            indexing.clear_active_request_state();
            indexing.build_reclaim_pending = active_request_id.is_some();
            indexing.build_reclaim_request_id = active_request_id;
            indexing.apply_resource_transition(TabResourceTransition::Failure);

            for tab in tabs {
                if affected_tab_ids.contains(&tab.id)
                    || tab.index_state.pending_index_request_id.is_some()
                {
                    indexing.suspend_index_retry(tab.id);
                    tab.index_state.refresh_after_pending_finish = None;
                    tab.index_state.index_in_progress = false;
                    tab.index_state.build_reclaim_pending = true;
                    tab.index_state.build_reclaim_request_id =
                        tab.index_state.pending_index_request_id;
                    tab.index_state
                        .apply_resource_transition(TabResourceTransition::Failure);
                    tab.notice = notice.clone();
                }
            }
        }
        if self.shell.indexing.build_reclaim_pending {
            self.try_retire_active_index_build_resources();
        }
        let affected_tabs = self
            .shell
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| tab.index_state.build_reclaim_pending.then_some(index))
            .collect::<Vec<_>>();
        for tab_index in affected_tabs {
            self.try_retire_tab_index_build_resources(tab_index);
        }
        self.set_notice(notice.clone());
    }

    pub(super) fn request_filter_refresh(&mut self, preserve_sort: bool) {
        self.shell.runtime.query_state.activation_index_floor = self.shell.indexing.next_request_id;
        if preserve_sort {
            self.request_index_refresh_preserving_sort();
        } else {
            self.request_index_refresh();
        }
    }

    pub(super) fn maybe_reindex_from_filter_toggles(
        &mut self,
        use_filelist_changed: bool,
        files_changed: bool,
        dirs_changed: bool,
        ignore_list_changed: bool,
    ) {
        let source_or_kind_changed = use_filelist_changed || files_changed || dirs_changed;
        let user_changed_filter = source_or_kind_changed || ignore_list_changed;
        let mut reindex = user_changed_filter;
        // A preset can own a live, narrower scope even without a kind cache.
        let active = self.shell.tabs.active_tab_index();
        if source_or_kind_changed {
            if let Some(tab) = self.shell.tabs.get_mut(active) {
                tab.preset_filelist_kind = false;
            }
        }
        let cached = self.cached_filelist_filters_available();
        let settled_list = matches!(
            self.shell.indexing.build.index.source,
            IndexSource::FileList(_)
        ) && !self.shell.indexing.in_progress
            && self.shell.indexing.pending_finish.is_none();
        let restore_both = self.filelist_source_selected()
            && (use_filelist_changed || (settled_list && !cached))
            && (!self.shell.runtime.include_files || !self.shell.runtime.include_dirs)
            && !self
                .shell
                .tabs
                .get(active)
                .is_some_and(|tab| tab.preset_filelist_kind);
        if restore_both {
            self.shell.runtime.include_files = true;
            self.shell.runtime.include_dirs = true;
            reindex = true;
        }
        reindex |= self.ensure_entry_filters();
        if reindex {
            if user_changed_filter {
                self.shell.tabs.mark_active_tab_meaningfully_engaged();
            }
            if !use_filelist_changed
                && (restore_both || (cached && (files_changed || dirs_changed)))
            {
                // Reuse the complete snapshot; ordinary live checks of visible
                // paths must never change membership or force a new scan.
                self.sync_active_tab_state();
                self.mark_ui_state_dirty();
                self.apply_entry_filters(false);
            } else if use_filelist_changed && self.shell.runtime.use_filelist {
                self.shell.runtime.query_state.activation_index_floor =
                    self.shell.indexing.next_request_id;
                self.request_index_refresh_with_mode(
                    super::PendingIndexRefreshMode::EnableFileList,
                );
            } else {
                self.request_filter_refresh(ignore_list_changed && !source_or_kind_changed);
            }
        }
    }

    pub(super) fn check_inherited_ignore_list(&mut self) {
        let Some(tab_id) = self.current_tab_id() else {
            return;
        };
        if !self.shell.indexing.index_start_admitted(tab_id)
            || self.shell.indexing.pending_request_id.is_some()
        {
            return;
        }
        // Preserve the inherited catalog, preview and filter controls while
        // the normal isolated worker checks for changes. Only changed lists
        // proceed to Started and a replacement snapshot.
        let runtime = &self.shell.runtime;
        let request_id =
            self.shell
                .indexing
                .allocate_index_request(Some(tab_id), false, runtime.use_filelist);
        self.shell.indexing.begin_active_refresh(request_id, false);
        let req = IndexRequest {
            request_id,
            tab_id,
            root: runtime.root.clone(),
            use_filelist: runtime.use_filelist,
            include_files: runtime.include_files,
            include_dirs: runtime.include_dirs,
            max_depth: runtime.max_depth,
            follow_links: runtime.follow_links,
            complete_walker_snapshot: false,
        };
        self.enqueue_index_request_inner(req, true);
        self.dispatch_index_queue();
    }

    pub(super) fn enqueue_index_request(&mut self, req: IndexRequest) {
        self.enqueue_index_request_inner(req, false);
    }

    fn enqueue_index_request_inner(&mut self, req: IndexRequest, inherited: bool) {
        if !self.shell.indexing.index_start_admitted(req.tab_id) {
            return;
        }
        self.shell
            .features
            .filelist
            .workflow
            .pending_index_completion_notices
            .retain(|_, pending| pending.tab_id != req.tab_id);
        let active_tab_id = self.current_tab_id().unwrap_or_default();
        // Requests accepted by the worker channel remain physically queued or running until
        // their terminal response arrives. Keep them in coordinator accounting even after a
        // replacement becomes latest; otherwise later active-tab work can be accepted behind
        // an invisible FIFO backlog and appear not to start for seconds.
        let stale_queued = self
            .shell
            .indexing
            .pending_queue
            .iter()
            .filter_map(|queued| (queued.tab_id == req.tab_id).then_some(queued.request_id))
            .collect::<Vec<_>>();
        self.shell
            .indexing
            .pending_queue
            .retain(|queued| queued.tab_id != req.tab_id);
        for request_id in stale_queued {
            self.discard_filelist_index_completion_notice(request_id);
            self.shell.indexing.cleanup_request(request_id);
        }
        // Freeze the input with the request, including when a tab is demoted.
        if let Some(tab) = self.shell.tabs.iter().find(|t| t.id == req.tab_id) {
            let previous = if active_tab_id == req.tab_id {
                &self.shell.runtime.ignore_list_terms
            } else {
                &tab.ignore_rules
            };
            let reload = (tab.reload_ignore && !req.complete_walker_snapshot)
                || previous
                    .root
                    .as_ref()
                    .map_or(previous.is_empty(), |root| root != &req.root);
            if let Some(mailbox) = self
                .shell
                .indexing
                .response_mailboxes
                .lock()
                .ok()
                .and_then(|m| m.get(&req.request_id).cloned())
            {
                if active_tab_id == req.tab_id
                    && !self.shell.indexing.build.filelist_reload
                    && !self.collecting_filelist_only()
                    && !inherited
                    && self.shell.runtime.query_state.query.trim().is_empty()
                    && self.shell.runtime.result_sort_mode == ResultSortMode::Score
                {
                    // The worker may complete before try_send returns.
                    mailbox.allow_assembly(self.shell.runtime.limit, self.pending_window);
                }
                let _ = mailbox.ignore_plan.set(super::index_mailbox::IgnorePlan {
                    filelist_filter: (active_tab_id == req.tab_id
                        && !self.shell.indexing.build.filelist_reload)
                        .then_some(super::index_mailbox::FileListFilter {
                            files: req.include_files,
                            dirs: req.include_dirs,
                            enabled: self.shell.ui.ignore_list_enabled,
                            ignore_case: self.shell.runtime.ignore_case,
                        }),
                    previous: Arc::clone(previous),
                    reload: inherited || reload,
                    inherited,
                });
            }
        }
        self.shell.indexing.pending_queue.push_back(req);

        while self.shell.indexing.pending_queue.len() > Self::INDEX_MAX_QUEUE {
            let drop_idx = self
                .shell
                .indexing
                .pending_queue
                .iter()
                .position(|queued| queued.tab_id != active_tab_id)
                .unwrap_or(0);
            let dropped = self.shell.indexing.pending_queue.remove(drop_idx);
            if let Some(dropped) = dropped {
                self.discard_filelist_index_completion_notice(dropped.request_id);
                let dropped_is_latest = self
                    .shell
                    .indexing
                    .latest_request_ids
                    .lock()
                    .map(|latest| latest.get(&dropped.tab_id).copied() == Some(dropped.request_id))
                    .unwrap_or(true);
                let has_queued_replacement = self
                    .shell
                    .indexing
                    .pending_queue
                    .iter()
                    .any(|queued| queued.tab_id == dropped.tab_id);
                if let Some(tab_index) = self.find_tab_index_by_id(dropped.tab_id) {
                    if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                        if tab.index_state.pending_index_request_id == Some(dropped.request_id) {
                            tab.index_state.pending_index_request_id = None;
                            tab.index_state.index_in_progress = false;
                            tab.notice = "Index request dropped due to queue limit".to_string();
                        }
                    }
                }
                if dropped.tab_id != active_tab_id && dropped_is_latest && !has_queued_replacement {
                    self.settle_tab_canceled_generation(dropped.tab_id);
                }
                self.shell.indexing.cleanup_request(dropped.request_id);
            }
        }
    }

    pub(super) fn preempt_background_for_active_request(&mut self) -> bool {
        let Some(active_tab_id) = self.current_tab_id() else {
            return false;
        };
        if !self
            .shell
            .indexing
            .queued_request_for_tab_exists(active_tab_id)
        {
            return false;
        }
        if self.shell.indexing.inflight_requests.len() < Self::INDEX_MAX_CONCURRENT {
            return false;
        }

        let mut victims: Vec<(u64, u64, u64)> = self
            .shell
            .indexing
            .inflight_requests
            .iter()
            .filter_map(|request_id| {
                let tab_id = self.shell.indexing.request_tabs.get(request_id).copied()?;
                if tab_id == active_tab_id {
                    return None;
                }
                let replacement_request_id = self
                    .shell
                    .indexing
                    .pending_queue
                    .iter()
                    .rev()
                    .find(|req| req.tab_id == tab_id)
                    .map(|req| req.request_id)
                    .unwrap_or(0);
                Some((*request_id, tab_id, replacement_request_id))
            })
            .collect();
        victims.sort_unstable_by_key(|(request_id, _, _)| *request_id);
        let victim = victims
            .iter()
            .copied()
            .find(|(_, tab_id, _)| Some(*tab_id) != self.shell.indexing.warm_tab_id)
            .or_else(|| victims.first().copied());
        let Some((_victim_request_id, tab_id, replacement_request_id)) = victim else {
            return false;
        };

        let Ok(mut latest) = self.shell.indexing.latest_request_ids.lock() else {
            return false;
        };
        if latest.get(&tab_id).copied() == Some(replacement_request_id) {
            return false;
        }
        #[cfg(test)]
        let perf_event = if self.shell.indexing.perf_observe_history {
            let queued_active_ids = self
                .shell
                .indexing
                .pending_queue
                .iter()
                .filter(|r| r.tab_id == active_tab_id)
                .map(|r| r.request_id)
                .take(129)
                .collect::<Vec<_>>();
            if self.shell.indexing.perf_preemptions.len() >= 128 || queued_active_ids.len() > 128 {
                self.shell.indexing.perf_preemption_overflow = true;
                drop(latest);
                panic!("index preemption observation capacity exceeded");
            }
            // Collect scalar identities first; timestamp the mutation while locked.
            Some(super::index_coordinator::IndexPerfPreemption {
                victim_id: _victim_request_id,
                victim_tab: tab_id,
                prior_latest: latest.get(&tab_id).copied(),
                replacement_id: replacement_request_id,
                active_tab: active_tab_id,
                warm_tab: self.shell.indexing.warm_tab_id,
                pending_active_id: self.shell.indexing.pending_request_id,
                latest_active_id: latest.get(&active_tab_id).copied(),
                queued_active_ids,
                inflight_count: self.shell.indexing.inflight_requests.len(),
                at: std::time::Instant::now(),
            })
        } else {
            None
        };
        latest.insert(tab_id, replacement_request_id);
        drop(latest);
        #[cfg(test)]
        if let Some(event) = perf_event {
            self.shell.indexing.perf_preemptions.push(event);
        }
        if replacement_request_id == 0 {
            self.settle_tab_canceled_generation(tab_id);
        }
        true
    }

    pub(super) fn dispatch_index_queue(&mut self) {
        loop {
            if self.shell.indexing.inflight_requests.len() >= Self::INDEX_MAX_CONCURRENT {
                let _ = self.preempt_background_for_active_request();
                break;
            }
            let next_request = self
                .current_tab_id()
                .and_then(|active_tab_id| self.shell.indexing.pop_next_request(active_tab_id));
            let Some(req) = next_request else {
                break;
            };
            if !self.shell.indexing.index_start_admitted(req.tab_id) {
                continue;
            }
            let req_id = req.request_id;
            let req_tab_id = req.tab_id;
            // A worker can publish Started before try_send returns. Timestamp the
            // successful attempt at its start and discard the sample on failure.
            #[cfg(test)]
            let admission = self
                .shell
                .indexing
                .perf_allocations
                .iter()
                .find(|a| a.id == req_id)
                .filter(|_| self.shell.indexing.perf_observe_history)
                .map(|a| (&a.observation, req.root.clone(), Instant::now()));
            match self.shell.indexing.tx.try_send(req) {
                Ok(()) => {
                    #[cfg(test)]
                    if let Some(after_send) = self.shell.indexing.after_index_send.take() {
                        after_send();
                    }
                    #[cfg(test)]
                    if let Some((observation, root, attempted_at)) = admission {
                        let mut o = observation.lock().expect("index observation");
                        o.admitted_at = Some(attempted_at);
                        o.admitted_root = Some(root);
                    }
                    super::worker::channel::trace_worker_load(
                        &self.shell.indexing.tx,
                        "index",
                        "accepted",
                        super::worker::channel::WorkerTraceContext {
                            worker_id: "ui-dispatch",
                            request_id: Some(req_id),
                            tab_id: Some(req_tab_id),
                            epoch: None,
                            outcome: "accepted",
                        },
                    );
                    self.shell.indexing.inflight_requests.insert(req_id);
                }
                Err(std::sync::mpsc::TrySendError::Full(req)) => {
                    super::worker::channel::trace_worker_load(
                        &self.shell.indexing.tx,
                        "index",
                        "full",
                        super::worker::channel::WorkerTraceContext {
                            worker_id: "ui-dispatch",
                            request_id: Some(req_id),
                            tab_id: Some(req_tab_id),
                            epoch: None,
                            outcome: "full",
                        },
                    );
                    self.shell.indexing.pending_queue.push_front(req);
                    break;
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    super::worker::channel::trace_worker_load(
                        &self.shell.indexing.tx,
                        "index",
                        "disconnected",
                        super::worker::channel::WorkerTraceContext {
                            worker_id: "ui-dispatch",
                            request_id: Some(req_id),
                            tab_id: Some(req_tab_id),
                            epoch: None,
                            outcome: "disconnected",
                        },
                    );
                    self.handle_index_worker_unavailable();
                    break;
                }
            }
        }
    }

    fn enqueue_search_request_for_tab_index(&mut self, tab_index: usize) {
        self.pipeline_owner()
            .enqueue_search_request_for_tab_index(tab_index);
    }

    pub(super) fn handle_background_index_response(
        &mut self,
        tab_index: usize,
        msg: IndexResponse,
    ) {
        let request_id = IndexCoordinator::response_request_id(&msg);
        let completion_notice_can_apply = self
            .shell
            .tabs
            .get(tab_index)
            .is_some_and(|tab| tab.index_state.pending_index_request_id == Some(request_id));
        if completion_notice_can_apply
            && matches!(
                &msg,
                IndexResponse::Failed { .. } | IndexResponse::Canceled { .. }
            )
            && self
                .shell
                .tabs
                .get(tab_index)
                .is_some_and(|tab| tab.index_state.deferred_index_search())
        {
            self.guard_interrupted_tab_results(tab_index);
        }
        let restore_completion_notice = matches!(
            &msg,
            IndexResponse::Finished { .. } | IndexResponse::Canceled { .. }
        );
        let terminal = IndexCoordinator::is_terminal_response(&msg);
        if terminal {
            self.shell.indexing.inflight_requests.remove(&request_id);
        }
        let BackgroundIndexResponseEffect {
            trigger_search,
            cleanup_request_id,
            deferred_filelist,
            follow_up,
            reclaim_build_request_id,
        } = self.apply_background_index_response(tab_index, msg);

        let mut restored_filelist_notice = false;
        if terminal && cleanup_request_id.is_some() {
            let owner = self
                .shell
                .tabs
                .get(tab_index)
                .map(|tab| (tab.id, tab.root.clone()));
            if completion_notice_can_apply && restore_completion_notice {
                if let Some((tab_id, root)) = owner {
                    if let Some(notice) =
                        self.take_filelist_index_completion_notice(request_id, tab_id, &root)
                    {
                        if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                            tab.notice = notice;
                            restored_filelist_notice = true;
                        }
                    }
                }
            } else {
                self.discard_filelist_index_completion_notice(request_id);
            }
        }

        if let Some((tab_id, root, entries)) = deferred_filelist {
            self.request_filelist_creation(tab_id, root, entries);
        }
        if trigger_search {
            self.enqueue_search_request_for_tab_index(tab_index);
            if restored_filelist_notice {
                if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                    tab.filelist_notice_search_id = tab.pending_request_id;
                }
            }
        }
        if let Some(request_id) = cleanup_request_id {
            self.shell.indexing.cleanup_request(request_id);
        }
        if let Some(request_id) = reclaim_build_request_id {
            self.try_reclaim_failed_background_index_build(tab_index, request_id);
        }
        if let Some(mode) = follow_up {
            self.request_background_index_refresh_for_tab_with_mode(tab_index, mode);
        }
        self.enforce_tab_resource_budget();
        self.dispatch_index_queue();
    }

    fn try_reclaim_failed_background_index_build(
        &mut self,
        tab_index: usize,
        request_id: u64,
    ) -> bool {
        if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
            tab.index_state.build_reclaim_pending = true;
            tab.index_state.build_reclaim_request_id = Some(request_id);
        }
        self.try_retire_tab_index_build_resources(tab_index)
    }

    pub(super) fn retry_pending_background_index_finish(&mut self) {
        let pending = self
            .shell
            .tabs
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.shell.tabs.active_tab_index())
            .find_map(|(index, tab)| {
                tab.index_state
                    .pending_index_finish
                    .as_ref()
                    // A borrowed, unstaged terminal is already owned by this
                    // tab. Let admitted slots progress instead of requeuing it.
                    .filter(|pending| {
                        self.shell
                            .indexing
                            .is_superseded_request(pending.request_id)
                            || !tab.index_state.build.search_prefix_in_use()
                                && self
                                    .shell
                                    .indexing
                                    .background_finalizations
                                    .has_capacity_for(pending.request_id)
                    })
                    .map(|pending| (index, pending.request_id, pending.source.clone()))
            });
        if let Some((tab_index, request_id, source)) = pending {
            // A former Warm request can lose ownership after its terminal
            // was consumed. A retry bypasses normal mailbox arbitration.
            if self.shell.indexing.is_superseded_request(request_id)
                && self
                    .shell
                    .tabs
                    .get(tab_index)
                    .is_some_and(|tab| tab.index_state.pending_index_request_id == Some(request_id))
            {
                self.try_reclaim_failed_background_index_build(tab_index, request_id);
                return;
            }
            self.handle_background_index_response(
                tab_index,
                IndexResponse::Finished { request_id, source },
            );
            return;
        }
        let pending_build_reclaim = self
            .shell
            .tabs
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.shell.tabs.active_tab_index())
            .find_map(|(index, tab)| {
                tab.index_state
                    .build_reclaim_pending
                    .then_some((index, tab.index_state.build_reclaim_request_id))
            });
        if let Some((tab_index, request_id)) = pending_build_reclaim {
            let reclaimed = if let Some(request_id) = request_id {
                self.try_reclaim_failed_background_index_build(tab_index, request_id)
            } else {
                self.try_retire_tab_index_build_resources(tab_index)
            };
            if reclaimed {
                let follow_up = self
                    .shell
                    .tabs
                    .get(tab_index)
                    .and_then(|tab| tab.index_state.refresh_after_pending_finish);
                if let Some(mode) = follow_up {
                    self.request_background_index_refresh_for_tab_with_mode(tab_index, mode);
                }
            }
            return;
        }
        let deferred = self
            .shell
            .tabs
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != self.shell.tabs.active_tab_index())
            .find_map(|(index, tab)| {
                (tab.index_state.pending_index_request_id.is_none()
                    && tab.index_state.pending_index_finish.is_none())
                .then_some(tab.index_state.refresh_after_pending_finish)
                .flatten()
                .map(|mode| {
                    (
                        index,
                        mode,
                        tab.index_state.root_after_pending_finish.clone(),
                    )
                })
            });
        if let Some((tab_index, mode, root)) = deferred {
            if let Some(root) = root {
                if !self.try_retire_inactive_root_resources(tab_index, root) {
                    return;
                }
            }
            self.request_background_index_refresh_for_tab_with_mode(tab_index, mode);
        }
    }

    pub(super) fn retry_pending_active_root_change(&mut self) {
        if self.shell.indexing.pending_finish.is_some() {
            return;
        }
        let Some(root) = self.shell.indexing.root_after_pending_finish.clone() else {
            return;
        };
        self.apply_root_change_direct(root);
    }

    pub(super) fn retry_pending_active_index_build_reclaim(&mut self) {
        if !self.shell.indexing.build_reclaim_pending
            || self.shell.indexing.pending_finish.is_some()
            || self.shell.indexing.root_after_pending_finish.is_some()
        {
            return;
        }
        if !self.try_retire_active_index_build_resources() {
            return;
        }
        if let Some(mode) = self.shell.indexing.refresh_after_pending_finish {
            self.resume_index_refresh(mode);
        }
    }

    pub(super) fn retry_pending_stale_build_reclaim(&mut self) -> bool {
        let Some((cleanup_request_id, resources)) =
            self.shell.indexing.pending_stale_build_reclaim.take()
        else {
            return true;
        };
        let superseded_tab_id = cleanup_request_id
            .filter(|request_id| self.shell.indexing.is_superseded_request(*request_id))
            .and_then(|request_id| self.shell.indexing.request_tabs.get(&request_id).copied());
        let mailboxes_to_close = resources.mailbox_handles();
        match self.shell.tabs.try_retire_index_build_resources(resources) {
            Ok(()) => {
                for mailbox in mailboxes_to_close {
                    mailbox.close();
                }
                if let Some(request_id) = cleanup_request_id {
                    if let Some(tab_id) = self.shell.indexing.request_tabs.get(&request_id).copied()
                    {
                        if let Some(tab_index) = self.find_tab_index_by_id(tab_id) {
                            if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                                if tab.index_state.pending_index_request_id == Some(request_id) {
                                    tab.index_state.clear_index_request_state();
                                    tab.index_state.build_reclaim_pending = false;
                                    if Some(tab.id) == superseded_tab_id {
                                        tab.index_state.apply_resource_transition(
                                            TabResourceTransition::Cancel,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    self.shell
                        .indexing
                        .cleanup_stale_terminal_response(request_id);
                }
                true
            }
            Err(resources) => {
                self.shell.indexing.pending_stale_build_reclaim =
                    Some((cleanup_request_id, *resources));
                false
            }
        }
    }

    pub(super) fn stage_stale_data_reclaim(&mut self, entries: Vec<IndexEntry>) -> bool {
        self.retire_index_batch(entries, Vec::new())
    }

    fn retire_index_batch(&mut self, entries: Vec<IndexEntry>, visible: Vec<Entry>) -> bool {
        let mut resources =
            super::tab_resources::RetiredIndexBuildResources::from_incremental_filter(visible);
        resources.set_stale_index_entries(entries);
        match self.shell.tabs.try_retire_index_build_resources(resources) {
            Ok(()) => true,
            Err(resources) => {
                self.shell.indexing.pending_stale_build_reclaim = Some((None, *resources));
                false
            }
        }
    }

    pub(super) fn stage_filelist_snapshot_reclaim(&mut self, paths: super::FileListInput) -> bool {
        if let Some((_, resources)) = self.shell.indexing.pending_stale_build_reclaim.as_mut() {
            resources.push_filelist_snapshot(paths);
            return false;
        }
        let mut resources = super::tab_resources::RetiredIndexBuildResources::empty();
        resources.push_filelist_snapshot(paths);
        match self.shell.tabs.try_retire_index_build_resources(resources) {
            Ok(()) => true,
            Err(resources) => {
                self.shell.indexing.pending_stale_build_reclaim = Some((None, *resources));
                false
            }
        }
    }

    pub(super) fn stage_stale_terminal_reclaim(&mut self, request_id: u64) -> bool {
        let superseded = self.shell.indexing.is_superseded_request(request_id);
        let tab_index =
            self.shell
                .indexing
                .request_tabs
                .get(&request_id)
                .copied()
                .and_then(|tab_id| self.find_tab_index_by_id(tab_id))
                .filter(|tab_index| {
                    self.shell.tabs.get(*tab_index).is_some_and(|tab| {
                        tab.index_state.pending_index_request_id == Some(request_id)
                    })
                });
        let mut resources = tab_index
            .map(|tab_index| {
                let tab = self.shell.tabs.get_mut(tab_index).expect("validated tab");
                tab.index_state.build_reclaim_pending = true;
                if superseded {
                    tab.preserve_displaced_search(self.shell.indexing.next_request_id);
                }
                tab.take_index_build_resources()
            })
            .unwrap_or_else(super::tab_resources::RetiredIndexBuildResources::empty);
        let background = self
            .shell
            .indexing
            .background_states
            .remove(&request_id)
            .map(|state| vec![(request_id, state)])
            .unwrap_or_default();
        resources.set_background_states(background);
        let finalizations = self
            .shell
            .indexing
            .take_background_finalizations_for_requests(&[request_id]);
        resources.set_background_finalizations(finalizations);
        let mailboxes = self
            .shell
            .indexing
            .take_mailboxes_for_requests(&[request_id]);
        let mailboxes_to_close = mailboxes
            .iter()
            .map(|(_, mailbox)| Arc::clone(mailbox))
            .collect::<Vec<_>>();
        resources.set_mailboxes(mailboxes);
        match self.shell.tabs.try_retire_index_build_resources(resources) {
            Ok(()) => {
                for mailbox in mailboxes_to_close {
                    mailbox.close();
                }
                if let Some(tab_index) = tab_index {
                    let tab = self.shell.tabs.get_mut(tab_index).expect("validated tab");
                    tab.index_state.clear_index_request_state();
                    tab.index_state.build_reclaim_pending = false;
                    if superseded {
                        tab.index_state
                            .apply_resource_transition(TabResourceTransition::Cancel);
                    }
                }
                self.shell
                    .indexing
                    .cleanup_stale_terminal_response(request_id);
                true
            }
            Err(resources) => {
                self.shell.indexing.pending_stale_build_reclaim =
                    Some((Some(request_id), *resources));
                false
            }
        }
    }

    pub(super) fn try_apply_replace_all_response(&mut self, msg: IndexResponse) -> bool {
        let IndexResponse::ReplaceAll {
            request_id,
            entries,
        } = msg
        else {
            unreachable!("replace-all retry received a different response")
        };
        let route = self.shell.indexing.route_response(request_id);
        let reload = match route {
            IndexResponseRoute::Active => self.shell.indexing.build.filelist_reload,
            IndexResponseRoute::Background(tab_id) => self.shell.tabs.iter().any(|t| {
                t.id == tab_id
                    && t.index_state.pending_index_request_id == Some(request_id)
                    && t.index_state.build.filelist_reload
            }),
            IndexResponseRoute::Stale => false,
        };
        if reload {
            // A child list replaces only the unpublished rows. Do not retire
            // the displayed catalog's cache or interrupt filtering it.
            let mut retired = super::tab_resources::RetiredIndexBuildResources::empty();
            retired.set_background_states(
                self.shell
                    .indexing
                    .take_background_states_for_requests(&[request_id]),
            );
            if let Err(mut retired) = self.shell.tabs.try_retire_index_build_resources(retired) {
                self.shell
                    .indexing
                    .restore_background_states(retired.take_background_states());
                self.shell.indexing.pending_replace_all = Some(IndexResponse::ReplaceAll {
                    request_id,
                    entries,
                });
                return false;
            }
            self.shell
                .indexing
                .background_states
                .entry(request_id)
                .or_default()
                .entries
                .extend(entries.into_iter().map(Entry::from));
            return true;
        }
        match route {
            IndexResponseRoute::Active => {
                let background_states = self
                    .shell
                    .indexing
                    .take_background_states_for_requests(&[request_id]);
                let mut resources = self.take_active_index_build_resources();
                resources.set_background_states(background_states);
                match self.shell.tabs.try_retire_index_build_resources(resources) {
                    Ok(()) => {
                        self.shell.indexing.pending_entries_request_id = None;
                        self.queue_index_batch(request_id, entries);
                        true
                    }
                    Err(resources) => {
                        let mut resources = *resources;
                        self.shell
                            .indexing
                            .restore_background_states(resources.take_background_states());
                        self.restore_active_index_build_resources(resources);
                        self.shell.indexing.pending_replace_all = Some(IndexResponse::ReplaceAll {
                            request_id,
                            entries,
                        });
                        self.set_notice("Waiting for background tab resource reclamation");
                        false
                    }
                }
            }
            IndexResponseRoute::Background(tab_id) => {
                let Some(tab_index) = self.find_tab_index_by_id(tab_id) else {
                    return self.stage_stale_data_reclaim(entries);
                };
                if self
                    .shell
                    .tabs
                    .get(tab_index)
                    .is_none_or(|tab| tab.index_state.pending_index_request_id != Some(request_id))
                {
                    return self.stage_stale_data_reclaim(entries);
                }
                let source = self
                    .shell
                    .indexing
                    .background_states
                    .get(&request_id)
                    .and_then(|state| state.source.clone())
                    .or_else(|| {
                        self.shell
                            .tabs
                            .get(tab_index)
                            .map(|tab| tab.index_state.build.index.source.clone())
                    });
                let background_states = self
                    .shell
                    .indexing
                    .take_background_states_for_requests(&[request_id]);
                let mut resources = self
                    .shell
                    .tabs
                    .get_mut(tab_index)
                    .expect("validated replacement tab")
                    .take_index_build_resources();
                resources.set_background_states(background_states);
                match self.shell.tabs.try_retire_index_build_resources(resources) {
                    Ok(()) => {
                        self.shell.indexing.background_states.insert(
                            request_id,
                            BackgroundIndexState {
                                source,
                                entries: entries.into_iter().map(Into::into).collect(),
                                replaced: true,
                            },
                        );
                        true
                    }
                    Err(resources) => {
                        let mut resources = *resources;
                        self.shell
                            .indexing
                            .restore_background_states(resources.take_background_states());
                        self.shell
                            .tabs
                            .get_mut(tab_index)
                            .expect("validated replacement tab")
                            .restore_index_build_resources(resources);
                        self.shell.indexing.pending_replace_all = Some(IndexResponse::ReplaceAll {
                            request_id,
                            entries,
                        });
                        if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                            tab.notice =
                                "Waiting for background tab resource reclamation".to_string();
                        }
                        false
                    }
                }
            }
            IndexResponseRoute::Stale => self.stage_stale_data_reclaim(entries),
        }
    }

    pub(super) fn poll_index_response(&mut self) {
        self.poll_index_response_with_budget(Duration::from_millis(4));
        // Small finishes already settled in the bounded admission slice.
        if let Some(worker) = self
            .shell
            .worker_runtime
            .as_ref()
            .and_then(|rt| rt.finalizer.as_ref())
        {
            self.shell
                .indexing
                .background_finalizations
                .offload_pending(worker);
        }
    }

    #[cfg(test)]
    pub(super) fn poll_index_response_with_budget_for_test(&mut self, budget: Duration) {
        self.poll_index_response_with_budget(budget);
    }

    fn poll_index_response_with_budget(&mut self, frame_budget: Duration) {
        // The continuation reads a fixed live index without copying it first.
        // Leave bounded worker mailboxes in place until that snapshot is ready.
        if self.active_entry_filter_pending() {
            return;
        }
        if !IndexResponseApplicationOwner::new(self).prepare_frame() {
            return;
        }
        const MAX_MESSAGES_PER_FRAME: usize = 64;
        #[cfg(test)]
        const MAX_PRIORITY_ROUTE_MESSAGES_PER_FRAME: usize = 4_096;
        const MAX_INDEX_ENTRIES_PER_FRAME: usize = 32_768;
        const MAX_POST_FINISH_INDEX_ENTRIES_PER_FRAME: usize = 2_048;

        let frame_start = Instant::now();
        let mut processed = 0usize;
        #[cfg(test)]
        let mut priority_routed = 0usize;
        let mut mailbox_arbitrator = FrameMailboxArbitrator::default();
        let mut entries_left = MAX_INDEX_ENTRIES_PER_FRAME;
        let mut has_index_progress = false;
        let stream_request = if cfg!(windows) {
            IndexResponseApplicationOwner::new(self).single_stream_request()
        } else {
            None
        };
        loop {
            let active_mailbox_blocked = self
                .shell
                .indexing
                .active_mailbox_blocked(MAX_PENDING_INDEX_ENTRIES)
                || self.active_index_handoff_pending();
            // Only defer for a partial frame. A batch larger than a full
            // frame can still use the existing bounded raw-row drain.
            let prepared_limit = if entries_left == MAX_INDEX_ENTRIES_PER_FRAME {
                usize::MAX
            } else {
                entries_left
            };
            let Some(mut arbitrated) = mailbox_arbitrator.try_next(
                &mut self.shell.indexing,
                active_mailbox_blocked,
                prepared_limit,
            ) else {
                // While the UI ingests the current batch the producer can refill
                // freed slots. Never wait for it or restart the frame quotas.
                if !active_mailbox_blocked {
                    let drained = IndexResponseApplicationOwner::new(self).drain_before_refill(
                        frame_start,
                        frame_budget,
                        entries_left,
                    );
                    if drained > 0 {
                        has_index_progress = true;
                        entries_left -= drained;
                        if entries_left > 0 && frame_start.elapsed() < frame_budget {
                            continue;
                        }
                        entries_left = 0;
                    }
                }
                break;
            };
            let request_id = IndexCoordinator::response_request_id(&arbitrated.response);
            let route = self.shell.indexing.route_response(request_id);
            // Injected/deferred test responses bypass mailbox admission. Keep
            // every response category behind the same handoff, before applying
            // even terminal bookkeeping. This reuses the fixed deferred slot.
            #[cfg(test)]
            if matches!(route, IndexResponseRoute::Active) && self.active_index_handoff_pending() {
                debug_assert!(self.shell.indexing.deferred_response.is_none());
                self.shell.indexing.deferred_response = Some(arbitrated.response);
                break;
            }
            // Never let a prepared batch overtake a legacy backlog. If routing,
            // filters or available budget changed, replay the original rows.
            let mut rejected = Vec::new();
            let effect = match (route, arbitrated.prepared, &mut arbitrated.response) {
                (
                    IndexResponseRoute::Active,
                    Some(prepared),
                    IndexResponse::Batch { entries, .. },
                ) if entries.len() <= entries_left && prepared.applicable(self, entries.len()) => {
                    self.shell.indexing.build.try_join_search_prefix();
                    self.reserve_filelist_capacity(request_id);
                    entries_left -= entries.len();
                    prepared.append(self, std::mem::take(entries));
                    super::index_response_effects::IndexResponseApplicationEffect::continue_after_message(true)
                }
                (
                    IndexResponseRoute::Stale,
                    Some(prepared),
                    IndexResponse::Batch { entries, .. },
                ) => {
                    self.discard_filelist_index_completion_notice(request_id);
                    if !self.retire_index_batch(std::mem::take(entries), prepared.visible) {
                        break;
                    }
                    super::index_response_effects::IndexResponseApplicationEffect::continue_after_message(false)
                }
                (_, prepared, _) => {
                    if let Some(batch) = prepared {
                        rejected = batch.visible;
                    }
                    IndexResponseApplicationOwner::new(self).apply(RoutedIndexResponse {
                        route,
                        response: arbitrated.response,
                        #[cfg(test)]
                        active_mailbox_blocked,
                        #[cfg(test)]
                        from_shared_response_queue: arbitrated.from_shared_response_queue,
                    })
                }
            };
            processed = processed.saturating_add(effect.processed_messages);
            has_index_progress |= effect.index_progress;
            if !rejected.is_empty() && !self.retire_index_batch(Vec::new(), rejected) {
                break;
            }

            #[cfg(test)]
            if effect.priority_routed {
                priority_routed = priority_routed.saturating_add(1);
                if priority_routed >= MAX_PRIORITY_ROUTE_MESSAGES_PER_FRAME
                    || frame_start.elapsed() >= frame_budget
                {
                    break;
                }
                continue;
            }

            // On Windows a burst can already include Finished. Consume its
            // rows while the normal frame budget still applies, before the
            // smaller post-finish quota would stretch them over many frames.
            if effect.index_progress
                && stream_request == Some(request_id)
                && route == IndexResponseRoute::Active
                && matches!(self.shell.indexing.build.index.source, IndexSource::Walker)
                && self
                    .shell
                    .indexing
                    .active_mailbox_blocked(MAX_POST_FINISH_INDEX_ENTRIES_PER_FRAME)
                && frame_start.elapsed() < frame_budget
            {
                entries_left -= IndexResponseApplicationOwner::new(self).drain_before_refill(
                    frame_start,
                    frame_budget,
                    entries_left,
                );
            }

            if effect.control == IndexResponseLoopControl::Break
                || entries_left == 0
                || processed >= MAX_MESSAGES_PER_FRAME
                || frame_start.elapsed() >= frame_budget
            {
                break;
            }
        }

        // Either drain site can already have made progress. The 32-row
        // fallback is only needed when the frame ran out of time first.
        let drained_walker = stream_request.is_some()
            && entries_left < MAX_INDEX_ENTRIES_PER_FRAME
            && matches!(self.shell.indexing.build.index.source, IndexSource::Walker);
        let completion = IndexResponseApplicationOwner::new(self).complete_frame(
            frame_start,
            frame_budget,
            has_index_progress,
            entries_left,
            MAX_POST_FINISH_INDEX_ENTRIES_PER_FRAME,
            drained_walker,
        );
        self.poll_filelist_assembly();
        self.poll_warm_filelist_assembly();
        match completion {
            IndexFrameCompletionEffect::DispatchIndexQueue => self.dispatch_index_queue(),
        }
    }

    fn ensure_entry_filters(&mut self) -> bool {
        if !self.shell.runtime.include_files && !self.shell.runtime.include_dirs {
            self.shell.runtime.include_files = true;
            return true;
        }
        false
    }

    pub(super) fn apply_results_with_selection_policy(
        &mut self,
        results: Vec<(PathBuf, f64)>,
        keep_scroll_position: bool,
        preserve_selected_path: bool,
    ) {
        self.pipeline_owner().apply_results_with_selection_policy(
            results,
            keep_scroll_position,
            preserve_selected_path,
        );
    }

    pub(super) fn enqueue_search_request(&mut self) {
        self.pipeline_owner().enqueue_search_request();
    }

    pub(super) fn poll_search_response(&mut self) {
        self.pipeline_owner().poll_search_response();
    }

    pub(super) fn update_results(&mut self) {
        self.pipeline_owner().update_results();
    }

    pub(super) fn queue_index_batch(&mut self, request_id: u64, entries: Vec<IndexEntry>) {
        if self.shell.indexing.pending_entries_request_id != Some(request_id) {
            self.shell.indexing.build.pending_entries.clear();
            self.shell.indexing.pending_entries_request_id = Some(request_id);
        }
        self.reserve_filelist_capacity(request_id);
        self.shell.indexing.build.pending_entries.extend(entries);
    }

    fn reserve_filelist_capacity(&mut self, request_id: u64) {
        // Only reserve uninitialized storage on the first active batch.
        // No path is copied and no estimated count enters status or results.
        let indexing = &mut self.shell.indexing;
        if indexing.pending_request_id == Some(request_id)
            && indexing.build.live_len() == 0
            && indexing.build.pending_entries.is_empty()
            && matches!(indexing.build.index.source, IndexSource::FileList(_))
        {
            let rows = indexing
                .response_mailboxes
                .lock()
                .ok()
                .and_then(|boxes| boxes.get(&request_id).cloned())
                .and_then(|mailbox| mailbox.take_cache_rows());
            if let Some(rows) = rows {
                // An unsuccessful reservation leaves ordinary Vec growth intact.
                let _ = indexing.build.index.entries.try_reserve_exact(rows);
            }
        }
    }

    fn ingest_ordered_index_entry(
        &mut self,
        entry: Entry,
        track: bool,
        ignore: Option<&crate::query::CompiledIgnoreTerms>,
    ) {
        // A dedicated creation scan belongs to the writer. It must not
        // populate the displayed list's kind cache or search candidates.
        if self.collecting_filelist_only() {
            self.shell.indexing.build.index.entries.push(entry);
            return;
        }
        if let Some(kind) = entry.kind {
            let build = &mut self.shell.indexing.build;
            if matches!(build.index.source, IndexSource::Walker) {
                // A retained selection can resolve before this new row is
                // enumerated. Only responses after admission can override it.
                if !build.entry_kind_cache.entries.is_empty() {
                    build.entry_kind_cache.entries.remove(entry.path());
                }
                build
                    .entry_kind_cache
                    .hints
                    .observe_walker(entry.path(), build.live_len());
            } else {
                let filelist = matches!(build.index.source, IndexSource::FileList(_));
                if filelist {
                    build
                        .entry_kind_cache
                        .hints
                        .observe(entry.path(), build.live_len(), kind);
                }
                if !filelist || !kind.needs_resolution() {
                    build.entry_kind_cache.set(entry.path.to_path_buf(), kind);
                }
            }
        }
        if entry.kind.is_none_or(|kind| kind.needs_resolution())
            && self.kind_resolution_needed_for_filters()
        {
            self.queue_kind_resolution(entry.path.to_path_buf());
        }
        if track && self.is_entry_visible_for_current_filter(&entry, ignore) {
            self.shell
                .indexing
                .build
                .incremental_filtered_entries
                .push(entry.clone());
        }
        self.shell.indexing.build.index.entries.push(entry);
    }

    pub(super) fn drain_queued_index_entries(
        &mut self,
        request_id: u64,
        max_entries: usize,
    ) -> bool {
        self.drain_ordered_index_entries(request_id, max_entries, None)
    }

    pub(super) fn drain_queued_index_entries_with_budget(
        &mut self,
        request_id: u64,
        frame_start: Instant,
        budget: Duration,
        max_entries: usize,
    ) -> bool {
        self.drain_ordered_index_entries(request_id, max_entries, Some((frame_start, budget)))
    }

    fn active_index_handoff_pending(&self) -> bool {
        !self.shell.indexing.build.filelist_reload
            && self
                .shell
                .indexing
                .pending_request_id
                .is_some_and(|id| self.shell.indexing.background_states.contains_key(&id))
    }

    fn drain_ordered_index_entries(
        &mut self,
        request_id: u64,
        max_entries: usize,
        deadline: Option<(Instant, Duration)>,
    ) -> bool {
        let handoff = self.shell.indexing.pending_request_id == Some(request_id)
            && self
                .shell
                .indexing
                .background_states
                .contains_key(&request_id);
        if self.active_entry_filter_pending()
            || (self.shell.indexing.pending_entries_request_id != Some(request_id) && !handoff)
        {
            return false;
        }
        if handoff {
            if self.shell.indexing.background_states[&request_id].replaced {
                // ReplaceAll already retires the old build before admitting its
                // replacement. Keep that invariant even for a restored owner:
                // a rejected retirement must not mix old/new generations.
                let resources = self.take_active_index_build_resources();
                if let Err(resources) = self.shell.tabs.try_retire_index_build_resources(resources)
                {
                    self.restore_active_index_build_resources(*resources);
                    return false;
                }
                self.shell.indexing.pending_entries_request_id = None;
                self.shell
                    .indexing
                    .background_states
                    .get_mut(&request_id)
                    .unwrap()
                    .replaced = false;
            }
            if let Some(source) = self.shell.indexing.background_states[&request_id]
                .source
                .as_ref()
            {
                // Started may have arrived while Active, leaving this state
                // without source metadata. None must not erase the build source.
                self.shell.indexing.build.index.source = source.clone();
            }
        }
        // The existing mailbox/pending high-water marks also bound the
        // separately stored suffix while a search reads a shared prefix.
        let max_entries = if self.shell.indexing.build.try_join_search_prefix() {
            max_entries
        } else {
            max_entries.min(
                MAX_PENDING_INDEX_ENTRIES
                    .saturating_sub(self.shell.indexing.build.borrowed_tail_len()),
            )
        };
        let incremental_current = self.incremental_entry_filter_current()
            || (self.shell.indexing.build.live_len() == 0
                && self
                    .shell
                    .indexing
                    .build
                    .incremental_filtered_entries
                    .is_empty());
        // One drain has one display policy. Kind hints can change within
        // the batch, so keep the per-entry kind decision after observe().
        let track =
            !self.collecting_filelist_only() && self.should_track_incremental_filtered_entries();
        let mut ignore = None;
        let mut processed = 0usize;
        while processed < max_entries
            && deadline.is_none_or(|(start, budget)| start.elapsed() < budget)
        {
            let next = if self.shell.indexing.pending_entries_request_id == Some(request_id) {
                self.shell
                    .indexing
                    .build
                    .pending_entries
                    .pop_front()
                    .map(Entry::from)
            } else {
                None
            }
            .or_else(|| {
                handoff
                    .then(|| {
                        self.shell
                            .indexing
                            .background_states
                            .get_mut(&request_id)
                            .unwrap()
                            .entries
                            .pop_front()
                    })
                    .flatten()
            });
            let Some(entry) = next else {
                break;
            };
            // Admit the first row before preparing its matcher. Even an
            // expensive cache miss must make progress in a timed drain.
            if processed == 0 && track {
                ignore = self.compiled_ignore_terms(false);
            }
            self.ingest_ordered_index_entry(entry, track, ignore.as_deref());
            processed = processed.saturating_add(1);
        }
        if self.shell.indexing.build.pending_entries.is_empty() {
            self.shell.indexing.pending_entries_request_id = None;
        }
        if track && incremental_current {
            self.mark_incremental_entry_filter_current();
        }
        let mut owner_retired = false;
        if handoff
            && self.shell.indexing.background_states[&request_id]
                .entries
                .is_empty()
        {
            // The empty deque still owns its allocation. Full restores that
            // exact owner and keeps subsequent data/control in the mailbox.
            let states = self
                .shell
                .indexing
                .take_background_states_for_requests(&[request_id]);
            let mut resources = super::tab_resources::RetiredIndexBuildResources::empty();
            resources.set_background_states(states);
            match self.shell.tabs.try_retire_index_build_resources(resources) {
                Ok(()) => owner_retired = true,
                Err(mut resources) => {
                    self.shell
                        .indexing
                        .restore_background_states(resources.take_background_states());
                }
            }
        }
        processed > 0 || owner_retired
    }

    pub(super) fn resuming_filelist_search(&self) -> bool {
        let index = &self.shell.indexing;
        index.in_progress
            && index.search_resume_pending
            && !index.build.filelist_reload
            && !self.collecting_filelist_only()
            && matches!(index.build.index.source, IndexSource::FileList(_))
    }

    pub(super) fn should_track_incremental_filtered_entries(&self) -> bool {
        (!self.shell.indexing.build.live_results_only
            && !self.shell.runtime.query_state.query.trim().is_empty())
            || !self.shell.runtime.include_files
            || !self.shell.runtime.include_dirs
            || (self.shell.ui.ignore_list_enabled
                && !self.shell.runtime.ignore_list_terms.is_empty())
    }

    pub(super) fn stage_promoted_background_finalization(
        &mut self,
        request_id: u64,
        source: IndexSource,
    ) -> bool {
        if !self
            .shell
            .indexing
            .background_states
            .contains_key(&request_id)
        {
            return false;
        }
        if !self
            .shell
            .indexing
            .background_finalizations
            .has_capacity_for(request_id)
            || !self.shell.indexing.build.try_join_search_prefix()
        {
            let requeued = self
                .shell
                .indexing
                .requeue_terminal(IndexResponse::Finished { request_id, source });
            if !requeued {
                self.set_notice("Index terminal mailbox became unavailable");
                self.shell.indexing.build_reclaim_pending = true;
                self.shell.indexing.build_reclaim_request_id = Some(request_id);
            } else {
                self.set_notice("Waiting for background tab finalization slot");
            }
            self.shell.indexing.in_progress = false;
            return true;
        }

        let mut state = self
            .shell
            .indexing
            .background_states
            .remove(&request_id)
            .expect("promoted background state");
        let source = state.source.take().unwrap_or(source);
        let existing_entries = std::mem::take(&mut self.shell.indexing.build.index.entries);
        let pending_entries = if self.shell.indexing.pending_entries_request_id == Some(request_id)
        {
            self.shell.indexing.pending_entries_request_id = None;
            std::mem::take(&mut self.shell.indexing.build.pending_entries)
        } else {
            Default::default()
        };
        let state_entries = std::mem::take(&mut state.entries);
        let use_state_only =
            state.replaced || (existing_entries.is_empty() && pending_entries.is_empty());
        let (
            initial_entries,
            selected_pending_entries,
            continuation_entries,
            discarded_entries,
            discarded_pending_entries,
        ) = if use_state_only {
            (
                state_entries,
                Default::default(),
                Default::default(),
                existing_entries.into(),
                pending_entries,
            )
        } else {
            (
                existing_entries.into(),
                pending_entries,
                state_entries,
                Default::default(),
                Default::default(),
            )
        };
        let tab_id = self.current_tab_id().unwrap_or_default();
        let capture_filelist_paths = self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .is_some_and(|pending| {
                pending.index_request_id == Some(request_id)
                    && pending.tab_id == tab_id
                    && path_key(&pending.root) == path_key(&self.shell.runtime.root)
            });
        let mut finalization = super::PendingBackgroundIndexFinalize::new(
            super::BackgroundIndexFinalizeIdentity {
                tab_id,
                request_id,
                source: source.clone(),
            },
            super::BackgroundIndexFinalizePolicy {
                include_files: self.collecting_filelist_only() || self.shell.runtime.include_files,
                include_dirs: self.collecting_filelist_only() || self.shell.runtime.include_dirs,
                root: self.shell.runtime.root.clone(),
                prefer_relative: Self::prefer_relative_display_for(&source),
                ignore_case: self.shell.runtime.ignore_case,
                ignore_list_enabled: self.shell.ui.ignore_list_enabled,
                ignore_terms_source: Arc::clone(&self.shell.runtime.ignore_list_terms),
            },
            super::BackgroundIndexFinalizeInputs {
                initial_entries,
                pending_entries: selected_pending_entries,
                continuation_entries,
                discarded_entries,
                discarded_pending_entries,
                capture_filelist_paths: capture_filelist_paths && !self.collecting_filelist_only(),
            },
        );
        finalization
            .take_walker_prefix(&mut self.shell.indexing.build, &self.shell.runtime.results);
        self.shell
            .indexing
            .background_finalizations
            .insert(request_id, finalization);
        self.shell.indexing.pending_finish = Some(PendingActiveIndexFinish { request_id, source });
        self.shell.indexing.in_progress = false;
        true
    }

    pub(super) fn try_finish_active_index_after_pending_drain(&mut self) -> bool {
        if self.active_entry_filter_pending() {
            return false;
        }
        let Some(pending_finish) = self.shell.indexing.pending_finish.clone() else {
            return false;
        };
        if self.active_index_handoff_pending() {
            return false;
        }
        if self.shell.indexing.pending_entries_request_id == Some(pending_finish.request_id)
            && !self.shell.indexing.build.pending_entries.is_empty()
        {
            return false;
        }
        if !self.shell.indexing.build.try_join_search_prefix() {
            return false;
        }
        if !self.stage_active_filelist_finalization_if_needed(&pending_finish) {
            self.set_notice("Waiting for Create File List snapshot finalization capacity");
            return false;
        }
        if self
            .shell
            .indexing
            .background_finalizations
            .contains_key(&pending_finish.request_id)
        {
            match self.advance_request_owned_index_finalization(pending_finish.request_id) {
                Some(true) => {}
                Some(false) => {
                    if !self.shell.indexing.build.filelist_reload {
                        self.set_notice("Finalizing background tab snapshot");
                    }
                    return false;
                }
                None => {
                    IndexResponseApplicationOwner::new(self).apply_active(IndexResponse::Failed {
                        request_id: pending_finish.request_id,
                        error: "Index finalization failed".into(),
                    });
                    return false;
                }
            }
        }
        if let Some(root) = self.shell.indexing.root_after_pending_finish.clone() {
            if crate::path_utils::path_key(&root)
                != crate::path_utils::path_key(&self.shell.runtime.root)
            {
                let follow_up = self
                    .shell
                    .indexing
                    .refresh_after_pending_finish
                    .unwrap_or(super::PendingIndexRefreshMode::Normal);
                if !self.try_retire_active_root_resources(root) {
                    return false;
                }
                self.shell
                    .indexing
                    .cleanup_request(pending_finish.request_id);
                self.cancel_stale_pending_filelist_confirmations_for_active_root();
                self.cancel_stale_pending_after_index_for_active_root();
                self.mark_ui_state_dirty();
                self.resume_index_refresh(follow_up);
                self.set_notice(format!("Root changed: {}", self.root_display_text()));
                return true;
            }
        }
        if self.collecting_filelist_only() {
            let id = pending_finish.request_id;
            let root = self.shell.runtime.root.clone();
            let snapshot = self.acquired_index_snapshot(id, pending_finish.source, root.clone());
            let owns_intent = self
                .shell
                .features
                .filelist
                .workflow
                .pending_after_index
                .as_ref()
                .is_some_and(|pending| {
                    pending.index_request_id == Some(id)
                        && Some(pending.tab_id) == self.current_tab_id()
                        && pending.root == root
                });
            let paths = self
                .shell
                .indexing
                .background_finalizations
                .get_mut(&id)
                .filter(|_| owns_intent)
                .map(|state| {
                    // The dedicated scan never becomes a search snapshot. Hand its
                    // selected vector to the writer without cloning the paths.
                    let entries = std::mem::take(
                        state
                            .filtered_entries
                            .as_mut()
                            .unwrap_or(&mut state.completed_entries),
                    );
                    (
                        entries,
                        state
                            .ignore_list_enabled
                            .then(|| Arc::clone(&state.ignore_terms_source)),
                        state.ignore_case,
                    )
                });
            if !self.try_retire_active_index_build_resources() {
                // Backpressure must keep the snapshot with its original request.
                if let Some(state) = self.shell.indexing.background_finalizations.get_mut(&id) {
                    if let Some((entries, _, _)) = paths {
                        *state
                            .filtered_entries
                            .as_mut()
                            .unwrap_or(&mut state.completed_entries) = entries;
                    }
                }
                return false;
            }
            if owns_intent {
                self.shell.features.filelist.workflow.pending_after_index = None;
            }
            if let Some((entries, ignore_terms, ignore_case)) = paths {
                self.request_walked_filelist_creation(
                    self.current_tab_id().expect("owned creation request"),
                    root,
                    super::FileListInput::Dedicated {
                        entries,
                        ignore_terms,
                        ignore_case,
                    },
                    snapshot.walked_root,
                );
            } else if owns_intent {
                self.set_notice("Create File List snapshot was not captured; retry the operation");
            }
            if let Some(mode) = self.shell.indexing.refresh_after_pending_finish.take() {
                self.resume_index_refresh(mode);
            }
            return true;
        }
        // Wait for all batches: a late block or a nested override may be
        // the first one with usable kinds. Never widen a typed preset.
        if matches!(pending_finish.source, IndexSource::FileList(_))
            && !self
                .shell
                .indexing
                .background_finalizations
                .contains_key(&pending_finish.request_id)
            && !self.shell.indexing.build.entry_kind_cache.hints.filterable
            && !self
                .shell
                .indexing
                .build
                .entry_kind_cache
                .hints
                .has_resolved
            && self.shell.runtime.use_filelist
            && !self.active_preset_owns_kind()
            && (!self.shell.runtime.include_files || !self.shell.runtime.include_dirs)
        {
            self.shell.runtime.include_files = true;
            self.shell.runtime.include_dirs = true;
            self.mark_ui_state_dirty();
        }
        // A finalization replaces the incremental scratch; unfiltered completion
        // does not need it. Admit its retirement before touching committed owners
        // or settling the terminal. Backpressure retains the exact allocation.
        let needs_filtering = !self.shell.runtime.include_files
            || !self.shell.runtime.include_dirs
            || (self.shell.ui.ignore_list_enabled
                && !self.shell.runtime.ignore_list_terms.is_empty());
        let replaces_incremental = self
            .shell
            .indexing
            .background_finalizations
            .contains_key(&pending_finish.request_id);
        if (!needs_filtering || replaces_incremental)
            && self
                .shell
                .indexing
                .build
                .incremental_filtered_entries
                .capacity()
                > 0
        {
            let retired = super::tab_resources::RetiredIndexBuildResources::from_incremental_filter(
                std::mem::take(&mut self.shell.indexing.build.incremental_filtered_entries),
            );
            if let Err(mut retired) = self.shell.tabs.try_retire_index_build_resources(retired) {
                self.shell.indexing.build.incremental_filtered_entries =
                    retired.take_incremental_filter();
                self.set_notice("Waiting for background index scratch reclamation");
                return false;
            }
        }
        let reload = self.shell.indexing.build.filelist_reload;
        // Keep the confirmed prefix on screen while the same query is rerun
        // on the complete index. Actions still wait for the final response.
        let preserve_last_good_results = reload
            || self.shell.runtime.result_sort_mode != ResultSortMode::Score
            || (!replaces_incremental
                && (!needs_filtering || self.incremental_entry_filter_current())
                && self
                    .shell
                    .indexing
                    .build
                    .live_score
                    .as_ref()
                    .is_some_and(|page| page.can_retain(self, &pending_finish)));
        let mut previous = self.take_active_committed_resources();
        let mut retained_results =
            Some(previous.take_visible_result_snapshot(preserve_last_good_results));
        if !previous.is_empty() {
            if let Err(mut previous) = self.shell.tabs.try_retire_active_resources(previous) {
                if let Some(retained_results) = retained_results.take() {
                    previous.restore_visible_result_snapshot(retained_results);
                }
                self.restore_active_committed_resources(*previous);
                self.set_notice("Waiting for background tab resource reclamation");
                return false;
            }
        }
        if let Some(retained_results) = retained_results {
            self.shell
                .runtime
                .restore_visible_result_snapshot(retained_results);
        }
        if reload {
            self.clear_preview_cache();
            self.clear_sort_metadata_cache();
        }
        if preserve_last_good_results {
            self.clear_active_sort_request();
        }
        let refresh_after_finish = self.shell.indexing.refresh_after_pending_finish.take();
        let root_after_finish = self.shell.indexing.root_after_pending_finish.take();
        self.shell.indexing.pending_finish = None;
        let finalization = self
            .shell
            .indexing
            .background_finalizations
            .remove(&pending_finish.request_id);
        self.finish_active_index_request(pending_finish, finalization, reload);
        if let Some(root) = root_after_finish {
            if crate::path_utils::path_key(&root)
                != crate::path_utils::path_key(&self.shell.runtime.root)
            {
                self.apply_root_change_direct(root);
                return true;
            }
        }
        if let Some(mode) = refresh_after_finish {
            self.resume_index_refresh(mode);
        }
        true
    }

    fn stage_active_filelist_finalization_if_needed(
        &mut self,
        pending_finish: &PendingActiveIndexFinish,
    ) -> bool {
        if self
            .shell
            .indexing
            .background_finalizations
            .contains_key(&pending_finish.request_id)
        {
            return true;
        }
        let tab_id = self.current_tab_id().unwrap_or_default();
        let should_capture = self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .is_some_and(|pending| {
                pending.index_request_id == Some(pending_finish.request_id)
                    && pending.tab_id == tab_id
                    && path_key(&pending.root) == path_key(&self.shell.runtime.root)
            });
        if !should_capture {
            return true;
        }
        if !self
            .shell
            .indexing
            .background_finalizations
            .has_capacity_for(pending_finish.request_id)
        {
            return false;
        }
        let initial_entries = std::mem::take(&mut self.shell.indexing.build.index.entries).into();
        let mut finalization = super::PendingBackgroundIndexFinalize::new(
            super::BackgroundIndexFinalizeIdentity {
                tab_id,
                request_id: pending_finish.request_id,
                source: pending_finish.source.clone(),
            },
            super::BackgroundIndexFinalizePolicy {
                include_files: self.collecting_filelist_only() || self.shell.runtime.include_files,
                include_dirs: self.collecting_filelist_only() || self.shell.runtime.include_dirs,
                root: self.shell.runtime.root.clone(),
                prefer_relative: Self::prefer_relative_display_for(&pending_finish.source),
                ignore_case: self.shell.runtime.ignore_case,
                ignore_list_enabled: self.shell.ui.ignore_list_enabled,
                ignore_terms_source: Arc::clone(&self.shell.runtime.ignore_list_terms),
            },
            super::BackgroundIndexFinalizeInputs {
                initial_entries,
                pending_entries: Default::default(),
                continuation_entries: Default::default(),
                discarded_entries: Default::default(),
                discarded_pending_entries: Default::default(),
                capture_filelist_paths: !self.collecting_filelist_only(),
            },
        );
        finalization
            .take_walker_prefix(&mut self.shell.indexing.build, &self.shell.runtime.results);
        finalization.active_filelist_only = true;
        self.shell
            .indexing
            .background_finalizations
            .insert(pending_finish.request_id, finalization);
        true
    }

    fn finish_active_index_request(
        &mut self,
        pending_finish: PendingActiveIndexFinish,
        mut finalization: Option<super::PendingBackgroundIndexFinalize>,
        reload: bool,
    ) {
        let request_id = pending_finish.request_id;
        self.shell.indexing.build.index.source = pending_finish.source.clone();
        let incremental_filter_current = self.incremental_entry_filter_current();
        let needs_filtering = !self.shell.runtime.include_files
            || !self.shell.runtime.include_dirs
            || (self.shell.ui.ignore_list_enabled
                && !self.shell.runtime.ignore_list_terms.is_empty());
        // An unfiltered loan is a prefix of the accepted raw index.
        // It has no separate filter snapshot to certify.
        let ranked_prefix = self
            .shell
            .indexing
            .build
            .live_score
            .as_ref()
            .filter(|_| {
                !reload
                    && finalization.is_none()
                    && (!needs_filtering || incremental_filter_current)
            })
            .and_then(|page| page.completion_prefix(self, &pending_finish));
        self.shell.indexing.build.live_results_only = false;
        self.shell.indexing.build.provisional = None;
        self.shell.indexing.build.live_score = None;
        self.shell.indexing.build.incremental_filter_identity = None;
        let finalized_filter_snapshot = finalization
            .as_ref()
            .is_some_and(|finalization| finalization.filtered_entries.is_some());
        let mut finalized_filelist_paths = None;
        if let Some(finalization) = finalization.as_mut() {
            debug_assert_eq!(finalization.request_id, request_id);
            debug_assert_eq!(Some(finalization.tab_id), self.current_tab_id());
            std::mem::swap(
                &mut self.shell.indexing.build.entry_kind_cache.hints,
                &mut finalization.hints,
            );
            self.shell.indexing.build.index.entries =
                std::mem::take(&mut finalization.completed_entries);
            self.shell.indexing.build.incremental_filtered_entries =
                finalization.filtered_entries.take().unwrap_or_default();
            self.shell.indexing.build.pending_kind_paths =
                std::mem::take(&mut finalization.unresolved_kind_paths);
            self.shell.indexing.build.pending_kind_paths_set =
                std::mem::take(&mut finalization.unresolved_kind_paths_set);
            finalized_filelist_paths = finalization
                .filelist_paths
                .take()
                .map(|entries| finalization.filelist_input(entries));
        }
        let snapshot = self.acquired_index_snapshot(
            request_id,
            pending_finish.source.clone(),
            self.shell.runtime.root.clone(),
        );
        self.shell.runtime.set_snapshot_freshness(snapshot);
        self.shell.indexing.build.index.source = pending_finish.source;
        self.shell
            .runtime
            .commit_index_rows(&mut self.shell.indexing.build);
        let preserve_empty_query_sort = self.shell.runtime.query_state.query.trim().is_empty()
            && self.shell.runtime.result_sort_mode != ResultSortMode::Score;
        let mut pending_empty_query_total_match_count = None;
        let mut preserve_sort_failed = false;
        self.shell
            .indexing
            .apply_resource_transition(TabResourceTransition::Success);

        let has_incremental_filter_snapshot =
            needs_filtering && (finalized_filter_snapshot || incremental_filter_current);
        self.shell.indexing.settle_active_terminal_state();
        if needs_filtering {
            if has_incremental_filter_snapshot {
                let entries = Arc::new(std::mem::take(
                    &mut self.shell.indexing.build.incremental_filtered_entries,
                ));
                self.shell.runtime.replace_visible_entries(entries);
                self.shell.indexing.last_search_snapshot_len = self.shell.runtime.entries.len();
                self.shell.indexing.search_rerun_pending = false;
                if self.shell.runtime.query_state.query.trim().is_empty() {
                    self.shell.search.clear_active_request_state();
                    // The incremental snapshot replaces the previous result set at
                    // index completion, so its denominator must replace any count
                    // left by the search that was active before the refresh.
                    let total_match_count = self.shell.runtime.entries.len();
                    let results = self
                        .shell
                        .runtime
                        .entries
                        .iter()
                        .take(self.shell.runtime.limit)
                        .map(|entry| (entry.path.to_path_buf(), 0.0))
                        .collect();
                    if preserve_empty_query_sort {
                        self.shell.runtime.replace_base_results(results, false);
                        pending_empty_query_total_match_count = Some(total_match_count);
                    } else {
                        self.shell.runtime.set_total_match_count(total_match_count);
                        self.replace_results_snapshot(results, true);
                    }
                } else {
                    self.pipeline_owner()
                        .enqueue_search_with_prefix(ranked_prefix);
                }
            } else {
                self.apply_entry_filters(true);
                preserve_sort_failed =
                    preserve_empty_query_sort && self.shell.runtime.query_state.sort_failed;
            }
        } else {
            let all_entries = Arc::clone(&self.shell.runtime.all_entries);
            let entries = Arc::clone(&all_entries);
            self.shell
                .runtime
                .install_entry_snapshots(all_entries, entries);
            debug_assert_eq!(
                self.shell
                    .indexing
                    .build
                    .incremental_filtered_entries
                    .capacity(),
                0
            );
            self.shell.indexing.last_search_snapshot_len = self.shell.runtime.entries.len();
            self.shell.indexing.search_rerun_pending = false;
            if self.shell.runtime.query_state.query.trim().is_empty() {
                self.shell.search.clear_active_request_state();
                // The index refresh supersedes the previous result snapshot;
                // keep the Results denominator aligned with the final index.
                let total_match_count = self.shell.runtime.entries.len();
                let results = self
                    .shell
                    .runtime
                    .entries
                    .iter()
                    .take(self.shell.runtime.limit)
                    .map(|entry| (entry.path.to_path_buf(), 0.0))
                    .collect();
                if preserve_empty_query_sort {
                    self.shell.runtime.replace_base_results(results, false);
                    pending_empty_query_total_match_count = Some(total_match_count);
                } else {
                    self.shell.runtime.set_total_match_count(total_match_count);
                    self.replace_results_snapshot(results, true);
                }
            } else {
                self.pipeline_owner()
                    .enqueue_search_with_prefix(ranked_prefix);
            }
        }

        // Only sort a page assembled above. A filter (including an
        // asynchronous filter) owns its own result publication and sort.
        if let Some(total_match_count) = pending_empty_query_total_match_count {
            match self.apply_result_sort(reload) {
                result_reducer::ResultSortApplyOutcome::Applied => {
                    result_reducer::clear_unrestored_evicted_selection(self);
                    self.shell.runtime.set_total_match_count(total_match_count);
                }
                result_reducer::ResultSortApplyOutcome::Pending => {
                    if self.shell.worker_bus.sort.in_progress {
                        self.shell.worker_bus.sort.pending_total_match_count =
                            Some(total_match_count);
                    }
                }
                result_reducer::ResultSortApplyOutcome::Failed => preserve_sort_failed = true,
            }
        } else if !preserve_empty_query_sort
            && self.shell.runtime.query_state.query.trim().is_empty()
            && !self.active_entry_filter_pending()
        {
            result_reducer::clear_unrestored_evicted_selection(self);
        }

        if matches!(self.shell.indexing.build.index.source, IndexSource::Walker) {
            // Regression guard: keep Walker kind resolution bounded to what is
            // actually visible. Resolving the entire tree eagerly can keep the
            // process hot on huge on-demand roots even after search/index settles.
            self.queue_unknown_kind_paths_for_visible_results();
        } else {
            self.reset_kind_resolution_state();
        }
        let current_tab_id = self.current_tab_id().unwrap_or_default();
        let current_root = self.shell.runtime.root.clone();
        if let Some(notice) =
            self.take_filelist_index_completion_notice(request_id, current_tab_id, &current_root)
        {
            let active = self.shell.tabs.active_tab_index();
            if let Some(tab) = self.shell.tabs.get_mut(active) {
                tab.filelist_notice_search_id = self.shell.search.pending_request_id();
            }
            self.set_notice(notice);
        } else if !preserve_sort_failed {
            self.clear_notice();
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .is_some_and(|pending| {
                pending.index_request_id == Some(request_id)
                    && pending.tab_id == current_tab_id
                    && path_key(&pending.root) == path_key(&self.shell.runtime.root)
            })
        {
            let root = self.shell.runtime.root.clone();
            self.shell.features.filelist.workflow.pending_after_index = None;
            if let Some(entries) = finalized_filelist_paths.take() {
                self.request_filelist_creation(current_tab_id, root, entries);
            } else {
                self.set_notice("Create File List snapshot was not captured; retry the operation");
            }
        }
        self.shell.indexing.complete_active_request(request_id);
    }

    pub(super) fn take_filelist_index_completion_notice(
        &mut self,
        request_id: u64,
        tab_id: u64,
        root: &Path,
    ) -> Option<String> {
        self.shell
            .features
            .filelist
            .workflow
            .pending_index_completion_notices
            .remove(&request_id)
            .filter(|pending| pending.tab_id == tab_id && path_key(&pending.root) == path_key(root))
            .map(|pending| pending.notice)
    }

    pub(super) fn discard_filelist_index_completion_notice(&mut self, request_id: u64) {
        self.shell
            .features
            .filelist
            .workflow
            .pending_index_completion_notices
            .remove(&request_id);
    }

    pub(super) fn apply_incremental_empty_query_results(&mut self) {
        self.pipeline_owner()
            .apply_incremental_empty_query_results();
    }

    pub(super) fn maybe_refresh_incremental_search(&mut self) {
        self.pipeline_owner().maybe_refresh_incremental_search();
    }

    pub(super) fn should_refresh_incremental_search(&self) -> bool {
        let build = &self.shell.indexing.build;
        let current_len =
            if build.live_results_only && !self.should_track_incremental_filtered_entries() {
                build.live_len()
            } else {
                build.filtered_len()
            };
        self.should_refresh_incremental_search_at(current_len)
    }

    pub(super) fn should_refresh_incremental_search_at(&self, current_len: usize) -> bool {
        let delta = current_len.saturating_sub(self.shell.indexing.last_search_snapshot_len);
        if delta == 0 {
            return false;
        }
        if self.shell.indexing.in_progress {
            if delta < Self::INCREMENTAL_SEARCH_MIN_DELTA_DURING_INDEX {
                return false;
            }
            return self
                .shell
                .indexing
                .last_incremental_results_refresh
                .elapsed()
                >= Self::INCREMENTAL_SEARCH_REFRESH_INTERVAL_DURING_INDEX;
        }
        self.shell
            .indexing
            .last_incremental_results_refresh
            .elapsed()
            >= Self::INCREMENTAL_SEARCH_REFRESH_INTERVAL
    }

    pub(super) fn apply_entry_filters(&mut self, keep_scroll_position: bool) {
        self.pipeline_owner()
            .apply_entry_filters(keep_scroll_position);
    }
}

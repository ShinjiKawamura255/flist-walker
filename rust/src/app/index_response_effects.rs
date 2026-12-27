use super::index_coordinator::{IndexCoordinator, IndexResponseRoute};
use super::tab_state::TabResourceTransition;
use super::{FlistWalkerApp, IndexResponse, PendingActiveIndexFinish};
use crate::walker_runtime::walker_truncated_notice;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IndexResponseLoopControl {
    Continue,
    Break,
}

pub(super) struct RoutedIndexResponse {
    pub(super) route: IndexResponseRoute,
    pub(super) response: IndexResponse,
    #[cfg(test)]
    pub(super) active_mailbox_blocked: bool,
    #[cfg(test)]
    pub(super) from_shared_response_queue: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IndexResponseApplicationEffect {
    pub(super) processed_messages: usize,
    pub(super) index_progress: bool,
    pub(super) priority_routed: bool,
    pub(super) control: IndexResponseLoopControl,
}

impl IndexResponseApplicationEffect {
    pub(super) const fn continue_after_message(index_progress: bool) -> Self {
        Self {
            processed_messages: 1,
            index_progress,
            priority_routed: false,
            control: IndexResponseLoopControl::Continue,
        }
    }

    const fn break_after_message(processed_messages: usize) -> Self {
        Self {
            processed_messages,
            index_progress: false,
            priority_routed: false,
            control: IndexResponseLoopControl::Break,
        }
    }

    #[cfg(test)]
    const fn priority_routed() -> Self {
        Self {
            processed_messages: 0,
            index_progress: false,
            priority_routed: true,
            control: IndexResponseLoopControl::Continue,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IndexFrameCompletionEffect {
    DispatchIndexQueue,
}

pub(super) struct IndexResponseApplicationOwner<'a> {
    app: &'a mut FlistWalkerApp,
}

impl<'a> IndexResponseApplicationOwner<'a> {
    pub(super) fn new(app: &'a mut FlistWalkerApp) -> Self {
        Self { app }
    }

    pub(super) fn prepare_frame(&mut self) -> bool {
        self.app.retry_index_recovery_reclamation();
        if !self.app.retry_pending_stale_build_reclaim() {
            return false;
        }
        if let Some(response) = self.app.shell.indexing.pending_replace_all.take() {
            if !self.app.try_apply_replace_all_response(response) {
                return false;
            }
        }
        self.app.retry_pending_active_root_change();
        self.app.retry_pending_active_index_build_reclaim();
        self.app.retry_pending_background_index_finish();
        self.app.retry_pending_tab_activation();
        self.app
            .shell
            .indexing
            .release_published_terminal_inflight();
        true
    }

    pub(super) fn apply(&mut self, routed: RoutedIndexResponse) -> IndexResponseApplicationEffect {
        let route = routed.route;
        #[cfg(test)]
        let active_mailbox_blocked = routed.active_mailbox_blocked;
        #[cfg(test)]
        let from_shared_response_queue = routed.from_shared_response_queue;
        let response = routed.response;
        let request_id = IndexCoordinator::response_request_id(&response);
        if IndexCoordinator::is_terminal_response(&response) {
            self.app
                .shell
                .indexing
                .inflight_requests
                .remove(&request_id);
        }

        #[cfg(test)]
        let response = match self.defer_injected_response(
            route,
            response,
            from_shared_response_queue,
            active_mailbox_blocked,
        ) {
            Ok(response) => response,
            Err(effect) => return effect,
        };

        if matches!(&response, IndexResponse::ReplaceAll { .. }) {
            let accepted = self.app.try_apply_replace_all_response(response);
            return if accepted {
                IndexResponseApplicationEffect::continue_after_message(false)
            } else {
                IndexResponseApplicationEffect::break_after_message(1)
            };
        }

        if matches!(response, IndexResponse::Started { .. }) && route != IndexResponseRoute::Stale {
            self.apply_ignore_rules(request_id, route);
        }
        match route {
            IndexResponseRoute::Background(tab_id) => {
                if let Some(tab_index) = self.app.find_tab_index_by_id(tab_id) {
                    self.app
                        .handle_background_index_response(tab_index, response);
                } else {
                    self.app
                        .discard_filelist_index_completion_notice(request_id);
                    self.app.shell.indexing.cleanup_request(request_id);
                }
                IndexResponseApplicationEffect::continue_after_message(false)
            }
            IndexResponseRoute::Stale => self.apply_stale(request_id, response),
            IndexResponseRoute::Active => self.apply_active(response),
        }
    }

    fn apply_ignore_rules(&mut self, request_id: u64, route: IndexResponseRoute) {
        let shell = &mut self.app.shell;
        let Some(rules) = shell
            .indexing
            .response_mailboxes
            .lock()
            .ok()
            .and_then(|map| map.get(&request_id)?.loaded_rules.get().cloned())
        else {
            return;
        };
        let active = shell.tabs.active_tab_index();
        let index = match route {
            IndexResponseRoute::Active if rules.root.as_ref() == Some(&shell.runtime.root) => {
                active
            }
            IndexResponseRoute::Background(id) => {
                let Some(i) = shell.tabs.iter().position(|t| {
                    t.id == id
                        && t.index_state.pending_index_request_id == Some(request_id)
                        && rules.root.as_ref() == Some(&t.root)
                }) else {
                    return;
                };
                i
            }
            _ => return,
        };
        if let Some(tab) = shell.tabs.get_mut(index) {
            tab.reload_ignore = false;
            tab.ignore_rules = rules.clone();
            if index == active {
                shell.runtime.ignore_list_terms = rules;
            }
        }
    }

    fn apply_stale(
        &mut self,
        request_id: u64,
        response: IndexResponse,
    ) -> IndexResponseApplicationEffect {
        self.app
            .discard_filelist_index_completion_notice(request_id);
        let reclaimed = match response {
            IndexResponse::Batch { entries, .. } | IndexResponse::ReplaceAll { entries, .. } => {
                self.app.stage_stale_data_reclaim(entries)
            }
            IndexResponse::Finished { .. }
            | IndexResponse::Failed { .. }
            | IndexResponse::Canceled { .. } => self.app.stage_stale_terminal_reclaim(request_id),
            IndexResponse::Started { .. } | IndexResponse::Truncated { .. } => true,
        };
        if reclaimed {
            IndexResponseApplicationEffect::continue_after_message(false)
        } else {
            IndexResponseApplicationEffect::break_after_message(1)
        }
    }

    pub(super) fn apply_active(
        &mut self,
        response: IndexResponse,
    ) -> IndexResponseApplicationEffect {
        if matches!(
            &response,
            IndexResponse::Failed { .. } | IndexResponse::Canceled { .. }
        ) && self.app.shell.indexing.deferred_index_search()
        {
            self.app.guard_interrupted_results();
        }
        match response {
            IndexResponse::Started { source, .. } => {
                if !self.app.collecting_filelist_only() {
                    // Keep a Walker's scope until discovery actually finds a list.
                    if self.app.shell.indexing.build.enabling_filelist
                        && matches!(source, crate::indexer::IndexSource::FileList(_))
                    {
                        self.app.shell.runtime.include_files = true;
                        self.app.shell.runtime.include_dirs = true;
                        self.app.mark_ui_state_dirty();
                    }
                    self.app.shell.indexing.build.index.source = source;
                }
                self.app.refresh_status_line();
                IndexResponseApplicationEffect::continue_after_message(false)
            }
            IndexResponse::Batch {
                request_id,
                entries,
            } => {
                if self.app.shell.indexing.build.filelist_reload {
                    self.app
                        .shell
                        .indexing
                        .background_states
                        .entry(request_id)
                        .or_default()
                        .entries
                        .extend(entries.into_iter().map(crate::app::Entry::from));
                    return IndexResponseApplicationEffect::continue_after_message(false);
                }
                self.app.queue_index_batch(request_id, entries);
                IndexResponseApplicationEffect::continue_after_message(true)
            }
            IndexResponse::ReplaceAll { .. } => unreachable!("replace-all handled before route"),
            IndexResponse::Finished { request_id, source } => {
                if !self
                    .app
                    .stage_promoted_background_finalization(request_id, source.clone())
                {
                    self.app.shell.indexing.pending_finish =
                        Some(PendingActiveIndexFinish { request_id, source });
                    self.app.shell.indexing.in_progress = false;
                }
                IndexResponseApplicationEffect::break_after_message(0)
            }
            IndexResponse::Failed { request_id, error } => {
                let creation_only = self.app.collecting_filelist_only();
                if !creation_only {
                    if let Some(tab) = self.app.current_tab_id() {
                        self.app.shell.indexing.suspend_index_retry(tab);
                    }
                }
                self.app
                    .shell
                    .features
                    .filelist
                    .workflow
                    .pending_after_index = None;
                self.app
                    .discard_filelist_index_completion_notice(request_id);
                self.app.set_notice(format!("Indexing failed: {error}"));
                self.app
                    .shell
                    .indexing
                    .apply_resource_transition(if creation_only {
                        TabResourceTransition::Cancel
                    } else {
                        TabResourceTransition::Failure
                    });
                self.app.shell.indexing.settle_active_terminal_state();
                self.app.shell.indexing.build_reclaim_pending = true;
                self.app.shell.indexing.build_reclaim_request_id = Some(request_id);
                self.app.try_retire_active_index_build_resources();
                IndexResponseApplicationEffect::continue_after_message(false)
            }
            IndexResponse::Canceled { request_id } => {
                if let Some((tab_id, root)) = self
                    .app
                    .current_tab_id()
                    .map(|tab_id| (tab_id, self.app.shell.runtime.root.clone()))
                {
                    if let Some(notice) = self
                        .app
                        .take_filelist_index_completion_notice(request_id, tab_id, &root)
                    {
                        self.app.set_notice(notice);
                    }
                }
                self.app
                    .shell
                    .indexing
                    .apply_resource_transition(TabResourceTransition::Cancel);
                self.app.shell.indexing.settle_active_terminal_state();
                self.app.shell.indexing.build_reclaim_pending = true;
                self.app.shell.indexing.build_reclaim_request_id = Some(request_id);
                self.app.try_retire_active_index_build_resources();
                IndexResponseApplicationEffect::continue_after_message(false)
            }
            IndexResponse::Truncated { limit, .. } => {
                self.app.set_notice(walker_truncated_notice(limit));
                IndexResponseApplicationEffect::continue_after_message(false)
            }
        }
    }

    #[cfg(test)]
    fn defer_injected_response(
        &mut self,
        route: IndexResponseRoute,
        response: IndexResponse,
        from_shared_response_queue: bool,
        active_mailbox_blocked: bool,
    ) -> Result<IndexResponse, IndexResponseApplicationEffect> {
        let stale_payload = matches!(route, IndexResponseRoute::Stale)
            && matches!(
                &response,
                IndexResponse::Batch { .. } | IndexResponse::ReplaceAll { .. }
            );
        if from_shared_response_queue
            && self.app.shell.indexing.pending_request_id.is_some()
            && (matches!(route, IndexResponseRoute::Background(_)) || stale_payload)
        {
            self.app
                .shell
                .indexing
                .deferred_non_active_responses
                .push_back(response);
            return Err(IndexResponseApplicationEffect::priority_routed());
        }
        if from_shared_response_queue
            && matches!(route, IndexResponseRoute::Active)
            && matches!(
                &response,
                IndexResponse::Batch { .. } | IndexResponse::ReplaceAll { .. }
            )
            && active_mailbox_blocked
        {
            self.app.shell.indexing.deferred_response = Some(response);
            return Err(IndexResponseApplicationEffect::break_after_message(0));
        }
        Ok(response)
    }

    // Started may still be in the mailbox when there is no carryover.
    // Older Walker rows keep the post-finish quota if a terminal is ready.
    pub(super) fn single_stream_request(&self) -> Option<u64> {
        let index = &self.app.shell.indexing;
        let id = index.pending_request_id?;
        (index.in_progress
            && index.request_tabs.len() == 1
            && index.request_tabs.contains_key(&id)
            && !index.is_superseded_request(id)
            && index.pending_finish.is_none()
            && !index.build.filelist_reload
            && !index.build.creation_only
            && !index.background_states.contains_key(&id)
            && !index.background_finalizations.contains_key(&id)
            && (index.build.pending_entries.is_empty()
                || (index.pending_entries_request_id == Some(id)
                    && matches!(index.build.index.source, super::IndexSource::Walker)
                    && !index.mailbox_has_terminal(id))))
        .then_some(id)
    }

    pub(super) fn drain_before_refill(
        &mut self,
        frame_start: Instant,
        frame_budget: Duration,
        entries_left: usize,
    ) -> usize {
        let indexing = &self.app.shell.indexing;
        let Some(id) = indexing.pending_request_id else {
            return 0;
        };
        let before = indexing.build.pending_entries.len();
        if before == 0
            || indexing.pending_finish.is_some()
            || indexing.pending_entries_request_id != Some(id)
        {
            return 0;
        }
        self.app.drain_queued_index_entries_with_budget(
            id,
            frame_start,
            frame_budget,
            entries_left,
        );
        before - self.app.shell.indexing.build.pending_entries.len()
    }

    pub(super) fn complete_frame(
        &mut self,
        frame_start: Instant,
        frame_budget: Duration,
        mut has_index_progress: bool,
        max_index_entries: usize,
        max_post_finish_entries: usize,
        drained_walker: bool,
    ) -> IndexFrameCompletionEffect {
        if let Some(request_id) = self.app.shell.indexing.pending_request_id {
            let remaining_budget = frame_budget.saturating_sub(frame_start.elapsed());
            let consumed =
                if max_index_entries == 0 || self.app.shell.indexing.build.filelist_reload {
                    // Even after tab promotion the replacement stays private until Finished.
                    false
                } else if remaining_budget.is_zero() {
                    !drained_walker
                        && self
                            .app
                            .drain_queued_index_entries(request_id, max_index_entries.min(32))
                } else {
                    let max_entries = if self.app.shell.indexing.pending_finish.is_some() {
                        max_post_finish_entries.min(max_index_entries)
                    } else {
                        max_index_entries
                    };
                    self.app.drain_queued_index_entries_with_budget(
                        request_id,
                        Instant::now(),
                        remaining_budget,
                        max_entries,
                    )
                };
            has_index_progress |= consumed;
        }

        let finished_current_request = self.app.try_finish_active_index_after_pending_drain();
        if !finished_current_request
            && self.app.shell.indexing.pending_finish.is_none()
            && !self.app.collecting_filelist_only()
            && has_index_progress
        {
            if self.app.shell.runtime.query_state.query.trim().is_empty() {
                self.app.apply_incremental_empty_query_results();
            } else {
                self.app.maybe_refresh_incremental_search();
            }
        }
        IndexFrameCompletionEffect::DispatchIndexQueue
    }
}

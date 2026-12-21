use super::index_coordinator::IndexCoordinator;
use super::IndexResponse;

pub(super) const ACTIVE_MAILBOX_QUOTA: usize = 48;
pub(super) const WARM_MAILBOX_QUOTA: usize = 8;

pub(super) struct ArbitratedIndexResponse {
    pub(super) response: IndexResponse,
    pub(super) prepared: Option<Box<super::index_mailbox::PreparedBatch>>,
    #[cfg(test)]
    pub(super) from_shared_response_queue: bool,
}

#[derive(Default)]
pub(super) struct FrameMailboxArbitrator {
    active_processed: usize,
    warm_processed: usize,
}

impl FrameMailboxArbitrator {
    pub(super) fn try_next(
        &mut self,
        coordinator: &mut IndexCoordinator,
        active_mailbox_blocked: bool,
        prepared_limit: usize,
    ) -> Option<ArbitratedIndexResponse> {
        #[cfg(test)]
        if let Some(response) = Self::try_injected_response(coordinator) {
            coordinator.record_mailbox_selection_for_test(IndexCoordinator::response_request_id(
                &response.response,
            ));
            return Some(response);
        }

        let active_request_id = coordinator.active_request_id();
        let warm_request_id = coordinator.warm_request_id();

        let selected = if self.active_processed < ACTIVE_MAILBOX_QUOTA && !active_mailbox_blocked {
            active_request_id.and_then(|request_id| {
                let limit = self.active_prepared_limit(coordinator, request_id, prepared_limit);
                coordinator
                    .try_recv_mailbox(request_id, limit)
                    .map(|response| {
                        self.active_processed = self.active_processed.saturating_add(1);
                        (request_id, response)
                    })
            })
        } else {
            None
        }
        .or_else(|| {
            if self.warm_processed >= WARM_MAILBOX_QUOTA || warm_request_id == active_request_id {
                return None;
            }
            warm_request_id.and_then(|request_id| {
                coordinator
                    .try_recv_mailbox(request_id, usize::MAX)
                    .map(|response| {
                        self.warm_processed = self.warm_processed.saturating_add(1);
                        (request_id, response)
                    })
            })
        })
        .or_else(|| {
            let mut remaining_request_ids = coordinator
                .tracked_request_ids()
                .filter(|request_id| {
                    Some(*request_id) != active_request_id && Some(*request_id) != warm_request_id
                })
                .collect::<Vec<_>>();
            remaining_request_ids.sort_unstable();
            remaining_request_ids.into_iter().find_map(|request_id| {
                coordinator
                    .try_recv_mailbox(request_id, usize::MAX)
                    .map(|response| (request_id, response))
            })
        })?;

        #[cfg(test)]
        coordinator.record_mailbox_selection_for_test(selected.0);
        Some(ArbitratedIndexResponse {
            response: selected.1.response,
            prepared: selected.1.prepared,
            #[cfg(test)]
            from_shared_response_queue: false,
        })
    }

    fn active_prepared_limit(
        &self,
        coordinator: &mut IndexCoordinator,
        id: u64,
        frame_limit: usize,
    ) -> usize {
        if coordinator.superseded_request_ids.contains(&id) {
            return usize::MAX;
        }
        let build = &mut coordinator.build;
        // Let drain_before_refill process older rows first. It can retry
        // admission in this frame with the remaining budget.
        if coordinator.pending_entries_request_id == Some(id) && !build.pending_entries.is_empty() {
            return 0;
        }
        let tail = build.borrowed_tail_len();
        if tail == 0
            || !matches!(build.index.source, super::IndexSource::FileList(_))
            || build.try_join_search_prefix()
        {
            return frame_limit;
        }
        // While search reads the prefix, spread the bounded suffix across
        // frames. Leave a batch that won't fit in its original mailbox slot:
        // falling back to raw rows would discard the worker's filtering and
        // force all following batches through the same GUI backlog.
        if self.active_processed > 0 {
            0
        } else {
            frame_limit.min(super::pipeline::MAX_PENDING_INDEX_ENTRIES.saturating_sub(tail))
        }
    }

    #[cfg(test)]
    fn try_injected_response(
        coordinator: &mut IndexCoordinator,
    ) -> Option<ArbitratedIndexResponse> {
        if let Some(response) = coordinator.deferred_response.take() {
            return Some(ArbitratedIndexResponse {
                response,
                prepared: None,
                from_shared_response_queue: false,
            });
        }
        if let Ok(response) = coordinator.rx.try_recv() {
            return Some(ArbitratedIndexResponse {
                response,
                prepared: None,
                from_shared_response_queue: true,
            });
        }
        coordinator
            .deferred_non_active_responses
            .pop_front()
            .map(|response| ArbitratedIndexResponse {
                response,
                prepared: None,
                from_shared_response_queue: false,
            })
    }
}

//! Send the first page through the ordinary mailbox until the visible
//! rows cover the viewport. The producer builds the complete arrays and
//! publishes their actual lengths. Only the producer waits for a transfer.
use super::*;
use crate::app::tab_state::TabBuildPayload;
use crate::app::ResultSortMode;
use std::time::{Duration, Instant};

const FIRST: usize = crate::app::index_worker::FILELIST_BATCH_SIZE;
const MIN_ROWS: usize = 128 * FIRST;
// Bound the duplicated prefix even when the filter rejects every row.
const MAX_PAGE_ROWS: usize = 4 * FIRST;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Building,
    Requested,
    Declined,
    Accepted,
}

pub(in crate::app::index_mailbox) struct Offer {
    plan: Arc<FileListPlan>,
    phase: Phase,
    raw: usize,
    sent: usize,
    reported: usize,
    visible: usize,
    ready: Option<Box<TabBuildPayload>>,
}

pub(in crate::app) struct Assembly {
    mailbox: Arc<IndexResponseMailbox>,
    build: Box<TabBuildPayload>,
    page_limit: usize,
}

// Only the producer owns the job, including while it awaits a handoff.
// Decoder failures, cancellation and early EOF must also disarm the offer.
impl Drop for Assembly {
    fn drop(&mut self) {
        let retired = self
            .mailbox
            .state
            .lock()
            .ok()
            .and_then(|mut s| s.assembly.take());
        drop(retired);
    }
}

impl Assembly {
    pub(in crate::app) fn start(
        mailbox: &Arc<IndexResponseMailbox>,
        builder: &FileListBuilder,
        entries: &[IndexEntry],
        rows: usize,
        current: impl Fn() -> bool,
    ) -> Result<Option<Self>, ()> {
        let Some(limit) = mailbox.state.lock().map_err(|_| ())?.first_page else {
            return Ok(None);
        };
        if rows < MIN_ROWS
            || entries.len() != FIRST
            || !(1..=FIRST).contains(&limit)
            || entries.iter().any(|e| e.path.as_os_str().len() > 256)
        {
            return Ok(None);
        }
        let Some(batch) = builder.prepare(entries, current)? else {
            return Ok(None);
        };
        let (visible, page_limit) = if batch.plan.needs_candidates() {
            (batch.visible.len(), limit)
        } else {
            (FIRST, 0)
        };
        let mut build = Box::<TabBuildPayload>::default();
        if build.index.entries.try_reserve_exact(rows).is_err() {
            return Ok(None);
        }
        batch.append_rows(&mut build, false, entries.to_vec());
        let mut state = mailbox.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }
        if state.first_page.is_none() {
            return Ok(None);
        }
        state.assembly = Some(Box::new(Offer {
            plan: builder.plan.clone(),
            phase: Phase::Building,
            raw: FIRST,
            sent: FIRST,
            reported: FIRST,
            visible,
            ready: None,
        }));
        Ok(Some(Self {
            mailbox: mailbox.clone(),
            build,
            page_limit,
        }))
    }

    pub(in crate::app) fn needs_page(&self) -> bool {
        self.build.filtered_len() < self.page_limit
    }

    // A plain unfiltered stream only moves the decoded paths.
    pub(in crate::app) fn has_preparation_work(&self) -> bool {
        self.build.filtered_len() != 0 || self.build.entry_kind_cache.hints.len() >= FIRST / 2
    }

    pub(in crate::app) fn stop_requested(&self) -> bool {
        self.mailbox.state.lock().is_ok_and(|s| {
            s.assembly
                .as_ref()
                .is_some_and(|a| a.phase != Phase::Building)
        })
    }

    pub(in crate::app) fn append(
        &mut self,
        batch: PreparedBatch,
        entries: Vec<impl Into<Entry>>,
    ) -> Result<bool, ()> {
        let mailbox = &self.mailbox;
        let extend_page = self.needs_page();
        let track = batch.plan.needs_candidates();
        batch.append_rows(&mut self.build, track, entries);
        let mut state = mailbox.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }
        let offer = state.assembly.as_mut().ok_or(())?;
        offer.raw = self.build.live_len();
        offer.visible = if track {
            self.build.filtered_len()
        } else {
            offer.raw
        };
        let requested = offer.phase != Phase::Building;
        if extend_page {
            // These rows also go straight to the ordinary mailbox. Do
            // not report the new count until the GUI has consumed them.
            offer.sent = offer.raw;
            offer.reported = offer.raw;
            return Ok(requested || (offer.sent >= MAX_PAGE_ROWS && self.needs_page()));
        }
        let wake = state.take_repaint();
        drop(state);
        if let Some(ctx) = wake {
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
        Ok(requested)
    }

    // Exchange the worker arrays for the small, already displayed page.
    // The GUI never waits. If it cannot accept, resume the normal stream.
    pub(in crate::app) fn finish(
        mut self,
        current: impl Fn() -> bool,
    ) -> Result<Option<(Vec<Entry>, usize)>, ()> {
        let mailbox = &self.mailbox;
        let mut state = mailbox.state.lock().map_err(|_| ())?;
        let offer = state.assembly.as_mut().ok_or(())?;
        offer.ready = Some(std::mem::take(&mut self.build));
        let wake = state.take_repaint();
        drop(state);
        if let Some(ctx) = wake {
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
        let start = Instant::now();
        loop {
            if !current() {
                return Err(());
            }
            let mut state = mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            let offer = state.assembly.as_mut().ok_or(())?;
            if offer.phase == Phase::Accepted {
                // The worker drops the small buffers returned by the GUI.
                return Ok(None);
            }
            if offer.phase == Phase::Declined || start.elapsed() >= Duration::from_millis(100) {
                offer.phase = Phase::Declined;
                let build = offer.ready.as_mut().ok_or(())?;
                return Ok(Some((std::mem::take(&mut build.index.entries), offer.sent)));
            }
            // Same bounded cancellation check as a full mailbox.
            drop(
                mailbox
                    .space_available
                    .wait_timeout(state, Duration::from_millis(1))
                    .map_err(|_| ())?,
            );
        }
    }
}

impl IndexResponseMailbox {
    pub(in crate::app) fn allow_assembly(&self, limit: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.first_page = Some(limit);
        }
    }

    pub(in crate::app) fn decline_assembly(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.first_page = None;
            if let Some(offer) = state.assembly.as_mut() {
                if offer.phase != Phase::Accepted {
                    offer.phase = Phase::Declined;
                    drop(state);
                    self.space_available.notify_one();
                }
            }
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn assembly_progress_for_test(&self) -> Option<(usize, usize)> {
        let state = self.state.lock().ok()?;
        state.assembly.as_ref().map(|a| (a.raw, a.visible))
    }

    #[cfg(test)]
    pub(in crate::app) fn assembling(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.assembly.is_some())
    }
}

impl Offer {
    fn pending(&self) -> bool {
        matches!(self.phase, Phase::Building | Phase::Requested)
    }

    // Coalesce producer updates between GUI polls. This is the normal
    // frame quota worth of completed work, with no queued row payload.
    pub(in crate::app::index_mailbox) fn progress_due(&self) -> bool {
        self.phase == Phase::Building
            && self.raw.saturating_sub(self.reported)
                >= crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES
    }
    pub(in crate::app::index_mailbox) fn needs_wake(&self) -> bool {
        self.ready.is_some() && self.pending()
    }
}

impl FlistWalkerApp {
    fn assembly_mailbox(&self) -> Option<(u64, Arc<IndexResponseMailbox>)> {
        let index = &self.shell.indexing;
        let id = index.pending_request_id?;
        if !index.in_progress
            || index.is_superseded_request(id)
            || index.request_tabs.get(&id).copied() != self.current_tab_id()
            || !matches!(index.build.index.source, IndexSource::FileList(_))
        {
            return None;
        }
        Some((id, index.response_mailboxes.lock().ok()?.get(&id)?.clone()))
    }

    fn assembly_needs_search(&self) -> bool {
        let runtime = &self.shell.runtime;
        crate::app::result_policy::needs_search_worker(
            &runtime.query_state.query,
            runtime.result_sort_mode,
            runtime.result_sort_scope,
        )
    }

    // Search must cover the entire prefix already shown, even if a tab
    // switch or changed policy put the remaining rows back on the stream.
    pub(in crate::app) fn request_assembly_for_search(&mut self) -> bool {
        if !self.assembly_needs_search() {
            return false;
        }
        let Some((id, mailbox)) = self.assembly_mailbox() else {
            return false;
        };
        let build = &self.shell.indexing.build;
        let shown = build.assembled_rows(Some(id)).unwrap_or(0);
        let requested = mailbox.state.lock().is_ok_and(|mut state| {
            if state.closed {
                return false;
            }
            let Some(offer) = state.assembly.as_mut().filter(|o| o.pending()) else {
                return false;
            };
            offer.phase = Phase::Requested;
            true
        });
        if !requested && build.live_len() >= shown {
            return false;
        }
        let shown = shown.max(build.live_len());
        self.shell.search.clear_active_request_state();
        self.clear_active_sort_request();
        self.shell.indexing.build.assembled_count = Some((id, shown));
        self.shell.indexing.search_resume_pending = true;
        true
    }

    fn finish_assembly_replay(&mut self, id: u64) {
        let index = &mut self.shell.indexing;
        if index
            .build
            .assembled_rows(Some(id))
            .is_none_or(|n| index.build.live_len() < n)
        {
            return;
        }
        index.build.assembled_count = None;
        if index.search_resume_pending && self.assembly_needs_search() {
            self.enqueue_search_request();
        }
    }

    // Input can request the prefix after the normal event poll. Let the
    // worker run while widgets finish, then check once without waiting.
    pub(in crate::app) fn resume_ready_filelist_search(&mut self) {
        let index = &self.shell.indexing;
        if index.search_resume_pending && index.build.assembled_count.is_some() {
            self.poll_filelist_assembly();
        }
    }

    pub(in crate::app) fn poll_filelist_assembly(&mut self) {
        let Some((request_id, mailbox)) = self.assembly_mailbox() else {
            return;
        };
        let Ok(mut state) = mailbox.state.lock() else {
            return;
        };
        if state.closed {
            return;
        }
        let limit = state.first_page.unwrap_or_default();
        let Some(offer) = state.assembly.as_mut().filter(|o| o.pending()) else {
            drop(state);
            self.finish_assembly_replay(request_id);
            return;
        };
        let index = &self.shell.indexing;
        let build = &index.build;
        if build.live_len() < offer.sent {
            return;
        }
        let track = offer.plan.needs_candidates();
        if !offer.plan.compatible(self)
            || build.live_len() != offer.sent
            || build.search_prefix_in_use()
            || !build.prefix().is_empty()
            || build.filtered_prefix.is_some()
            || self.active_entry_filter_pending()
            || (track && !self.incremental_entry_filter_current())
            || self.shell.runtime.limit > limit
        {
            offer.phase = Phase::Declined;
            drop(state);
            mailbox.space_available.notify_one();
            return;
        }
        let search = self.assembly_needs_search();
        let build = &mut self.shell.indexing.build;
        if let Some(ready) = offer.ready.as_mut() {
            std::mem::swap(&mut build.index.entries, &mut ready.index.entries);
            std::mem::swap(
                &mut build.incremental_filtered_entries,
                &mut ready.incremental_filtered_entries,
            );
            std::mem::swap(
                &mut build.entry_kind_cache.hints,
                &mut ready.entry_kind_cache.hints,
            );
            offer.phase = Phase::Accepted;
            #[cfg(test)]
            mailbox.update_perf(|p| p.entries_emitted += offer.raw - offer.sent);
            build.assembled_count = None;
            drop(state);
            mailbox.space_available.notify_one();
            if track {
                self.mark_incremental_entry_filter_current();
            }
            if search {
                self.enqueue_search_request();
            } else {
                self.apply_incremental_empty_query_results();
            }
        } else if search || self.shell.runtime.result_sort_mode != ResultSortMode::Score {
            // A shown-only sort keeps the user's sorted page during indexing.
            // Only an all-match sort or a nonempty query needs a search.
            offer.phase = Phase::Requested;
        } else if build.live_results_only
            && (build.assembled_count != Some((request_id, offer.raw))
                || self.shell.runtime.total_match_count != offer.visible)
        {
            offer.reported = offer.raw;
            build.assembled_count = Some((request_id, offer.raw));
            let visible = offer.visible;
            drop(state);
            self.shell.runtime.set_total_match_count(visible);
            self.refresh_status_line();
        }
    }
}

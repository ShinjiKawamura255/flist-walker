//! Send at most four raw frames through the ordinary mailbox, then fill
//! remaining display slots with selected rows. The producer builds the
//! complete arrays and publishes their actual lengths. Only it may wait.
use super::*;
use crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES;
use crate::app::tab_state::{ReplayRows, TabBuildPayload};
use crate::app::ResultSortMode;
use std::time::{Duration, Instant};

const FIRST: usize = crate::app::index_worker::FILELIST_BATCH_SIZE;
const MIN_ROWS: usize = 128 * FIRST;
// Bound the duplicated prefix even when the filter rejects every row.
const MAX_PAGE_ROWS: usize = 4 * FIRST;

const READER_LIMIT: Duration = Duration::from_millis(100);

// Unlike a filtered loan, the raw loan has no separate backing index.
// Keep slots available for real progress during a slow search. Admit the
// helper pipeline immediately, then spread the rest over the existing reader
// deadline. A returned prefix or a tail that fits through EOF needs no pacing.
fn raw_tail_room(free: usize, age: Duration) -> usize {
    const START: usize = 4 * FIRST;
    if free <= MAX_PENDING_INDEX_ENTRIES {
        return free;
    }
    let rest = MAX_PENDING_INDEX_ENTRIES - START;
    START + rest * age.min(READER_LIMIT).as_millis() as usize / READER_LIMIT.as_millis() as usize
}

#[test]
fn tc_151_prepared_filelist_raw_loan_preserves_slots_for_progress_while_reading() {
    let limit = MAX_PENDING_INDEX_ENTRIES;
    assert_eq!(raw_tail_room(limit, Duration::ZERO), limit);
    assert_eq!(raw_tail_room(17, Duration::ZERO), 17);
    let free = 2 * limit;
    let initial = raw_tail_room(free, Duration::ZERO);
    assert!((3 * FIRST..limit).contains(&initial));
    let middle = raw_tail_room(free, Duration::from_millis(50));
    assert!(middle > initial && middle < limit);
    assert_eq!(raw_tail_room(free, Duration::from_millis(100)), limit);
    assert_eq!(raw_tail_room(free, Duration::MAX), limit);
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Building,
    // Unobserved progress while the sole Warm tab owns this request.
    Warm,
    // Each loan covers every candidate through its publication batch.
    // A packed stream can rejoin a cancelled loan and lend a newer prefix.
    Lend,
    Searching,
    Requested,
    Declined,
    Accepted,
}

pub(in crate::app::index_mailbox) struct Offer {
    plan: Arc<FileListPlan>,
    phase: Phase,
    raw: usize,
    packed: bool,
    sent: usize,
    page_tail: Vec<Entry>,
    reported: usize,
    last_count_update: Option<Instant>,
    snapshot: Option<Arc<Vec<Entry>>>,
    visible: usize,
    ready: Option<Box<TabBuildPayload>>,
}

pub(in crate::app) struct Assembly {
    mailbox: Arc<IndexResponseMailbox>,
    build: Box<TabBuildPayload>,
    page_limit: usize,
    // The original index owns these consecutive, fully accepted packed
    // rows. Their position is between the lent prefix and the bounded tail.
    packed_run: std::ops::Range<usize>,
    raw_loan_at: Option<Instant>,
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
            packed: false,
            sent: FIRST,
            page_tail: Vec::new(),
            reported: FIRST,
            last_count_update: None,
            snapshot: None,
            visible,
            ready: None,
        }));
        Ok(Some(Self {
            mailbox: mailbox.clone(),
            build,
            page_limit,
            packed_run: 0..0,
            raw_loan_at: None,
        }))
    }

    pub(in crate::app) fn needs_page(&self) -> bool {
        self.build.live_len() < MAX_PAGE_ROWS && self.page_incomplete()
    }

    pub(in crate::app) fn page_incomplete(&self) -> bool {
        self.page_limit != 0 && self.build.filtered_len() + self.packed_run.len() < self.page_limit
    }

    // A plain unfiltered stream only moves the decoded paths.
    pub(in crate::app) fn has_preparation_work(&self) -> bool {
        self.build.filtered_len() != 0 || self.build.entry_kind_cache.hints.len() >= FIRST / 2
    }

    fn record_packed_run(&mut self, batch: &mut PreparedBatch, rows: usize) {
        let Some(prefix) = self.build.filtered_prefix.as_ref() else {
            return;
        };
        let base = self.build.live_len();
        // The first exclusion, gap or ordinary tail ends this run.
        // In-flight rows are charged against this same allocation on entry.
        // A late loan can hand the bounded tail to the GUI even if a
        // slow reader has not released the prefix. Starting a new range
        // here would instead force a replay of the entire raw index.
        let remaining = self.build.index.entries.capacity().saturating_sub(base);
        let free = prefix.capacity() - prefix.len();
        if rows != FIRST
            || (self.packed_run.is_empty()
                && remaining.min(free) < rows + MAX_PENDING_INDEX_ENTRIES)
            || batch.visible.len() != rows
            || !self.build.incremental_filtered_entries.is_empty()
            || (!self.packed_run.is_empty() && self.packed_run.end != base)
            || free < self.packed_run.len() + rows
        {
            return;
        }
        if self.packed_run.is_empty() {
            self.packed_run.start = base;
        }
        self.packed_run.end = base + rows;
        batch.visible.clear();
    }

    fn join_candidates(&mut self, current: &impl Fn() -> bool) -> Result<bool, ()> {
        if self.packed_run.is_empty() {
            let joined = self.build.try_join_search_prefix();
            if joined {
                self.raw_loan_at = None;
            }
            return Ok(joined);
        }
        // Recover the allocation without appending later rows ahead of the
        // run. Only the producer does this work, outside the mailbox lock.
        let build = &mut self.build;
        let mut tail = std::mem::take(&mut build.incremental_filtered_entries);
        if !build.try_join_search_prefix() {
            build.incremental_filtered_entries = tail;
            return Ok(false);
        }
        let rows = &build.index.entries[std::mem::take(&mut self.packed_run)];
        for chunk in rows.chunks(FIRST) {
            if !current() {
                return Err(());
            }
            build.incremental_filtered_entries.extend_from_slice(chunk);
        }
        build.incremental_filtered_entries.append(&mut tail);
        Ok(true)
    }

    // Include frames already sent to the helper. The worker rejoins the
    // allocation once the reader releases it. Never wait on a GUI frame.
    pub(in crate::app) fn wait_for_room(
        &mut self,
        inflight: usize,
        current: impl Fn() -> bool,
    ) -> Result<bool, ()> {
        if self.build.filtered_prefix.is_none() && self.build.search_prefix.is_none() {
            return Ok(true);
        }
        self.wait_for_reader(Some(inflight), &current)
    }

    // During assembly there is room for a bounded tail. At handoff the
    // entire packed run must already be in the returned candidate array.
    fn wait_for_reader(
        &mut self,
        inflight: Option<usize>,
        current: &impl Fn() -> bool,
    ) -> Result<bool, ()> {
        let start = self.raw_loan_at.unwrap_or_else(Instant::now);
        while !self.join_candidates(current)? {
            // Pacing reaches full capacity at the deadline. Evaluate both
            // decisions at the same instant, even across a lock wait.
            let age = start.elapsed();
            // Charge the ordinary tail and the helper's outstanding frames
            // once. Near EOF the lent Vec may fit all remaining rows but
            // have less than a full tail's worth of unused space.
            if inflight.is_some_and(|n| {
                let pending = self.build.borrowed_tail_len() + n;
                if let Some(prefix) = &self.build.search_prefix {
                    return pending <= raw_tail_room(prefix.capacity() - prefix.len(), age);
                }
                pending <= MAX_PENDING_INDEX_ENTRIES
                    && self.build.filtered_prefix.as_ref().is_some_and(|prefix| {
                        self.packed_run.len() + pending <= prefix.capacity() - prefix.len()
                    })
            }) {
                return Ok(true);
            }
            if !current() {
                return Err(());
            }
            let mut state = self.mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            let offer = state.assembly.as_mut().ok_or(())?;
            if age >= READER_LIMIT {
                if !self.packed_run.is_empty() {
                    // Replay from the raw index instead of waiting again
                    // or giving an incomplete candidate array to the GUI.
                    offer.phase = Phase::Declined;
                }
                return Ok(false);
            }
            if !offer.pending()
                || (inflight.is_some()
                    && (offer.phase == Phase::Requested
                        || (offer.phase == Phase::Lend && !offer.packed)))
            {
                return Ok(false);
            }
            drop(
                self.mailbox
                    .space_available
                    .wait_timeout(state, Duration::from_millis(1))
                    .map_err(|_| ())?,
            );
        }
        Ok(true)
    }

    pub(in crate::app) fn stop_requested(&self) -> bool {
        self.mailbox
            .state
            .lock()
            .is_ok_and(|s| s.assembly.as_ref().is_some_and(|a| a.stop_requested()))
    }

    // A timeout can fall between an edit and the next admission check.
    // Reuse a returned packed prefix now, without waiting for more input
    // or a reader. Otherwise the ordinary handoff still serves the query.
    pub(in crate::app) fn handoff_on_idle(
        &mut self,
        current: impl Fn() -> bool,
    ) -> Result<bool, ()> {
        if !current() {
            return Err(());
        }
        {
            let state = self.mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            let offer = state.assembly.as_ref().ok_or(())?;
            if offer.phase != Phase::Lend || !offer.packed {
                return Ok(offer.stop_requested());
            }
        }
        // Joining may copy the accepted range and must run outside the lock.
        if !self.join_candidates(&current)? {
            return Ok(self.stop_requested());
        }
        if !current() {
            return Err(());
        }
        let mut state = self.mailbox.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }
        let offer = state.assembly.as_mut().ok_or(())?;
        if offer.phase == Phase::Lend {
            offer.lend(&mut self.build, &mut self.raw_loan_at, true, false);
        }
        let stop = offer.stop_requested();
        let wake = state.take_repaint();
        drop(state);
        if let Some(ctx) = wake {
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
        Ok(stop)
    }

    pub(in crate::app) fn append(
        &mut self,
        batch: PreparedBatch,
        entries: Vec<impl Into<Entry>>,
    ) -> Result<bool, ()> {
        self.append_buffered(batch, entries, 0)
    }

    // True means stop submitting work. Drain any queued replies before
    // acting on the result of the last append. A loan must include them
    // even if no more input arrives to trigger an incremental refresh.
    pub(in crate::app) fn append_buffered(
        &mut self,
        mut batch: PreparedBatch,
        entries: Vec<impl Into<Entry>>,
        queued: usize,
    ) -> Result<bool, ()> {
        let extend_page = self.needs_page();
        let packed = batch.packed;
        let track = batch.plan.needs_candidates();
        // After the last raw mirror, copy only missing display rows. A
        // single match must not keep a whole packed frame alive on replay.
        let mut page_tail = Vec::new();
        if !extend_page && self.page_incomplete() {
            let used = self.build.filtered_len() + self.packed_run.len();
            page_tail.extend(
                batch
                    .visible
                    .iter()
                    .take(self.page_limit - used)
                    .map(|row| Entry::new(row.path.to_path_buf(), row.kind)),
            );
        }
        if packed {
            self.record_packed_run(&mut batch, entries.len());
        }
        batch.append_rows(&mut self.build, track, entries);
        let mailbox = &self.mailbox;
        let mut state = mailbox.state.lock().map_err(|_| ())?;
        if state.closed {
            return Err(());
        }
        let remaining = self
            .build
            .live_capacity()
            .saturating_sub(self.build.live_len());
        let can_lend = !extend_page && track && self.build.filtered_prefix.is_none();
        let near_end = remaining < 2 * MAX_PENDING_INDEX_ENTRIES;
        let candidates = &self.build.incremental_filtered_entries;
        if queued == 0
            && can_lend
            && !near_end
            && packed
            && candidates.capacity() - candidates.len() < MAX_PENDING_INDEX_ENTRIES
            && state
                .assembly
                .as_ref()
                .is_some_and(|o| o.phase == Phase::Lend)
        {
            // Early input can coincide with the end of a candidate allocation.
            // Grow on the producer, outside the mailbox lock. A concurrent
            // switch, edit or close can revoke the loan before publication.
            drop(state);
            let _ = self
                .build
                .incremental_filtered_entries
                .try_reserve_exact(MAX_PENDING_INDEX_ENTRIES);
            state = mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
        }
        let offer = state.assembly.as_mut().ok_or(())?;
        offer.packed |= packed;
        if !page_tail.is_empty() {
            if offer.page_tail.is_empty() {
                offer.page_tail = page_tail;
            } else {
                offer.page_tail.append(&mut page_tail);
            }
        }
        offer.raw = self.build.live_len();
        offer.visible = if track {
            self.build.filtered_len() + self.packed_run.len()
        } else {
            offer.raw
        };
        // The previous reader may still be releasing the allocation. Keep
        // admitting bounded frames until wait_for_room rejoins the run and
        // tail, even if this edit raced with a batch already in flight.
        let awaiting_prefix = offer.packed
            && (self.build.filtered_prefix.is_some() || self.build.search_prefix.is_some());
        if offer.phase == Phase::Lend && !awaiting_prefix {
            if queued != 0 {
                return Ok(true);
            }
            offer.lend(&mut self.build, &mut self.raw_loan_at, packed, extend_page);
            if offer.phase == Phase::Lend {
                return Ok(false);
            }
        }
        let requested = matches!(offer.phase, Phase::Requested | Phase::Declined);
        if extend_page {
            // These rows also go straight to the ordinary mailbox. Do
            // not report the new count until the GUI has consumed them.
            offer.sent = offer.raw;
            offer.reported = offer.raw;
            return Ok(requested);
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
    ) -> Result<Option<(ReplayRows, usize)>, ()> {
        if self.packed_run.is_empty() {
            self.build.try_join_search_prefix();
        }
        let mailbox = Arc::clone(&self.mailbox);
        let mut state = mailbox.state.lock().map_err(|_| ())?;
        let offer = state.assembly.as_mut().ok_or(())?;
        // Only a dispatched loan can defer the next search to the terminal
        // event. An unclaimed prefix must be searched at handoff instead.
        if offer.snapshot.take().is_some() && offer.phase == Phase::Searching {
            offer.phase = Phase::Requested;
        }
        if !self.packed_run.is_empty() {
            drop(state);
            let joined = self.wait_for_reader(None, &current)?;
            state = mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            if !joined {
                let sent = state.assembly.as_ref().ok_or(())?.sent;
                return Ok(Some((self.build.take_live_rows(), sent)));
            }
        }
        let offer = state.assembly.as_mut().ok_or(())?;
        offer.ready = Some(std::mem::take(&mut self.build));
        let wake = state.take_repaint();
        drop(state);
        if let Some(ctx) = wake {
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
        let mut exchange_start = None;
        loop {
            if !current() {
                return Err(());
            }
            let mut state = mailbox.state.lock().map_err(|_| ())?;
            if state.closed {
                return Err(());
            }
            // The native window may not have a consumer yet. As with a
            // full mailbox, cancellation and closure stay live throughout.
            let timed_out = !state.awaiting_first_poll
                && exchange_start.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_millis(100);
            let offer = state.assembly.as_mut().ok_or(())?;
            if offer.phase == Phase::Accepted {
                // The worker drops the small buffers returned by the GUI.
                return Ok(None);
            }
            if offer.phase == Phase::Declined || timed_out {
                offer.phase = Phase::Declined;
                let build = offer.ready.as_mut().ok_or(())?;
                return Ok(Some((build.take_live_rows(), offer.sent)));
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
    #[cfg(test)]
    pub(in crate::app) fn awaiting_first_poll(&self) -> bool {
        self.state.lock().unwrap().awaiting_first_poll
    }

    pub(in crate::app) fn allow_assembly(&self, limit: usize, pending_window: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.first_page = Some(limit);
            state.awaiting_first_poll = pending_window;
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn decline_assembly(&self) {
        self.demote_assembly(false);
    }

    pub(in crate::app) fn demote_assembly(&self, keep_packed: bool) {
        if let Ok(mut state) = self.state.lock() {
            if let Some(offer) = state
                .assembly
                .as_mut()
                .filter(|o| keep_packed && o.packed && o.pending())
            {
                // The old search can finish on its own immutable prefix.
                // Preserve the page limit for reactivation before completion.
                offer.phase = Phase::Warm;
                offer.snapshot = None;
                return;
            }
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

// At cache speeds the worker can finish several quotas per display
// refresh. Only pace repeat count wakes. The first page, a search
// snapshot, completed arrays and terminal messages have their own wakes.
fn count_repaint_due(unreported: usize, since_report: Option<Duration>) -> bool {
    unreported >= MAX_PENDING_INDEX_ENTRIES
        && since_report.is_none_or(|elapsed| elapsed >= Duration::from_millis(4))
}

#[test]
fn tc_151_prepared_filelist_coalesces_only_repeat_count_wakes() {
    const BATCH: usize = MAX_PENDING_INDEX_ENTRIES;
    assert!(count_repaint_due(BATCH, None));
    assert!(!count_repaint_due(
        BATCH - 1,
        Some(Duration::from_millis(8))
    ));
    assert!(!count_repaint_due(
        2 * BATCH,
        Some(Duration::from_micros(3999))
    ));
    assert!(count_repaint_due(BATCH, Some(Duration::from_millis(4))));
}

fn exchange_arrays(build: &mut TabBuildPayload, ready: &mut TabBuildPayload) {
    std::mem::swap(&mut build.assembly_page, &mut ready.assembly_page);
    std::mem::swap(&mut build.search_prefix, &mut ready.search_prefix);
    std::mem::swap(&mut build.index.entries, &mut ready.index.entries);
    std::mem::swap(
        &mut build.incremental_filtered_entries,
        &mut ready.incremental_filtered_entries,
    );
    std::mem::swap(
        &mut build.entry_kind_cache.hints,
        &mut ready.entry_kind_cache.hints,
    );
    std::mem::swap(&mut build.filtered_prefix, &mut ready.filtered_prefix);
}

impl Offer {
    fn stop_requested(&self) -> bool {
        matches!(self.phase, Phase::Lend | Phase::Requested | Phase::Declined)
    }

    fn lend(
        &mut self,
        build: &mut TabBuildPayload,
        raw_loan_at: &mut Option<Instant>,
        packed: bool,
        extend_page: bool,
    ) {
        let remaining = build.live_capacity().saturating_sub(build.live_len());
        let near_end = remaining < 2 * MAX_PENDING_INDEX_ENTRIES;
        let track = self.plan.needs_candidates();
        let can_lend = !extend_page && track && build.filtered_prefix.is_none();
        // At the very end lend only if the original allocation
        // already fits every remaining row, including the helper's.
        let candidates = &build.incremental_filtered_entries;
        let free = candidates.capacity() - candidates.len();
        let fits = if near_end {
            packed && remaining > 0 && free >= remaining
        } else {
            free >= MAX_PENDING_INDEX_ENTRIES
        };
        if !track && packed && remaining != 0 {
            // A plain search can borrow the raw allocation itself.
            // Appending a bounded tail never needs a second index.
            self.snapshot = build.lend_search_entries();
            *raw_loan_at = Some(Instant::now());
        } else if can_lend && fits {
            // Finish at most one tail's worth of already streaming
            // work before lending near EOF. This keeps the remaining
            // rows within the ordinary tail even for a slow search.
            // An idle pipe can still finish the handoff immediately.
            if near_end && remaining > MAX_PENDING_INDEX_ENTRIES {
                return;
            }
            self.snapshot = build.lend_filtered_entries();
        }
        self.phase = if self.snapshot.is_some() {
            Phase::Searching
        } else {
            Phase::Requested
        };
    }

    fn pending(&self) -> bool {
        !matches!(self.phase, Phase::Accepted | Phase::Declined)
    }

    pub(in crate::app::index_mailbox) fn progress_due(&self) -> bool {
        let unreported = self.raw.saturating_sub(self.reported);
        match self.phase {
            Phase::Building | Phase::Lend => {
                (self.phase == Phase::Building && !self.page_tail.is_empty())
                    || count_repaint_due(unreported, self.last_count_update.map(|at| at.elapsed()))
            }
            Phase::Searching if !self.plan.needs_candidates() => {
                unreported >= FIRST
                    && self
                        .last_count_update
                        .is_none_or(|at| at.elapsed() >= Duration::from_millis(4))
            }
            Phase::Searching => unreported >= MAX_PENDING_INDEX_ENTRIES,
            _ => false,
        }
    }

    pub(in crate::app::index_mailbox) fn needs_wake(&self) -> bool {
        (self.phase == Phase::Searching && self.snapshot.is_some())
            || (self.ready.is_some() && self.pending())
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
            // Revoke even an unclaimed snapshot: its rows predate this
            // input. The producer still owns the underlying allocation.
            offer.snapshot = None;
            let can_lend = matches!(offer.phase, Phase::Building | Phase::Warm | Phase::Lend)
                || (offer.phase == Phase::Searching && offer.packed && offer.plan.compatible(self));
            offer.phase = if can_lend
                && (offer.plan.needs_candidates() || offer.packed)
                && self.shell.runtime.result_sort_mode == ResultSortMode::Score
                && !self.shell.runtime.query_state.query.trim().is_empty()
            {
                Phase::Lend
            } else {
                Phase::Requested
            };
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
        index.build.assembly_page = None;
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

    pub(in crate::app) fn poll_warm_filelist_assembly(&mut self) {
        let index = &self.shell.indexing;
        let Some(id) = index.warm_request_id() else {
            return;
        };
        let Some(owner) = index.warm_tab_id else {
            return;
        };
        if index.is_superseded_request(id)
            || index.request_tabs.get(&id) != Some(&owner)
            || self.current_tab_id() == Some(owner)
        {
            return;
        }
        let Some(slot) = self.find_tab_index_by_id(owner) else {
            return;
        };
        let Some(mailbox) = index
            .response_mailboxes
            .lock()
            .ok()
            .and_then(|m| m.get(&id).cloned())
        else {
            return;
        };
        let Ok(mut state) = mailbox.state.lock() else {
            return;
        };
        if state.closed {
            return;
        }
        let Some(offer) = state
            .assembly
            .as_mut()
            .filter(|o| o.phase == Phase::Warm && o.ready.is_some())
        else {
            return;
        };
        let default_ignore = self.shell.ui.ignore_default();
        let Some(tab) = self.shell.tabs.get_mut(slot) else {
            return;
        };
        let build = &tab.index_state.build;
        let plan = &offer.plan;
        let compatible = tab.index_state.pending_index_request_id == Some(id)
            && tab.index_state.index_in_progress
            && !index.background_states.contains_key(&id)
            && build.live_len() == offer.sent
            && !build.filelist_reload
            && !build.creation_only
            && build.active_filter.is_none()
            && build.pending_entries.is_empty()
            && build.prefix().is_empty()
            && build.filtered_prefix.is_none()
            && matches!(build.index.source, IndexSource::FileList(_))
            && !build.entry_kind_cache.hints.has_resolved
            && plan.root == tab.root
            && plan.filter.files == tab.include_files
            && plan.filter.dirs == tab.include_dirs
            && plan.filter.ignore_case == tab.ignore_case
            && plan.rules.as_ptr() == Arc::as_ptr(&tab.ignore_rules)
            && (!plan.needs_candidates()
                || build
                    .incremental_filter_identity
                    .as_ref()
                    .is_some_and(|proof| proof.covers_warm_filelist(tab, plan.uses_ignore)))
            && plan.uses_ignore
                == (tab.preset_ignore.unwrap_or(default_ignore) && !tab.ignore_rules.is_empty());
        if compatible {
            let build = &mut tab.index_state.build;
            exchange_arrays(build, offer.ready.as_mut().unwrap());
            // The arrays are ready, but the old result page still belongs
            // to the previous query. Preserve the activation guard across a
            // return, failure or close until the deferred search is resumed.
            build.assembled_count = tab
                .index_state
                .search_resume_pending
                .then_some((id, offer.raw));
            build.accepted_filelist = Some((id, offer.raw));
            if plan.needs_candidates() {
                build
                    .incremental_filter_identity
                    .as_mut()
                    .expect("validated prefix")
                    .extend_warm_filelist(offer.raw, offer.visible);
            } else {
                build.incremental_filter_identity = None;
            }
            offer.phase = Phase::Accepted;
            #[cfg(test)]
            mailbox.update_perf(|p| p.entries_emitted += offer.raw - offer.sent);
        } else {
            offer.phase = Phase::Declined;
        }
        drop(state);
        mailbox.space_available.notify_one();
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
        if offer.phase == Phase::Warm {
            offer.phase = Phase::Building;
        }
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
        let score = self.shell.runtime.result_sort_mode == ResultSortMode::Score;
        if !search && score && matches!(offer.phase, Phase::Lend | Phase::Searching) {
            // Clearing the query restores the displayed first page. The
            // producer still owns the prefix even if it wasn't dispatched.
            offer.phase = Phase::Building;
            offer.snapshot = None;
        }
        let build = &mut self.shell.indexing.build;
        if let Some(ready) = offer.ready.as_mut() {
            exchange_arrays(build, ready);
            build.accepted_filelist = Some((request_id, offer.raw));
            // An accepted search with zero matches has no visible page.
            let searched =
                offer.phase == Phase::Searching && !self.shell.indexing.search_resume_pending;
            offer.phase = Phase::Accepted;
            #[cfg(test)]
            mailbox.update_perf(|p| p.entries_emitted += offer.raw - offer.sent);
            build.assembled_count = None;
            drop(state);
            mailbox.space_available.notify_one();
            if track {
                self.mark_incremental_entry_filter_current();
            }
            if searched && search {
                // A terminal event is normally next. Keep the visible page
                // and let the terminal publisher search the complete index.
                self.shell.indexing.last_incremental_results_refresh = Instant::now();
                self.refresh_status_line();
            } else if search {
                self.enqueue_search_request();
            } else {
                self.apply_incremental_empty_query_results();
            }
        } else if search && score && matches!(offer.phase, Phase::Lend | Phase::Searching) {
            let snapshot = offer.snapshot.take();
            let changed = offer.reported != offer.raw;
            offer.reported = offer.raw;
            if changed {
                offer.last_count_update = Some(Instant::now());
            }
            build.assembled_count = Some((request_id, offer.raw));
            let refresh_due = offer.phase == Phase::Searching
                && self.should_refresh_incremental_search_at(offer.visible);
            let extra = std::mem::take(&mut offer.page_tail);
            let visible = offer.visible;
            drop(state);
            // Store the empty-query page before dispatching a search.
            // Clearing its results can run before the next index poll.
            self.save_assembly_page(extra, visible);
            if let Some(snapshot) = snapshot {
                crate::app::pipeline_owner::PipelineOwner::new(self)
                    .search_assembled_prefix(snapshot);
            } else if refresh_due && !self.shell.search.in_progress() {
                self.enqueue_search_request();
            } else if changed {
                self.refresh_status_line();
            }
        } else if search || !score {
            // A shown-only sort keeps the user's sorted page during indexing.
            // Only an all-match sort or a nonempty query needs a search.
            offer.phase = Phase::Requested;
        } else if build.live_results_only
            && (build.assembled_count != Some((request_id, offer.raw))
                || self.shell.runtime.total_match_count != offer.visible
                || !offer.page_tail.is_empty())
        {
            offer.reported = offer.raw;
            offer.last_count_update = Some(Instant::now());
            build.assembled_count = Some((request_id, offer.raw));
            let visible = offer.visible;
            let extra = std::mem::take(&mut offer.page_tail);
            drop(state);
            let appended = !extra.is_empty();
            self.save_assembly_page(extra, visible);
            if appended {
                self.apply_incremental_empty_query_results();
            } else {
                self.shell.runtime.set_total_match_count(visible);
                self.refresh_status_line();
            }
        }
    }
}

//! Own the state shared by the producer and the GUI. Transitions run under
//! the mailbox lock. Waiting, search dispatch and repainting stay outside.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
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
    pub(super) plan: Arc<FileListPlan>,
    phase: Phase,
    pub(super) raw: usize,
    pub(super) packed: bool,
    pub(super) sent: usize,
    page_tail: Vec<Entry>,
    reported: usize,
    last_count_update: Option<Instant>,
    // Searching + Some is awaiting dispatch. A taken snapshot belongs to the
    // reader, which may still hold it after cancellation. Requested/Declined
    // may retain an unclaimed snapshot until the producer begins handoff.
    snapshot: Option<Arc<Vec<Entry>>>,
    pub(super) visible: usize,
    pub(super) ready: Option<Box<TabBuildPayload>>,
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

pub(super) struct Progress {
    pub(super) changed: bool,
    pub(super) visible: usize,
    pub(super) extra: Vec<Entry>,
}

impl Offer {
    pub(super) fn new(plan: Arc<FileListPlan>, visible: usize) -> Self {
        Self {
            plan,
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
        }
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase
    }

    pub(super) fn publish(
        &mut self,
        build: &TabBuildPayload,
        packed_run: usize,
        packed: bool,
        mut page_tail: Vec<Entry>,
    ) {
        self.packed |= packed;
        if !page_tail.is_empty() {
            if self.page_tail.is_empty() {
                self.page_tail = page_tail;
            } else {
                self.page_tail.append(&mut page_tail);
            }
        }
        self.raw = build.live_len();
        self.visible = if self.plan.needs_candidates() {
            build.filtered_len() + packed_run
        } else {
            self.raw
        };
    }

    pub(super) fn mirror_page(&mut self) {
        self.sent = self.raw;
        self.reported = self.raw;
    }

    pub(super) fn has_page_tail(&self) -> bool {
        !self.page_tail.is_empty()
    }

    pub(super) fn take_progress(&mut self, build: &mut TabBuildPayload, id: u64) -> Progress {
        let changed = self.reported != self.raw;
        // Polling an unchanged loan must not postpone the next count wake.
        if changed || !self.lending() {
            self.last_count_update = Some(Instant::now());
        }
        self.reported = self.raw;
        build.assembled_count = Some((id, self.raw));
        Progress {
            changed,
            visible: self.visible,
            extra: std::mem::take(&mut self.page_tail),
        }
    }

    pub(super) fn request_search(&mut self, app: &FlistWalkerApp) {
        // Revoke even an unclaimed snapshot: its rows predate this
        // input. The producer still owns the underlying allocation.
        self.snapshot = None;
        let can_lend = matches!(self.phase, Phase::Building | Phase::Warm | Phase::Lend)
            || (self.phase == Phase::Searching && self.packed && self.plan.compatible(app));
        self.phase = if can_lend
            && (self.plan.needs_candidates() || self.packed)
            && app.shell.runtime.result_sort_mode == ResultSortMode::Score
            && !app.shell.runtime.query_state.query.trim().is_empty()
        {
            Phase::Lend
        } else {
            Phase::Requested
        };
    }

    pub(super) fn lending(&self) -> bool {
        matches!(self.phase, Phase::Lend | Phase::Searching)
    }

    pub(super) fn claim_snapshot(&mut self) -> Option<Arc<Vec<Entry>>> {
        debug_assert!(self.lending());
        self.snapshot.take()
    }

    pub(super) fn clear_search(&mut self) {
        if self.lending() {
            self.phase = Phase::Building;
            self.snapshot = None;
        }
    }

    pub(super) fn keep_warm(&mut self) {
        // The old search can finish on its own immutable prefix.
        // Preserve the page limit for reactivation before completion.
        self.phase = Phase::Warm;
        self.snapshot = None;
    }

    pub(super) fn activate(&mut self) {
        if self.phase == Phase::Warm {
            self.phase = Phase::Building;
        }
    }

    pub(super) fn request_handoff(&mut self) {
        self.phase = Phase::Requested;
    }

    pub(super) fn decline(&mut self) {
        self.phase = Phase::Declined;
    }

    pub(super) fn begin_handoff(&mut self) {
        // Only a dispatched loan can defer the next search to the terminal
        // event. An unclaimed prefix must be searched at handoff instead.
        if self.snapshot.take().is_some() && self.phase == Phase::Searching {
            self.phase = Phase::Requested;
        }
    }

    pub(super) fn accept_if_ready(
        &mut self,
        build: &mut TabBuildPayload,
        id: u64,
    ) -> Option<Phase> {
        exchange_arrays(build, self.ready.as_mut()?);
        build.accepted_filelist = Some((id, self.raw));
        Some(std::mem::replace(&mut self.phase, Phase::Accepted))
    }

    pub(super) fn stop_requested(&self) -> bool {
        matches!(self.phase, Phase::Lend | Phase::Requested | Phase::Declined)
    }

    pub(super) fn lend(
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

    pub(super) fn pending(&self) -> bool {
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

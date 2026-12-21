use super::IndexResponse;
mod prepared;
pub(super) use prepared::{Assembly, FileListBuilder, PreparedBatch};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Condvar, Mutex};

pub(super) const INDEX_MAILBOX_DATA_CAPACITY: usize = 8;

pub(super) struct SequencedResponse {
    pub(super) prepared: Option<Box<PreparedBatch>>,
    sequence: u64,
    pub(super) response: IndexResponse,
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub(super) struct IndexPerfStaleFullDataAbort {
    pub(super) request_id: u64,
    pub(super) tab_id: u64,
    pub(super) response_request_id: u64,
    pub(super) data_kind: &'static str,
    pub(super) at: std::time::Instant,
    pub(super) latest_id: Option<u64>,
    pub(super) latest_lookup_succeeded: bool,
    pub(super) shutdown: bool,
}

#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(super) struct IndexPerfObservation {
    pub(super) stale_full_data_abort: Option<IndexPerfStaleFullDataAbort>,
    pub(super) stale_full_data_abort_duplicate: bool,
    pub(super) batches: usize,
    pub(super) entries_emitted: usize,
    pub(super) replacements: usize,
    pub(super) full_wait: std::time::Duration,
    pub(super) full_retries: usize,
    pub(super) blocked_batches: usize,
    pub(super) data_publish_end: Option<std::time::Instant>,
    pub(super) terminal_published: Option<std::time::Instant>,
    pub(super) terminal_kind: Option<&'static str>,
    pub(super) truncated_limit: Option<usize>,
    pub(super) started_source: Option<&'static str>,
    pub(super) started_published: Option<std::time::Instant>,
    pub(super) terminal_source: Option<&'static str>,
    pub(super) nested_input_reused: Option<bool>,
    pub(super) terminal_offered: Option<std::time::Instant>,
    pub(super) terminal_offer_kind: Option<&'static str>,
    pub(super) terminal_offer_current: Option<bool>,
    pub(super) terminal_offer_error: Option<String>,
    pub(super) terminal_send_returned: Option<std::time::Instant>,
    pub(super) request_processing_returned: Option<std::time::Instant>,
    pub(super) mailbox_closed: bool,
    pub(super) mailbox_closed_at: Option<std::time::Instant>,
    pub(super) allocation_observed: bool,
    pub(super) admitted_at: Option<std::time::Instant>,
    pub(super) admitted_root: Option<std::path::PathBuf>,
    pub(super) started_root: Option<std::path::PathBuf>,
    pub(super) skipped_closed_before_start: bool,
}

#[derive(Clone, Copy)]
enum RepaintWhen {
    Progress(usize),
    Terminal,
}

#[derive(Default)]
struct MailboxState {
    repaint_on_publish: Option<(eframe::egui::Context, RepaintWhen)>,
    terminal_notified: bool,
    cache_rows: Option<usize>,
    first_page: Option<usize>,
    awaiting_first_poll: bool,
    assembly: Option<Box<prepared::Offer>>,
    next_sequence: u64,
    data: VecDeque<SequencedResponse>,
    started: Option<SequencedResponse>,
    truncated: Option<SequencedResponse>,
    terminal: Option<SequencedResponse>,
    closed: bool,
    snapshot: Option<super::freshness::SnapshotFreshness>,
    worker_phase: Option<(String, std::time::Instant)>,
    worker_activity: Option<std::time::Instant>,
}

impl MailboxState {
    fn has_payload(&self) -> bool {
        self.ready_for_repaint(RepaintWhen::Progress(1))
    }

    fn ready_for_repaint(&self, when: RepaintWhen) -> bool {
        self.terminal.is_some()
            || self.assembly.as_ref().is_some_and(|a| a.needs_wake())
            || matches!(when, RepaintWhen::Progress(batches)
                if self.data.len() >= batches || self.started.is_some() || self.truncated.is_some())
    }

    fn take_repaint(&mut self) -> Option<eframe::egui::Context> {
        let (_, when) = self.repaint_on_publish.as_ref()?;
        let progress = matches!(when, RepaintWhen::Progress(_))
            && self
                .assembly
                .as_ref()
                .is_some_and(|offer| offer.progress_due());
        if !progress && !self.ready_for_repaint(*when) {
            return None;
        }
        self.terminal_notified = self.terminal.is_some();
        self.repaint_on_publish.take().map(|(ctx, _)| ctx)
    }
}

pub(super) enum IndexMailboxPublishError {
    Full(IndexResponse),
    Closed(IndexResponse),
    SlotOccupied(IndexResponse),
}

impl fmt::Debug for IndexMailboxPublishError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Full(_) => "IndexMailboxPublishError::Full",
            Self::Closed(_) => "IndexMailboxPublishError::Closed",
            Self::SlotOccupied(_) => "IndexMailboxPublishError::SlotOccupied",
        })
    }
}

#[cfg(test)]
type RefillHook = Box<dyn Fn(&IndexResponseMailbox) + Send + Sync>;

pub(super) struct IndexResponseMailbox {
    probes: std::sync::OnceLock<std::sync::Arc<crate::ignore_list::DirectoryProbes>>,
    pub(super) ignore_plan: std::sync::OnceLock<IgnorePlan>,
    pub(super) loaded_rules: std::sync::OnceLock<std::sync::Arc<crate::ignore_list::IgnoreRules>>,
    // Frozen with the request identity, including while its tab is inactive.
    pub(super) require_filelist: bool,
    // Manual narrowing is applied to the complete FileList after discovery.
    // Walker fallback and explicitly typed presets keep their live scope.
    pub(super) snapshot_filter: bool,
    data_capacity: usize,
    state: Mutex<MailboxState>,
    space_available: Condvar,
    #[cfg(test)]
    perf_enabled: std::sync::atomic::AtomicBool,
    #[cfg(all(test, unix))]
    full_observed: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    perf_state: std::sync::OnceLock<IndexPerfHandle>,
    #[cfg(test)]
    pub(super) after_empty: std::sync::OnceLock<RefillHook>,
    #[cfg(test)]
    pub(super) after_close: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

#[derive(Clone, Copy)]
pub(super) struct FileListFilter {
    pub(super) files: bool,
    pub(super) dirs: bool,
    pub(super) enabled: bool,
    pub(super) ignore_case: bool,
}

pub(super) struct IgnorePlan {
    pub(super) filelist_filter: Option<FileListFilter>,
    pub(super) previous: std::sync::Arc<crate::ignore_list::IgnoreRules>,
    pub(super) reload: bool,
    pub(super) inherited: bool,
}

impl IndexResponseMailbox {
    // An unchanged inherited snapshot needs no index stream. Reuse the
    // ordinary cancellation path to release the worker and its request ID.
    pub(super) fn accept_rules(
        &self,
        mut rules: crate::ignore_list::IgnoreRules,
    ) -> Result<(), String> {
        if self
            .ignore_plan
            .get()
            .is_some_and(|plan| plan.inherited && plan.previous.equivalent(&rules))
        {
            return Err("superseded".into());
        }
        if rules.patterns.as_ref().is_some_and(|p| p.has_directories()) {
            rules.probed_dirs =
                std::sync::Arc::downgrade(self.probes.get_or_init(Default::default));
        }
        self.loaded_rules
            .set(std::sync::Arc::new(rules))
            .map_err(|_| "duplicate Ignore List response".into())
    }

    pub(super) fn new() -> Self {
        Self::with_data_capacity(INDEX_MAILBOX_DATA_CAPACITY)
    }

    pub(super) fn with_data_capacity(data_capacity: usize) -> Self {
        Self {
            probes: Default::default(),
            ignore_plan: Default::default(),
            loaded_rules: Default::default(),
            require_filelist: false,
            snapshot_filter: false,
            data_capacity: data_capacity.max(1),
            state: Mutex::new(MailboxState::default()),
            space_available: Condvar::new(),
            #[cfg(test)]
            perf_enabled: std::sync::atomic::AtomicBool::new(false),
            #[cfg(all(test, unix))]
            full_observed: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            perf_state: std::sync::OnceLock::new(),
            #[cfg(test)]
            after_empty: std::sync::OnceLock::new(),
            #[cfg(test)]
            after_close: std::sync::OnceLock::new(),
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn full_observed(&self) -> bool {
        self.full_observed
            .load(std::sync::atomic::Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn enable_perf_observation(&self) {
        self.perf_state
            .get_or_init(|| std::sync::Arc::new(Mutex::new(IndexPerfObservation::default())));
        self.perf_enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(test)]
    pub(super) fn perf_enabled(&self) -> bool {
        self.perf_enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(test)]
    pub(super) fn perf_handle(&self) -> IndexPerfHandle {
        std::sync::Arc::clone(self.perf_state.get().expect("enabled observation"))
    }
    #[cfg(test)]
    pub(super) fn perf_observation(&self) -> IndexPerfObservation {
        self.perf_state
            .get()
            .map_or_else(IndexPerfObservation::default, |p| {
                p.lock().expect("index observation").clone()
            })
    }
    #[cfg(test)]
    fn update_perf(&self, f: impl FnOnce(&mut IndexPerfObservation)) {
        if let Some(p) = self.perf_state.get() {
            f(&mut p.lock().expect("index observation"));
        }
    }
    #[cfg(test)]
    pub(super) fn record_stale_full_data_abort(&self, event: IndexPerfStaleFullDataAbort) {
        self.update_perf(|p| {
            if p.stale_full_data_abort.is_some() {
                p.stale_full_data_abort_duplicate = true;
            } else {
                p.stale_full_data_abort = Some(event);
            }
        });
    }
    #[cfg(test)]
    pub(super) fn record_data_publish_end(&self) {
        self.update_perf(|p| p.data_publish_end = Some(std::time::Instant::now()));
    }
    #[cfg(test)]
    pub(super) fn record_full_wait(&self, elapsed: std::time::Duration, retries: usize) {
        self.update_perf(|p| {
            p.full_wait += elapsed;
            p.full_retries += retries;
            p.blocked_batches += 1;
        });
    }
    #[cfg(test)]
    pub(super) fn record_terminal_offer(&self, response: &super::IndexResponse, current: bool) {
        if !self.perf_enabled() {
            return;
        }
        let (kind, error) = match response {
            super::IndexResponse::Finished { .. } => ("finished", None),
            super::IndexResponse::Canceled { .. } => ("canceled", None),
            super::IndexResponse::Failed { error, .. } => ("failed", Some(error.clone())),
            _ => return,
        };
        self.update_perf(|p| {
            p.terminal_offered = Some(std::time::Instant::now());
            p.terminal_offer_kind = Some(kind);
            p.terminal_offer_current = Some(current);
            p.terminal_offer_error = error;
        });
    }
    #[cfg(test)]
    pub(super) fn record_terminal_send_returned(&self) {
        self.update_perf(|p| p.terminal_send_returned = Some(std::time::Instant::now()));
    }
    #[cfg(test)]
    pub(super) fn record_nested_input_reused(&self, reused: bool) {
        self.update_perf(|p| p.nested_input_reused = Some(reused));
    }

    // Called only by the index worker. Filesystem probes occur outside the mutex.
    pub(super) fn record_snapshot_started(
        &self,
        request_id: u64,
        root: std::path::PathBuf,
        source: crate::indexer::IndexSource,
    ) {
        use super::freshness::{observe_file, FileObservation, SnapshotFreshness};
        // Discovery resolves the root before selecting its root-only FileList.
        // Keep snapshot/check identity in the requested lexical root namespace
        // (e.g. /var vs /private/var on macOS), without resolving paths on UI.
        let source = match source {
            crate::indexer::IndexSource::FileList(path) => {
                match path
                    .file_name()
                    .filter(|name| *name == "FileList.txt" || *name == "filelist.txt")
                {
                    Some(name) => crate::indexer::IndexSource::FileList(root.join(name)),
                    None => crate::indexer::IndexSource::FileList(path),
                }
            }
            other => other,
        };
        let baseline = match &source {
            crate::indexer::IndexSource::FileList(path) => observe_file(path),
            _ => FileObservation::Unavailable,
        };
        let snapshot =
            SnapshotFreshness::acquired(request_id, root, source, baseline.clone(), baseline);
        #[cfg(test)]
        self.update_perf(|p| p.started_root = Some(snapshot.root.clone()));
        if let Ok(mut state) = self.state.lock() {
            state.snapshot = Some(snapshot);
        }
    }

    pub(super) fn record_snapshot_completed(&self) {
        use super::freshness::{observe_file, FileListChange};
        let Some(mut snapshot) = self.snapshot() else {
            return;
        };
        if let crate::indexer::IndexSource::FileList(path) = &snapshot.source {
            snapshot.change = FileListChange::compare(&snapshot.baseline, &observe_file(path));
        }
        snapshot.acquired_at = std::time::SystemTime::now();
        if let Ok(mut state) = self.state.lock() {
            state.snapshot = Some(snapshot);
        }
    }

    // Only child-acquired scalar metadata crosses this boundary; no filesystem I/O.
    pub(super) fn set_snapshot(&self, mut snapshot: super::freshness::SnapshotFreshness) {
        // Keep the loaded root FileList in the user's lexical namespace even
        // when discovery resolved an alias; this is a lexical projection only.
        if let crate::indexer::IndexSource::FileList(path) = &snapshot.source {
            if let Some(name) = path
                .file_name()
                .filter(|name| *name == "FileList.txt" || *name == "filelist.txt")
            {
                snapshot.source = crate::indexer::IndexSource::FileList(snapshot.root.join(name));
            }
        }
        if let Ok(mut state) = self.state.lock() {
            state.snapshot = Some(snapshot);
        }
    }

    pub(super) fn record_worker_phase(&self, phase: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.worker_activity = Some(std::time::Instant::now());
            let phase = phase.chars().take(80).collect::<String>();
            if state
                .worker_phase
                .as_ref()
                .is_none_or(|(old, _)| old != &phase)
            {
                state.worker_phase = Some((phase, std::time::Instant::now()));
            }
        }
    }

    // Both thresholds are hints, never reservations. Only publication
    // decides whether space is still available or the receiver has closed.
    pub(super) fn record_worker_activity(&self) -> (bool, bool) {
        let Ok(mut state) = self.state.lock() else {
            return (false, false);
        };
        state.worker_activity = Some(std::time::Instant::now());
        let queued = state.data.len();
        (
            queued >= self.data_capacity.div_ceil(2),
            queued == self.data_capacity,
        )
    }

    pub(super) fn worker_phase(&self) -> Option<(String, std::time::Duration)> {
        let state = self.state.lock().ok()?;
        state.worker_phase.as_ref().map(|(phase, since)| {
            (
                phase.clone(),
                state.worker_activity.unwrap_or(*since).elapsed(),
            )
        })
    }

    pub(super) fn snapshot(&self) -> Option<super::freshness::SnapshotFreshness> {
        self.state.lock().ok()?.snapshot.clone()
    }

    // Only the producer waits. Recheck under the same mutex as pop_front so
    // a slot freed between Full and this call cannot lose the wakeup.
    pub(super) fn wait_for_space(&self) {
        if let Ok(state) = self.state.lock() {
            let _ = self.space_available.wait_timeout_while(
                state,
                std::time::Duration::from_millis(1),
                |state| {
                    !state.closed
                        && state.terminal.is_none()
                        && state.data.len() >= self.data_capacity
                },
            );
        }
    }

    pub(super) fn repaint_on_progress(&self, ctx: &eframe::egui::Context, streaming: bool) {
        // Once rows are visible, let the GUI timer group small refills.
        // Wake early with half the slots still available to the producer.
        let batches = if streaming {
            self.data_capacity.div_ceil(2)
        } else {
            1
        };
        self.arm_repaint(ctx, RepaintWhen::Progress(batches));
    }

    pub(super) fn repaint_on_terminal(&self, ctx: &eframe::egui::Context) {
        self.arm_repaint(ctx, RepaintWhen::Terminal);
    }

    // Arm under the publication lock. A refill racing the end of the GUI
    // drain either finds the one-shot wake or is already visible here.
    fn arm_repaint(&self, ctx: &eframe::egui::Context, when: RepaintWhen) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        // The terminal may stay behind a batch that cannot fit the borrowed
        // tail. Only the first observation should wake a paced consumer.
        if state.closed || (matches!(when, RepaintWhen::Terminal) && state.terminal_notified) {
            return;
        }
        state.repaint_on_publish = Some((ctx.clone(), when));
        if let Some(ctx) = state.take_repaint() {
            drop(state);
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
    }

    pub(super) fn record_cache_rows(&self, rows: usize) -> Result<(), ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        if state.closed || state.cache_rows.is_some() {
            return Err(());
        }
        state.cache_rows = Some(rows);
        Ok(())
    }

    pub(super) fn take_cache_rows(&self) -> Option<usize> {
        let mut state = self.state.lock().ok()?;
        state.cache_rows.take().filter(|_| state.assembly.is_none())
    }

    #[cfg(test)]
    pub(super) fn first_prepared_path_for_test(&self) -> Option<*const u8> {
        let state = self.state.lock().ok()?;
        let batch = state.data.front()?.prepared.as_ref()?;
        Some(
            batch
                .visible
                .first()?
                .path
                .as_os_str()
                .as_encoded_bytes()
                .as_ptr(),
        )
    }

    pub(super) fn try_publish(
        &self,
        response: IndexResponse,
    ) -> Result<(), IndexMailboxPublishError> {
        self.try_publish_prepared(response, &mut None)
    }

    pub(super) fn try_publish_prepared(
        &self,
        response: IndexResponse,
        prepared: &mut Option<Box<PreparedBatch>>,
    ) -> Result<(), IndexMailboxPublishError> {
        let Ok(mut state) = self.state.lock() else {
            return Err(IndexMailboxPublishError::Closed(response));
        };
        if state.closed || state.terminal.is_some() {
            return Err(IndexMailboxPublishError::Closed(response));
        }
        if matches!(
            response,
            IndexResponse::Batch { .. } | IndexResponse::ReplaceAll { .. }
        ) && state.data.len() >= self.data_capacity
        {
            #[cfg(all(test, unix))]
            self.full_observed
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(IndexMailboxPublishError::Full(response));
        }

        #[cfg(test)]
        if self.perf_enabled() {
            let mut perf = self
                .perf_state
                .get()
                .expect("enabled observation")
                .lock()
                .expect("index observation");
            match &response {
                IndexResponse::Started { source, .. } => {
                    perf.started_published = Some(std::time::Instant::now());
                    perf.started_source = Some(match source {
                        crate::indexer::IndexSource::FileList(_) => "FileList",
                        crate::indexer::IndexSource::Walker => "Walker",
                        crate::indexer::IndexSource::None => "None",
                    });
                }
                IndexResponse::Batch { entries, .. }
                | IndexResponse::ReplaceAll { entries, .. } => {
                    perf.batches += 1;
                    perf.entries_emitted += entries.len();
                    perf.replacements +=
                        usize::from(matches!(&response, IndexResponse::ReplaceAll { .. }));
                }
                IndexResponse::Finished { .. }
                | IndexResponse::Failed { .. }
                | IndexResponse::Canceled { .. } => {
                    perf.terminal_published = Some(std::time::Instant::now());
                    perf.terminal_kind = Some(match &response {
                        IndexResponse::Finished { .. } => "finished",
                        IndexResponse::Failed { .. } => "failed",
                        IndexResponse::Canceled { .. } => "canceled",
                        _ => unreachable!(),
                    });
                    if let IndexResponse::Finished { source, .. } = &response {
                        perf.terminal_source = Some(match source {
                            crate::indexer::IndexSource::FileList(_) => "FileList",
                            crate::indexer::IndexSource::Walker => "Walker",
                            crate::indexer::IndexSource::None => "None",
                        });
                    }
                }
                IndexResponse::Truncated { limit, .. } => perf.truncated_limit = Some(*limit),
            }
        }
        let sequenced = SequencedResponse {
            prepared: prepared.take(),
            sequence: state.next_sequence,
            response,
        };
        state.next_sequence = state.next_sequence.saturating_add(1);
        match sequenced.response {
            IndexResponse::Started { .. } => {
                if state.started.is_some() {
                    return Err(IndexMailboxPublishError::SlotOccupied(sequenced.response));
                }
                state.started = Some(sequenced);
            }
            IndexResponse::Batch { .. } | IndexResponse::ReplaceAll { .. } => {
                // A child list may replace even an unconsumed parent with
                // just a handful of rows. Its size is independent of the parent.
                if matches!(sequenced.response, IndexResponse::ReplaceAll { .. }) {
                    state.cache_rows = None;
                }
                state.data.push_back(sequenced);
            }
            IndexResponse::Truncated { .. } => {
                if state.truncated.is_some() {
                    return Err(IndexMailboxPublishError::SlotOccupied(sequenced.response));
                }
                state.truncated = Some(sequenced);
            }
            IndexResponse::Finished { .. }
            | IndexResponse::Failed { .. }
            | IndexResponse::Canceled { .. } => {
                state.terminal = Some(sequenced);
            }
        }
        if let Some(ctx) = state.take_repaint() {
            drop(state);
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn try_recv(&self) -> Option<IndexResponse> {
        self.try_recv_admitted(true, usize::MAX)
            .map(|msg| msg.response)
    }

    pub(super) fn try_recv_admitted(
        &self,
        allow_terminal: bool,
        prepared_limit: usize,
    ) -> Option<SequencedResponse> {
        let mut state = self.state.lock().ok()?;
        state.awaiting_first_poll = false;
        let mut next_kind = None;
        let mut next_sequence = u64::MAX;
        if let Some(response) = state.started.as_ref() {
            next_sequence = response.sequence;
            next_kind = Some(0u8);
        }
        if let Some(response) = state.data.front() {
            if response.sequence < next_sequence {
                next_sequence = response.sequence;
                next_kind = Some(1);
            }
        }
        if let Some(response) = state.truncated.as_ref() {
            if response.sequence < next_sequence {
                next_sequence = response.sequence;
                next_kind = Some(2);
            }
        }
        if let Some(response) = state.terminal.as_ref() {
            if response.sequence < next_sequence {
                next_kind = Some(3);
            }
        }
        #[cfg(test)]
        if next_kind.is_none() {
            drop(state);
            if let Some(refill) = self.after_empty.get() {
                refill(self);
            }
            return None;
        }
        match next_kind? {
            0 => state.started.take(),
            1 => {
                let next = state.data.front()?;
                if next.prepared.is_some()
                    && matches!(&next.response, IndexResponse::Batch { entries, .. } if entries.len() > prepared_limit)
                {
                    return None;
                }
                let was_full = state.data.len() == self.data_capacity;
                let data = state.data.pop_front();
                drop(state);
                if was_full {
                    self.space_available.notify_one();
                }
                data
            }
            2 => state.truncated.take(),
            3 if allow_terminal => {
                state.terminal_notified = false;
                state.terminal.take()
            }
            3 => None,
            _ => None,
        }
    }

    pub(super) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            state.repaint_on_publish = None;
            #[cfg(test)]
            if self.perf_enabled() {
                self.update_perf(|p| {
                    p.mailbox_closed = true;
                    p.mailbox_closed_at
                        .get_or_insert_with(std::time::Instant::now);
                });
            }
        }
        self.space_available.notify_all();
        // Replay a producer at the close boundary without holding the mailbox lock.
        #[cfg(test)]
        if let Some(probe) = self.after_close.get() {
            probe();
        }
    }

    pub(super) fn has_payload(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.has_payload())
    }

    pub(super) fn has_terminal_response(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.terminal.is_some())
    }
}

impl IndexMailboxPublishError {
    pub(super) fn into_response(self) -> IndexResponse {
        match self {
            Self::Full(response) | Self::Closed(response) | Self::SlotOccupied(response) => {
                response
            }
        }
    }
}

#[cfg(test)]
pub(super) type IndexPerfHandle = std::sync::Arc<Mutex<IndexPerfObservation>>;
#[cfg(test)]
type IndexPerfRegistry =
    std::collections::HashMap<(usize, u64), std::sync::Weak<Mutex<IndexPerfObservation>>>;
#[cfg(test)]
fn perf_registry() -> &'static Mutex<IndexPerfRegistry> {
    static REGISTRY: std::sync::OnceLock<Mutex<IndexPerfRegistry>> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}
#[cfg(test)]
pub(super) fn register_perf_request(identity: usize, id: u64, handle: &IndexPerfHandle) {
    let mut r = perf_registry().lock().expect("index perf registry");
    r.retain(|_, w| w.strong_count() > 0);
    r.insert((identity, id), std::sync::Arc::downgrade(handle));
}
#[cfg(test)]
pub(super) fn take_perf_request(identity: usize, id: u64) -> Option<IndexPerfHandle> {
    perf_registry()
        .lock()
        .expect("index perf registry")
        .remove(&(identity, id))
        .and_then(|w| w.upgrade())
}

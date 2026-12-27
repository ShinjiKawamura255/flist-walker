use super::index_mailbox::{IndexMailboxPublishError, IndexResponseMailbox};
use super::worker::channel::{
    bounded_request_channel, trace_worker_snapshot, BoundedSender, WorkerTraceContext,
};
use super::worker::protocol::{IndexEntry, IndexRequest, IndexResponse};
use crate::entry::EntryKind;
use crate::indexer::{
    find_filelist_in_first_level_cancellable, FileListRow, FileListSelection, HierarchyEntry,
    IndexSource, MaxDepth,
};
use crate::runtime_config::current_runtime_config;
use crate::walker_runtime::{
    classify_walker_entry, walk_adaptive_with_options_and_idle, walker_runtime_settings,
    AdaptiveWalkerEntry, AdaptiveWalkerMetrics, WalkerBackend,
};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub(super) const FILELIST_BATCH_SIZE: usize = 1024;
const WALKER_SMALL_BATCH_SIZE: usize = 256;
const INDEX_BATCH_FLUSH_INTERVAL: Duration = Duration::from_millis(100);

fn walker_entry_limit(complete_walker_snapshot: bool, configured_limit: usize) -> usize {
    if complete_walker_snapshot {
        usize::MAX
    } else {
        configured_limit
    }
}

mod preparation_thread;
use preparation_thread::PreparationThread;

#[cfg(windows)]
impl super::FlistWalkerApp {
    #[doc(hidden)]
    pub fn prepare_windows_index_worker() {
        PreparationThread::before_graphics();
    }
}

pub(crate) mod process;
mod root_projection;

trait IndexResponseSink {
    fn record_filelist_cache_hit(&self) {}
    fn try_flat_cache(
        &self,
        _cache: &crate::indexer::CachedFileList,
        _canceled: &dyn Fn() -> bool,
    ) -> Result<bool, ()> {
        Ok(false)
    }

    fn cache_capacity(&self, _rows: usize) -> Result<(), ()> {
        Ok(())
    }
    fn record_walked_root(
        &self,
        _root: crate::indexer::WalkedRoot,
        _reusable_follow_links: Option<bool>,
    ) -> Result<(), ()> {
        Ok(())
    }
    fn send(&self, response: IndexResponse) -> Result<(), ()>;
    #[cfg(test)]
    fn observe_nested_input(&self, _reused: bool) {}
}

impl IndexResponseSink for Sender<IndexResponse> {
    fn send(&self, response: IndexResponse) -> Result<(), ()> {
        Sender::send(self, response).map_err(|_| ())
    }
}

#[cfg(test)]
struct RequestPerfReturnGuard(Option<super::index_mailbox::IndexPerfHandle>);
#[cfg(test)]
impl Drop for RequestPerfReturnGuard {
    fn drop(&mut self) {
        if let Some(mailbox) = &self.0 {
            mailbox
                .lock()
                .expect("index observation")
                .request_processing_returned = Some(Instant::now());
        }
    }
}
#[cfg(test)]
struct TerminalPerfSendGuard<'a>(Option<&'a IndexResponseMailbox>);
#[cfg(test)]
impl Drop for TerminalPerfSendGuard<'_> {
    fn drop(&mut self) {
        if let Some(mailbox) = self.0 {
            mailbox.record_terminal_send_returned();
        }
    }
}

struct MailboxResponseSink {
    preparation: PreparationThread,
    // The matcher dies on this worker even if a batch outlives the request.
    filelist: std::sync::OnceLock<Arc<super::index_mailbox::FileListBuilder>>,
    request_id: u64,
    root: PathBuf,
    tab_id: u64,
    mailbox: Arc<IndexResponseMailbox>,
    shutdown: Arc<AtomicBool>,
    latest_request_ids: Arc<Mutex<HashMap<u64, u64>>>,
}

impl MailboxResponseSink {
    #[cfg(test)]
    fn request_is_current_after_full(&self, response: &IndexResponse) -> bool {
        if !self.mailbox.perf_enabled() {
            return self.request_is_current();
        }
        if self.shutdown.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(latest) = self.latest_request_ids.lock() else {
            return false;
        };
        let latest_id = latest.get(&self.tab_id).copied();
        let current = latest_id == Some(self.request_id);
        let data = match response {
            IndexResponse::Batch { request_id, .. } => Some((*request_id, "batch")),
            IndexResponse::ReplaceAll { request_id, .. } => Some((*request_id, "replace-all")),
            _ => None,
        };
        let event = if !current && !self.shutdown.load(Ordering::Relaxed) {
            data.filter(|(id, _)| *id == self.request_id)
                .map(
                    |(id, kind)| super::index_mailbox::IndexPerfStaleFullDataAbort {
                        request_id: self.request_id,
                        tab_id: self.tab_id,
                        response_request_id: id,
                        data_kind: kind,
                        at: Instant::now(),
                        latest_id,
                        latest_lookup_succeeded: true,
                        shutdown: false,
                    },
                )
        } else {
            None
        };
        drop(latest);
        if let Some(event) = event {
            self.mailbox.record_stale_full_data_abort(event);
        }
        current
    }
    fn request_is_current(&self) -> bool {
        !self.shutdown.load(Ordering::Relaxed)
            && self
                .latest_request_ids
                .lock()
                .ok()
                .and_then(|latest| latest.get(&self.tab_id).copied())
                == Some(self.request_id)
    }
}

#[cfg(test)]
pub(super) fn mailbox_response_sink_for_test(
    req: &IndexRequest,
    mailbox: Arc<IndexResponseMailbox>,
    latest: Arc<Mutex<HashMap<u64, u64>>>,
    shutdown: Arc<AtomicBool>,
) -> impl Fn(IndexResponse) -> Result<(), ()> {
    let sink = MailboxResponseSink {
        preparation: Default::default(),
        filelist: Default::default(),
        request_id: req.request_id,
        root: req.root.clone(),
        tab_id: req.tab_id,
        mailbox,
        shutdown,
        latest_request_ids: latest,
    };
    move |response| sink.send(response)
}

// Resolve only potential directory rules, inside the same cancellable worker
// that reads the index. A bare FileList row can have no stored type at all.
fn resolve_ignore_dirs(
    root: &Path,
    patterns: &crate::ignore_list::Patterns,
    entries: &mut [IndexEntry],
    canceled: impl Fn() -> bool,
) {
    if !patterns.has_directories() {
        return;
    }
    let mut scratch = String::new();
    for entry in entries {
        // An untyped row has a placeholder file kind. Cached hints, on
        // the other hand, already describe the snapshot. Never promote
        // them to live resolutions or invalidate the Files/Folders cache.
        if (entry.kind_known || entry.kind.needs_resolution())
            && entry.kind.snapshot_is_dir().is_some()
        {
            continue;
        }
        let path = crate::query::ignore_relative_path(&entry.path, root, &mut scratch);
        if patterns.needs_kind(path) {
            if canceled() {
                break;
            }
            if crate::walker_runtime::resolve_entry_kind(&entry.path)
                .is_some_and(|kind| kind.is_dir == Some(true))
            {
                // The worker protocol carries a positive probe with
                // kind_known=false. Do not grant live kind authority.
                entry.kind = if entry.kind.is_link() {
                    EntryKind::link(true)
                } else {
                    EntryKind::dir()
                };
            }
        }
    }
}

impl IndexResponseSink for MailboxResponseSink {
    fn record_filelist_cache_hit(&self) {
        self.mailbox.record_filelist_cache_hit();
    }
    fn record_walked_root(
        &self,
        root: crate::indexer::WalkedRoot,
        reusable_follow_links: Option<bool>,
    ) -> Result<(), ()> {
        let mut snapshot = self.mailbox.snapshot().ok_or(())?;
        snapshot.walked_root = Some(root);
        snapshot.reusable_walker_follow_links = reusable_follow_links;
        self.mailbox.set_snapshot(snapshot);
        Ok(())
    }
    #[cfg(test)]
    fn observe_nested_input(&self, reused: bool) {
        self.mailbox.record_nested_input_reused(reused);
    }
    fn send(&self, mut response: IndexResponse) -> Result<(), ()> {
        if let IndexResponse::Batch { entries, .. } | IndexResponse::ReplaceAll { entries, .. } =
            &mut response
        {
            if let Some(patterns) = self
                .mailbox
                .loaded_rules
                .get()
                .or_else(|| self.mailbox.ignore_plan.get().map(|p| &p.previous))
                .and_then(|r| r.patterns.as_deref())
            {
                resolve_ignore_dirs(&self.root, patterns, entries, || !self.request_is_current());
            }
        }
        self.publish(response, true)
    }
}

impl MailboxResponseSink {
    fn publish(&self, mut response: IndexResponse, capture_snapshot: bool) -> Result<(), ()> {
        // Both isolated IPC and in-process workers pass here. Publish the
        // probe before its row, never into a previous tab's rule snapshot.
        if let Some(plan) = self.mailbox.ignore_plan.get() {
            if matches!(response, IndexResponse::Started { .. })
                && !plan.reload
                && plan
                    .previous
                    .patterns
                    .as_ref()
                    .is_some_and(|p| p.has_directories())
            {
                self.mailbox
                    .accept_rules(plan.previous.for_new_index())
                    .map_err(|_| ())?;
            }
            if let (
                Some(rules),
                IndexResponse::Batch { entries, .. } | IndexResponse::ReplaceAll { entries, .. },
            ) = (self.mailbox.loaded_rules.get(), &response)
            {
                if rules.patterns.as_ref().is_some_and(|p| p.has_directories()) {
                    for row in entries {
                        row.record_ignore_directory(rules);
                    }
                }
            }
        }
        #[cfg(test)]
        if matches!(&response, IndexResponse::Finished { .. }) {
            // All data sends have succeeded. Includes producer Full waits and
            // nested FileList processing; this is not pure filesystem duration.
            self.mailbox.record_data_publish_end();
        }
        #[cfg(test)]
        let _terminal_return = if self.mailbox.perf_enabled()
            && matches!(
                &response,
                IndexResponse::Finished { .. }
                    | IndexResponse::Canceled { .. }
                    | IndexResponse::Failed { .. }
            ) {
            self.mailbox
                .record_terminal_offer(&response, self.request_is_current());
            TerminalPerfSendGuard(Some(&self.mailbox))
        } else {
            TerminalPerfSendGuard(None)
        };
        if capture_snapshot {
            match &response {
                IndexResponse::Started { source, .. } => self.mailbox.record_snapshot_started(
                    self.request_id,
                    self.root.clone(),
                    source.clone(),
                ),
                IndexResponse::Finished { .. } => self.mailbox.record_snapshot_completed(),
                _ => {}
            }
        }
        #[cfg(test)]
        let mut full_wait_started: Option<Instant> = None;
        #[cfg(test)]
        let mut full_retries = 0;
        #[cfg(test)]
        let observe = self.mailbox.perf_enabled();
        // Compile and filter outside the mailbox lock, once even on Full.
        let mut prepared = match &response {
            IndexResponse::Started {
                source: IndexSource::FileList(_),
                ..
            } => {
                if let Some(builder) =
                    super::index_mailbox::FileListBuilder::new(&self.mailbox, &self.root)
                {
                    let _ = self.filelist.set(Arc::new(builder));
                }
                None
            }
            IndexResponse::Batch { entries, .. } => match self.filelist.get() {
                Some(builder) => builder
                    .prepare(entries, || self.request_is_current())?
                    .map(Box::new),
                None => None,
            },
            _ => None,
        };
        loop {
            match self.mailbox.try_publish_prepared(response, &mut prepared) {
                Ok(()) => {
                    #[cfg(test)]
                    if let Some(started) = full_wait_started {
                        self.mailbox
                            .record_full_wait(started.elapsed(), full_retries);
                    }
                    return Ok(());
                }
                Err(error @ IndexMailboxPublishError::Full(_)) => {
                    #[cfg(test)]
                    if observe {
                        full_wait_started.get_or_insert_with(Instant::now);
                        full_retries += 1;
                    }
                    response = error.into_response();
                    #[cfg(test)]
                    let current = self.request_is_current_after_full(&response);
                    #[cfg(not(test))]
                    let current = self.request_is_current();
                    if !current {
                        #[cfg(test)]
                        if let Some(started) = full_wait_started {
                            self.mailbox
                                .record_full_wait(started.elapsed(), full_retries);
                        }
                        return Err(());
                    }
                    self.mailbox.wait_for_space();
                }
                Err(_) => {
                    #[cfg(test)]
                    if let Some(started) = full_wait_started {
                        self.mailbox
                            .record_full_wait(started.elapsed(), full_retries);
                    }
                    return Err(());
                }
            }
        }
    }
}

fn flush_batch(
    tx_res: &dyn IndexResponseSink,
    request_id: u64,
    buffer: &mut Vec<IndexEntry>,
) -> bool {
    if buffer.is_empty() {
        return true;
    }
    let entries = std::mem::take(buffer);
    tx_res
        .send(IndexResponse::Batch {
            request_id,
            entries,
        })
        .is_ok()
}

#[derive(Debug)]
struct WalkerMetrics {
    backend: WalkerBackend,
    started_at: Instant,
    entries_emitted: usize,
    batches_sent: usize,
    dirs_read: usize,
    read_dir_errors: usize,
    max_inflight_read_dirs: usize,
    throttle_events: usize,
    child_dir_publish_batches: usize,
    max_queued_dirs: usize,
    shared_frontier_soft_limit: usize,
    frontier_saturation_fallbacks: usize,
    frontier_soft_limit_bypasses: usize,
    open_directory_frame_budget: usize,
    max_open_directory_frames: usize,
    adaptive_limit_min: usize,
    adaptive_limit_max: usize,
    adaptive_limit_final: usize,
    adaptive_limit_change_count: usize,
    adaptive_limit_avg: f64,
    read_dir_total_us: u128,
    read_dir_max_us: u128,
}

impl WalkerMetrics {
    fn new(backend: WalkerBackend) -> Self {
        Self {
            backend,
            started_at: Instant::now(),
            entries_emitted: 0,
            batches_sent: 0,
            dirs_read: 0,
            read_dir_errors: 0,
            max_inflight_read_dirs: 0,
            throttle_events: 0,
            child_dir_publish_batches: 0,
            max_queued_dirs: 0,
            shared_frontier_soft_limit: 0,
            frontier_saturation_fallbacks: 0,
            frontier_soft_limit_bypasses: 0,
            open_directory_frame_budget: 0,
            max_open_directory_frames: 0,
            adaptive_limit_min: 0,
            adaptive_limit_max: 0,
            adaptive_limit_final: 0,
            adaptive_limit_change_count: 0,
            adaptive_limit_avg: 0.0,
            read_dir_total_us: 0,
            read_dir_max_us: 0,
        }
    }

    fn record_batch(&mut self) {
        self.batches_sent = self.batches_sent.saturating_add(1);
    }

    fn record_adaptive(&mut self, metrics: AdaptiveWalkerMetrics) {
        self.dirs_read = metrics.dirs_read;
        self.read_dir_errors = metrics.read_dir_errors;
        self.max_inflight_read_dirs = metrics.max_inflight_read_dirs;
        self.throttle_events = metrics.throttle_events;
        self.child_dir_publish_batches = metrics.child_dir_publish_batches;
        self.max_queued_dirs = metrics.max_queued_dirs;
        self.shared_frontier_soft_limit = metrics.shared_frontier_soft_limit;
        self.frontier_saturation_fallbacks = metrics.frontier_saturation_fallbacks;
        self.frontier_soft_limit_bypasses = metrics.frontier_soft_limit_bypasses;
        self.open_directory_frame_budget = metrics.open_directory_frame_budget;
        self.max_open_directory_frames = metrics.max_open_directory_frames;
        self.adaptive_limit_min = metrics.adaptive_limit_min;
        self.adaptive_limit_max = metrics.adaptive_limit_max;
        self.adaptive_limit_final = metrics.adaptive_limit_final;
        self.adaptive_limit_change_count = metrics.adaptive_limit_change_count;
        self.adaptive_limit_avg = metrics.adaptive_limit_avg;
        self.read_dir_total_us = metrics.read_dir_total_us;
        self.read_dir_max_us = metrics.read_dir_max_us;
    }

    fn read_dir_avg_us(&self) -> u128 {
        if self.dirs_read == 0 {
            0
        } else {
            self.read_dir_total_us / self.dirs_read as u128
        }
    }
}

fn walker_backend_label(backend: WalkerBackend) -> &'static str {
    match backend {
        WalkerBackend::Adaptive => "adaptive",
    }
}

fn log_walker_metrics(req: &IndexRequest, metrics: &WalkerMetrics, outcome: &str, path: &str) {
    let summary = walker_metrics_summary(req, metrics, outcome);
    info!(
        flow = "index",
        source_kind = "walker",
        event = "metrics",
        request_id = req.request_id,
        tab_id = req.tab_id,
        backend = walker_backend_label(metrics.backend),
        outcome,
        elapsed_ms = metrics.started_at.elapsed().as_millis(),
        entries_emitted = metrics.entries_emitted,
        batches_sent = metrics.batches_sent,
        dirs_read = metrics.dirs_read,
        read_dir_errors = metrics.read_dir_errors,
        max_inflight_read_dirs = metrics.max_inflight_read_dirs,
        throttle_events = metrics.throttle_events,
        child_dir_publish_batches = metrics.child_dir_publish_batches,
        max_queued_dirs = metrics.max_queued_dirs,
        shared_frontier_soft_limit = metrics.shared_frontier_soft_limit,
        frontier_saturation_fallbacks = metrics.frontier_saturation_fallbacks,
        frontier_soft_limit_bypasses = metrics.frontier_soft_limit_bypasses,
        open_directory_frame_budget = metrics.open_directory_frame_budget,
        max_open_directory_frames = metrics.max_open_directory_frames,
        adaptive_limit_min = metrics.adaptive_limit_min,
        adaptive_limit_max = metrics.adaptive_limit_max,
        adaptive_limit_final = metrics.adaptive_limit_final,
        adaptive_limit_change_count = metrics.adaptive_limit_change_count,
        adaptive_limit_avg = metrics.adaptive_limit_avg,
        read_dir_avg_us = metrics.read_dir_avg_us(),
        read_dir_max_us = metrics.read_dir_max_us,
        "walker metrics summary"
    );
    write_walker_metrics_summary(&summary, path);
}

fn walker_metrics_summary(req: &IndexRequest, metrics: &WalkerMetrics, outcome: &str) -> String {
    format!(
        "flow=index source_kind=walker event=metrics request_id={} tab_id={} backend={} outcome={} elapsed_ms={} entries_emitted={} batches_sent={} dirs_read={} read_dir_errors={} max_inflight_read_dirs={} throttle_events={} child_dir_publish_batches={} max_queued_dirs={} shared_frontier_soft_limit={} frontier_saturation_fallbacks={} frontier_soft_limit_bypasses={} open_directory_frame_budget={} max_open_directory_frames={} adaptive_limit_min={} adaptive_limit_max={} adaptive_limit_final={} adaptive_limit_change_count={} adaptive_limit_avg={:.3} read_dir_avg_us={} read_dir_max_us={}",
        req.request_id,
        req.tab_id,
        walker_backend_label(metrics.backend),
        outcome,
        metrics.started_at.elapsed().as_millis(),
        metrics.entries_emitted,
        metrics.batches_sent,
        metrics.dirs_read,
        metrics.read_dir_errors,
        metrics.max_inflight_read_dirs,
        metrics.throttle_events,
        metrics.child_dir_publish_batches,
        metrics.max_queued_dirs,
        metrics.shared_frontier_soft_limit,
        metrics.frontier_saturation_fallbacks,
        metrics.frontier_soft_limit_bypasses,
        metrics.open_directory_frame_budget,
        metrics.max_open_directory_frames,
        metrics.adaptive_limit_min,
        metrics.adaptive_limit_max,
        metrics.adaptive_limit_final,
        metrics.adaptive_limit_change_count,
        metrics.adaptive_limit_avg,
        metrics.read_dir_avg_us(),
        metrics.read_dir_max_us
    )
}

fn write_walker_metrics_summary(summary: &str, path: &str) {
    let path = path.trim();
    if path.is_empty() {
        return;
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{summary}");
    }
}

struct WalkerBatch {
    entries: Vec<IndexEntry>,
    last_flush: Instant,
    parallel: bool,
}

impl WalkerBatch {
    fn new(max_workers: usize) -> Self {
        Self {
            entries: Vec::with_capacity(WALKER_SMALL_BATCH_SIZE),
            last_flush: Instant::now(),
            parallel: max_workers > 1,
        }
    }

    fn publish(
        &mut self,
        sink: &impl IndexResponseSink,
        request_id: u64,
        metrics: &mut WalkerMetrics,
        entry: Option<IndexEntry>,
    ) -> bool {
        // Serial traversal cannot signal an idle interval while blocked in
        // read_dir. Only coalesce when the parallel receiver can flush us.
        let small = !self.parallel || metrics.batches_sent == 0 || entry.is_none();
        if let Some(entry) = entry {
            self.entries.push(entry);
        } else if self.entries.is_empty() {
            return true;
        }
        if walker_batch_ready(small, self.entries.len(), self.last_flush.elapsed()) {
            let sent = self.entries.len();
            if !self.flush(sink, request_id, metrics) {
                return false;
            }
            // Match the preceding batch without repeated Vec growth. Round up
            // so a partial flush (e.g. 900 rows) won't double past 1024.
            self.entries.reserve(sent.next_power_of_two());
            self.last_flush = Instant::now();
        }
        true
    }

    fn flush(
        &mut self,
        sink: &impl IndexResponseSink,
        request_id: u64,
        metrics: &mut WalkerMetrics,
    ) -> bool {
        if self.entries.is_empty() {
            return true;
        }
        if !flush_batch(sink, request_id, &mut self.entries) {
            return false;
        }
        metrics.record_batch();
        true
    }
}

fn walker_batch_ready(small: bool, rows: usize, elapsed: Duration) -> bool {
    // Keep the first update small. Only coalesce while arrivals stay fast
    // within this batch, up to the same IPC row limit as FileList.
    // No timer or extra wakeup while read_dir is idle.
    const BURST_WINDOW: Duration = Duration::from_millis(4);
    elapsed >= INDEX_BATCH_FLUSH_INTERVAL
        || rows >= FILELIST_BATCH_SIZE
        || (rows >= WALKER_SMALL_BATCH_SIZE && (small || elapsed >= BURST_WINDOW))
}

fn index_source_kind(source: &IndexSource) -> &'static str {
    match source {
        IndexSource::None => "none",
        IndexSource::Walker => "walker",
        IndexSource::FileList(_) => "filelist",
    }
}

impl HierarchyEntry for IndexEntry {
    fn path(&self) -> &Path {
        &self.path
    }
    fn from_filelist(path: PathBuf, kind: Option<EntryKind>) -> Self {
        Self {
            path,
            kind: kind.unwrap_or_else(EntryKind::file),
            kind_known: kind.is_some_and(|k| k.is_dir.is_some()),
        }
    }
}

fn collect_filelist_entries_with_cancel(
    filelist: &Path,
    root: &Path,
    kinds: (bool, bool),
    max_depth: MaxDepth,
    should_cancel: impl Fn() -> bool,
) -> Result<(Vec<IndexEntry>, FileListSelection), String> {
    let mut entries = Vec::new();
    let selection = FileListSelection::stream_hierarchy_level(
        filelist,
        root,
        kinds,
        max_depth,
        should_cancel,
        |row| {
            if let FileListRow::Entry(path, kind) = row {
                entries.push(IndexEntry::from_filelist(path, kind));
            }
        },
    )
    .map_err(|err| err.to_string())?;
    Ok((entries, selection))
}

trait RequestGeneration: Sync {
    fn matches(&self, req: &IndexRequest) -> bool;
}

impl RequestGeneration for Mutex<HashMap<u64, u64>> {
    fn matches(&self, req: &IndexRequest) -> bool {
        self.lock()
            .is_ok_and(|latest| latest.get(&req.tab_id) == Some(&req.request_id))
    }
}

fn stream_filelist_index(
    sink: &impl IndexResponseSink,
    req: &IndexRequest,
    root: &Path,
    filelist: PathBuf,
    shutdown: &AtomicBool,
    generation: &impl RequestGeneration,
) -> std::result::Result<IndexSource, String> {
    let tx_res = &root_projection::RootProjectionSink::new(sink, root, &req.root);
    let mut direct: Option<&dyn IndexResponseSink> = None;
    let source = IndexSource::FileList(filelist.clone());
    info!(
        flow = "index",
        source_kind = "filelist",
        event = "started",
        request_id = req.request_id,
        tab_id = req.tab_id,
        root = %root.display(),
        filelist = %filelist.display(),
        "worker request started"
    );
    if tx_res
        .send(IndexResponse::Started {
            request_id: req.request_id,
            source: source.clone(),
        })
        .is_err()
    {
        warn!(
            flow = "index",
            source_kind = "filelist",
            event = "receiver_closed",
            request_id = req.request_id,
            "worker response receiver closed before start"
        );
        return Err("index receiver closed".to_string());
    }

    let mut buffer: Vec<IndexEntry> = Vec::new();
    let mut streamed_entries_for_nested: Option<Vec<IndexEntry>> = None;
    let mut can_reuse_streamed_entries_for_nested = true;
    let mut last_flush = Instant::now();
    let mut stream_err: Option<String> = None;
    let mut has_nested_filelist_candidate = false;
    let kinds = (req.include_files, req.include_dirs);
    let should_cancel = || shutdown.load(Ordering::Relaxed) || !generation.matches(req);
    let selection = FileListSelection::stream_gui_root(
        &filelist,
        root,
        Some(crate::indexer::GuiRoot {
            requested: &req.root,
            try_send: &|cache| {
                sink.try_flat_cache(cache, &should_cancel)
                    .map_err(|_| anyhow::anyhow!("index receiver closed"))
            },
        }),
        kinds,
        req.max_depth,
        should_cancel,
        |row| {
            if stream_err.is_some() {
                return;
            }
            if let FileListRow::CacheCapacity { rows, projected } = row {
                if projected {
                    direct = Some(sink);
                }
                if tx_res.cache_capacity(rows).is_err() {
                    stream_err = Some("index receiver closed".to_string());
                }
                return;
            }
            if direct.is_none()
                && !has_nested_filelist_candidate
                && row.is_nested_candidate(&filelist, root)
            {
                has_nested_filelist_candidate = true;
                if can_reuse_streamed_entries_for_nested {
                    streamed_entries_for_nested = Some(buffer.clone());
                }
            }
            let FileListRow::Entry(path, kind) = row else {
                return;
            };
            let entry = IndexEntry::from_filelist(path, kind);
            if let Some(entries) = streamed_entries_for_nested.as_mut() {
                entries.push(entry.clone());
            }
            buffer.push(entry);
            // Direct rows are already decoded in memory. Time spent
            // validating the cache must not split the first page.
            if buffer.len() >= FILELIST_BATCH_SIZE
                || (direct.is_none() && last_flush.elapsed() >= INDEX_BATCH_FLUSH_INTERVAL)
            {
                if !has_nested_filelist_candidate {
                    can_reuse_streamed_entries_for_nested = false;
                }
                if !flush_batch(direct.unwrap_or(tx_res), req.request_id, &mut buffer) {
                    stream_err = Some("index receiver closed".to_string());
                    return;
                }
                last_flush = Instant::now();
            }
        },
    )
    .map_err(|err| err.to_string())?;
    if let Some(err) = stream_err {
        return Err(err);
    }

    if !flush_batch(direct.unwrap_or(tx_res), req.request_id, &mut buffer) {
        return Err("index receiver closed".to_string());
    }

    let initial_cache_hit = selection.from_cache;
    if !has_nested_filelist_candidate {
        if initial_cache_hit {
            sink.record_filelist_cache_hit();
        }
        return Ok(source);
    }

    #[cfg(test)]
    tx_res.observe_nested_input(streamed_entries_for_nested.is_some());
    let (mut final_entries, selection) = if let Some(entries) = streamed_entries_for_nested {
        (entries, selection)
    } else {
        // The parent may have changed since the first batch. Always pair
        // candidates with the child references from the very same read.
        drop(selection);
        collect_filelist_entries_with_cancel(&filelist, root, kinds, req.max_depth, should_cancel)?
    };
    let replaced = selection
        .apply(
            &filelist,
            root,
            &mut final_entries,
            req.max_depth,
            should_cancel,
        )
        .map_err(|err| err.to_string())?;

    // A late child reference can force a second root read. Its provenance
    // replaces the initial one only when those rows replace the first stream.
    let cache_hit = if replaced {
        selection.from_cache
    } else {
        initial_cache_hit
    };
    if cache_hit {
        sink.record_filelist_cache_hit();
    }
    if replaced {
        let mut entries = final_entries.into_iter();
        let first_batch = entries
            .by_ref()
            .take(FILELIST_BATCH_SIZE)
            .collect::<Vec<_>>();
        if tx_res
            .send(IndexResponse::ReplaceAll {
                request_id: req.request_id,
                entries: first_batch,
            })
            .is_err()
        {
            warn!(
                flow = "index",
                source_kind = "filelist",
                event = "receiver_closed",
                request_id = req.request_id,
                "worker response receiver closed during replace"
            );
            return Err("index receiver closed".to_string());
        }
        loop {
            let batch = entries
                .by_ref()
                .take(FILELIST_BATCH_SIZE)
                .collect::<Vec<_>>();
            if batch.is_empty() {
                break;
            }
            if tx_res
                .send(IndexResponse::Batch {
                    request_id: req.request_id,
                    entries: batch,
                })
                .is_err()
            {
                warn!(
                    flow = "index",
                    source_kind = "filelist",
                    event = "receiver_closed",
                    request_id = req.request_id,
                    "worker response receiver closed during replacement batch"
                );
                return Err("index receiver closed".to_string());
            }
        }
    }
    info!(
        flow = "index",
        source_kind = "filelist",
        event = "finished",
        request_id = req.request_id,
        source = ?source,
        "worker request finished"
    );
    Ok(source)
}

fn stream_walker_index(
    tx_res: &impl IndexResponseSink,
    req: &IndexRequest,
    root: &Path,
    shutdown: &AtomicBool,
    generation: &impl RequestGeneration,
) -> std::result::Result<IndexSource, String> {
    // Walker skips unreadable descendants, but an unreadable root must not
    // replace the last committed snapshot with an empty successful index.
    // Keep this probe after source selection so a readable root FileList does
    // not acquire an additional directory-listing permission requirement.
    let should_cancel = || shutdown.load(Ordering::Relaxed) || !generation.matches(req);
    if should_cancel() {
        return Err("superseded".into());
    }
    std::fs::read_dir(root)
        .map_err(|error| format!("cannot read index root {}: {error}", root.display()))?;
    let source = IndexSource::Walker;
    info!(
        flow = "index",
        source_kind = "walker",
        event = "started",
        request_id = req.request_id,
        tab_id = req.tab_id,
        root = %root.display(),
        include_files = req.include_files,
        include_dirs = req.include_dirs,
        "worker request started"
    );
    if tx_res
        .send(IndexResponse::Started {
            request_id: req.request_id,
            source: source.clone(),
        })
        .is_err()
    {
        warn!(
            flow = "index",
            source_kind = "walker",
            event = "receiver_closed",
            request_id = req.request_id,
            "worker response receiver closed before start"
        );
        return Err("index receiver closed".to_string());
    }

    let mut cancel_check_budget = 0usize;
    let mut emitted_entries = 0usize;
    let settings = walker_runtime_settings(&current_runtime_config());
    let mut batch = WalkerBatch::new(settings.adaptive_max_limit);
    let max_entries = walker_entry_limit(req.complete_walker_snapshot, settings.max_entries);
    let mut truncated = false;
    let mut metrics = WalkerMetrics::new(settings.backend);
    let mut stream_err: Option<String> = None;

    // Capture before enumeration so a retargeted alias cannot authorize a write.
    // Ordinary search must still work on read-only or unidentifiable roots.
    let walked = if req.complete_walker_snapshot {
        Some(crate::indexer::WalkedRoot::capture(root).map_err(|e| e.to_string())?)
    } else if req.covers_full_tree() {
        crate::indexer::WalkedRoot::capture(root).ok()
    } else {
        None
    };
    let projection = root_projection::WalkerProjection::new(root, &req.root);
    let handle_entry = |event: Option<AdaptiveWalkerEntry>| -> bool {
        if event.is_some() {
            cancel_check_budget = cancel_check_budget.saturating_add(1);
            if cancel_check_budget >= 64 {
                cancel_check_budget = 0;
                if should_cancel() {
                    stream_err = Some("superseded".to_string());
                    return false;
                }
            }
        }
        // Idle notifications and excluded rows can both end a burst without
        // adding an entry. Neither consumes the request's entry limit.
        let entry = event.and_then(|AdaptiveWalkerEntry { path, file_type }| {
            let (kind, kind_known) =
                classify_walker_entry(&path, file_type, req.include_files, req.include_dirs)?;
            Some(IndexEntry {
                path: projection.project(&path).unwrap_or(path),
                kind,
                kind_known,
            })
        });
        if entry.is_some() {
            if emitted_entries >= max_entries {
                truncated = true;
                return false;
            }
            emitted_entries = emitted_entries.saturating_add(1);
            metrics.entries_emitted = emitted_entries;
        }
        if !batch.publish(tx_res, req.request_id, &mut metrics, entry) {
            stream_err = Some("index receiver closed".to_string());
            return false;
        }
        true
    };

    let mut adaptive_metrics = walk_adaptive_with_options_and_idle(
        root,
        settings.adaptive_max_limit,
        settings.adaptive_initial_limit,
        req.include_files,
        req.include_dirs,
        crate::indexer::WalkOptions {
            max_depth: req.max_depth,
            follow_links: req.follow_links,
        },
        handle_entry,
        should_cancel,
    );
    let failures = std::mem::take(&mut adaptive_metrics.failures);
    metrics.record_adaptive(adaptive_metrics);

    if stream_err.is_none() && should_cancel() {
        stream_err = Some("superseded".to_string());
    }

    if let Some(err) = stream_err {
        if settings.metrics_enabled {
            log_walker_metrics(req, &metrics, &err, &settings.metrics_log_path);
        }
        return Err(err);
    }

    let reusable = req.covers_full_tree() && !truncated && metrics.read_dir_errors == 0;
    if req.complete_walker_snapshot
        && (!req.covers_full_tree() || truncated || metrics.read_dir_errors != failures.len())
    {
        return Err(format!(
            "Walker scan incomplete ({} enumeration errors, truncated: {truncated}). No FileList was changed. Check access and retry.",
            metrics.read_dir_errors
        ));
    }
    if let Some(mut walked) = walked.filter(|_| reusable || req.complete_walker_snapshot) {
        let mut warnings = Vec::with_capacity(failures.len());
        for failure in failures {
            let relative = failure.relative_path.to_str().unwrap_or_default();
            let warning = crate::indexer::auto::Warning {
                path: relative.replace(std::path::MAIN_SEPARATOR, "/"),
                reason: failure.reason,
            };
            if !failure.recoverable || !warning.valid() {
                return Err(format!(
                    "Walker scan incomplete at {}: {}. No FileList was changed.",
                    root.join(&failure.relative_path).display(),
                    warning.reason
                ));
            }
            warnings.push(warning);
        }
        walked.warnings =
            crate::indexer::auto::Warnings::collect(warnings).map_err(|e| e.to_string())?;
        tx_res
            .record_walked_root(walked, reusable.then_some(req.follow_links))
            .map_err(|_| "Cannot record Walker root")?;
    }
    if !batch.flush(tx_res, req.request_id, &mut metrics) {
        if settings.metrics_enabled {
            log_walker_metrics(req, &metrics, "receiver_closed", &settings.metrics_log_path);
        }
        return Err("index receiver closed".to_string());
    }
    if truncated
        && tx_res
            .send(IndexResponse::Truncated {
                request_id: req.request_id,
                limit: max_entries,
            })
            .is_err()
    {
        warn!(
            flow = "index",
            source_kind = "walker",
            event = "receiver_closed",
            request_id = req.request_id,
            "worker response receiver closed during truncation notice"
        );
        if settings.metrics_enabled {
            log_walker_metrics(req, &metrics, "receiver_closed", &settings.metrics_log_path);
        }
        return Err("index receiver closed".to_string());
    }
    if settings.metrics_enabled {
        log_walker_metrics(
            req,
            &metrics,
            if truncated { "truncated" } else { "finished" },
            &settings.metrics_log_path,
        );
    }
    info!(
        flow = "index",
        source_kind = "walker",
        event = "finished",
        request_id = req.request_id,
        emitted_entries,
        truncated,
        "worker request finished"
    );
    Ok(source)
}

fn build_index_request(
    sink: &impl IndexResponseSink,
    req: &IndexRequest,
    require_filelist: bool,
    snapshot_filter: bool,
    shutdown: &AtomicBool,
    generation: &impl RequestGeneration,
    resolve_root: &dyn Fn(&Path) -> PathBuf,
) -> Result<IndexSource, String> {
    let request_is_current = || !shutdown.load(Ordering::Relaxed) && generation.matches(req);
    if !request_is_current() {
        return Err("superseded".into());
    }
    if !req.include_files && !req.include_dirs {
        sink.send(IndexResponse::Started {
            request_id: req.request_id,
            source: IndexSource::None,
        })
        .map_err(|_| "index receiver closed".to_string())?;
        return Ok(IndexSource::None);
    }
    let root = resolve_root(&req.root);
    // Discovery uses the inverse of the freshness predicate. Recheck after
    // potentially blocking canonicalization before entering any further I/O.
    if !request_is_current() {
        return Err("superseded".into());
    }
    if req.use_filelist || require_filelist {
        match find_filelist_in_first_level_cancellable(&root, || !request_is_current()) {
            Err(_) => Err("superseded".into()),
            Ok(Some(filelist)) => {
                // Keep all rows available for subsequent in-memory toggles.
                let both;
                let selected = if snapshot_filter && (!req.include_files || !req.include_dirs) {
                    both = IndexRequest {
                        include_files: true,
                        include_dirs: true,
                        ..req.clone()
                    };
                    &both
                } else {
                    req
                };
                stream_filelist_index(sink, selected, &root, filelist, shutdown, generation)
            }
            Ok(None) if !request_is_current() => Err("superseded".into()),
            Ok(None) if require_filelist => Err(
                "FileList was required but none was found in the root. Restore it before retrying."
                    .into(),
            ),
            Ok(None) => stream_walker_index(sink, req, &root, shutdown, generation),
        }
    } else {
        stream_walker_index(sink, req, &root, shutdown, generation)
    }
}

type SpawnedIndexWorkers = (
    BoundedSender<IndexRequest>,
    Receiver<IndexResponse>,
    Arc<Mutex<HashMap<u64, Arc<IndexResponseMailbox>>>>,
    Vec<thread::JoinHandle<()>>,
);

pub(super) fn spawn_index_worker(
    shutdown: Arc<AtomicBool>,
    latest_request_ids: Arc<Mutex<HashMap<u64, u64>>>,
) -> SpawnedIndexWorkers {
    let response_mailboxes = Arc::new(Mutex::new(HashMap::new()));
    spawn_index_workers(
        shutdown,
        latest_request_ids,
        response_mailboxes,
        Arc::new(|root| root.canonicalize().unwrap_or_else(|_| root.to_path_buf())),
        !cfg!(test),
    )
}

#[cfg(test)]
fn spawn_index_worker_with(
    shutdown: Arc<AtomicBool>,
    latest_request_ids: Arc<Mutex<HashMap<u64, u64>>>,
    response_mailboxes: Arc<Mutex<HashMap<u64, Arc<IndexResponseMailbox>>>>,
    resolve_root: Arc<dyn Fn(&Path) -> PathBuf + Send + Sync>,
) -> SpawnedIndexWorkers {
    spawn_index_workers(
        shutdown,
        latest_request_ids,
        response_mailboxes,
        resolve_root,
        false,
    )
}

fn spawn_index_workers(
    shutdown: Arc<AtomicBool>,
    latest_request_ids: Arc<Mutex<HashMap<u64, u64>>>,
    response_mailboxes: Arc<Mutex<HashMap<u64, Arc<IndexResponseMailbox>>>>,
    resolve_root: Arc<dyn Fn(&Path) -> PathBuf + Send + Sync>,
    isolated: bool,
) -> SpawnedIndexWorkers {
    let pool = isolated.then(|| process::ProcessPool::new(Arc::clone(&shutdown)));
    spawn_index_workers_with_pool(
        shutdown,
        latest_request_ids,
        response_mailboxes,
        resolve_root,
        pool,
    )
}

#[cfg(test)]
pub(super) fn spawn_isolated_index_workers_for_test(
    shutdown: Arc<AtomicBool>,
    latest: Arc<Mutex<HashMap<u64, u64>>>,
    executable: PathBuf,
) -> SpawnedIndexWorkers {
    let pool = process::ProcessPool::new_with_executable(Arc::clone(&shutdown), executable);
    spawn_index_workers_with_pool(
        shutdown,
        latest,
        Arc::new(Mutex::new(HashMap::new())),
        Arc::new(|root| root.canonicalize().unwrap_or_else(|_| root.to_path_buf())),
        Some(pool),
    )
}

fn spawn_index_workers_with_pool(
    shutdown: Arc<AtomicBool>,
    latest_request_ids: Arc<Mutex<HashMap<u64, u64>>>,
    response_mailboxes: Arc<Mutex<HashMap<u64, Arc<IndexResponseMailbox>>>>,
    resolve_root: Arc<dyn Fn(&Path) -> PathBuf + Send + Sync>,
    pool: Option<(Arc<process::ProcessPool>, thread::JoinHandle<()>)>,
) -> SpawnedIndexWorkers {
    let (tx_req, rx_req) = bounded_request_channel::<IndexRequest>(2);
    let (_tx_res, rx_res) = mpsc::channel::<IndexResponse>();
    let rx_req = Arc::new(Mutex::new(rx_req));
    let mut handles = Vec::new();
    let process_pool = pool.map(|(pool, reaper)| {
        handles.push(reaper);
        pool
    });

    let preparation = process_pool
        .as_ref()
        .map(|_| PreparationThread::for_pool(&mut handles))
        .unwrap_or_default();

    for worker_index in 0..2 {
        let preparation = preparation.clone();
        let rx_req_worker = Arc::clone(&rx_req);
        let latest_request_ids_worker = Arc::clone(&latest_request_ids);
        let response_mailboxes_worker = Arc::clone(&response_mailboxes);
        let shutdown_worker = Arc::clone(&shutdown);
        let resolve_root_worker = Arc::clone(&resolve_root);
        let process_pool_worker = process_pool.clone();
        let worker_id = format!("flistwalker-index-{worker_index}");
        let handle = thread::Builder::new()
            .name(worker_id.clone())
            .spawn(move || loop {
                let req = {
                    let Ok(rx) = rx_req_worker.lock() else {
                        break;
                    };
                    match rx.recv_tracked() {
                        Ok(received) => received,
                        Err(_) => break,
                    }
                };
                let (req, inflight) = req;
                #[cfg(test)]
                let mut _processing_return =
                    RequestPerfReturnGuard(super::index_mailbox::take_perf_request(
                        Arc::as_ptr(&latest_request_ids_worker) as usize,
                        req.request_id,
                    ));
                let mailbox = mailbox_for_dequeued_request(
                    response_mailboxes_worker.as_ref(),
                    req.request_id,
                );
                let Some(mailbox) = mailbox else {
                    #[cfg(test)]
                    if let Some(handle) = &_processing_return.0 {
                        handle
                            .lock()
                            .expect("index observation")
                            .skipped_closed_before_start = true;
                    }
                    continue;
                };
                #[cfg(test)]
                if _processing_return.0.is_none() && mailbox.perf_enabled() {
                    _processing_return.0 = Some(mailbox.perf_handle());
                }
                let tx_res_worker = MailboxResponseSink {
                    preparation: preparation.clone(),
                    filelist: Default::default(),
                    request_id: req.request_id,
                    root: req.root.clone(),
                    tab_id: req.tab_id,
                    mailbox,
                    shutdown: Arc::clone(&shutdown_worker),
                    latest_request_ids: Arc::clone(&latest_request_ids_worker),
                };
                if shutdown_worker.load(Ordering::Relaxed) {
                    trace_worker_snapshot(
                        inflight.load(),
                        "index",
                        "terminal",
                        WorkerTraceContext {
                            worker_id: &worker_id,
                            request_id: Some(req.request_id),
                            tab_id: Some(req.tab_id),
                            epoch: None,
                            outcome: "canceled",
                        },
                    );
                    if tx_res_worker
                        .send(IndexResponse::Canceled {
                            request_id: req.request_id,
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }

                let is_current = latest_request_ids_worker
                    .lock()
                    .map(|latest| latest.get(&req.tab_id).copied() == Some(req.request_id))
                    .unwrap_or(false);
                if !is_current {
                    trace_worker_snapshot(
                        inflight.load(),
                        "index",
                        "terminal",
                        WorkerTraceContext {
                            worker_id: &worker_id,
                            request_id: Some(req.request_id),
                            tab_id: Some(req.tab_id),
                            epoch: None,
                            outcome: "stale",
                        },
                    );
                    let _ = tx_res_worker.send(IndexResponse::Canceled {
                        request_id: req.request_id,
                    });
                    continue;
                }

                if !req.include_files && !req.include_dirs {
                    if tx_res_worker
                        .send(IndexResponse::Started {
                            request_id: req.request_id,
                            source: IndexSource::None,
                        })
                        .is_err()
                    {
                        warn!(
                            flow = "index",
                            source_kind = "none",
                            event = "receiver_closed",
                            request_id = req.request_id,
                            "worker response receiver closed before empty start"
                        );
                        // Request mailboxes are closed during normal tab/root lifecycle
                        // cleanup. Their lifetime must not terminate the resident worker.
                        continue;
                    }
                    if tx_res_worker
                        .send(IndexResponse::Finished {
                            request_id: req.request_id,
                            source: IndexSource::None,
                        })
                        .is_err()
                    {
                        warn!(
                            flow = "index",
                            source_kind = "none",
                            event = "receiver_closed",
                            request_id = req.request_id,
                            "worker response receiver closed before empty finish"
                        );
                        continue;
                    }
                    trace_worker_snapshot(
                        inflight.load(),
                        "index",
                        "terminal",
                        WorkerTraceContext {
                            worker_id: &worker_id,
                            request_id: Some(req.request_id),
                            tab_id: Some(req.tab_id),
                            epoch: None,
                            outcome: "completed",
                        },
                    );
                    continue;
                }

                let result = if let Some(pool) = &process_pool_worker {
                    match pool.run(&req, &tx_res_worker) {
                        Ok(outcome) => {
                            let outcome = outcome.label();
                            let snapshot = tx_res_worker.mailbox.snapshot();
                            let source_kind = snapshot
                                .as_ref()
                                .map_or("none", |snapshot| index_source_kind(&snapshot.source));
                            info!(
                                flow = "index",
                                source_kind,
                                event = outcome,
                                request_id = req.request_id,
                                tab_id = req.tab_id,
                                "isolated worker lifecycle completed"
                            );
                            trace_worker_snapshot(
                                inflight.load(),
                                "index",
                                "terminal",
                                WorkerTraceContext {
                                    worker_id: &worker_id,
                                    request_id: Some(req.request_id),
                                    tab_id: Some(req.tab_id),
                                    epoch: None,
                                    outcome,
                                },
                            );
                            continue;
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    if let Some(plan) = tx_res_worker.mailbox.ignore_plan.get().filter(|p| p.reload)
                    {
                        let rules = plan.previous.refresh(
                            &crate::ignore_list::IgnoreSource::Auto,
                            &req.root,
                            true,
                        );
                        if tx_res_worker.mailbox.accept_rules(rules).is_err() {
                            let _ = tx_res_worker.send(IndexResponse::Canceled {
                                request_id: req.request_id,
                            });
                            continue;
                        }
                    }
                    build_index_request(
                        &tx_res_worker,
                        &req,
                        tx_res_worker.mailbox.require_filelist,
                        tx_res_worker.mailbox.snapshot_filter,
                        shutdown_worker.as_ref(),
                        latest_request_ids_worker.as_ref(),
                        resolve_root_worker.as_ref(),
                    )
                };

                match result {
                    Ok(source) => {
                        let source_kind = index_source_kind(&source);
                        info!(
                            flow = "index",
                            source_kind,
                            event = "completed",
                            request_id = req.request_id,
                            "worker lifecycle completed"
                        );
                        if tx_res_worker
                            .send(IndexResponse::Finished {
                                request_id: req.request_id,
                                source: source.clone(),
                            })
                            .is_err()
                        {
                            warn!(
                                flow = "index",
                                source_kind,
                                event = "receiver_closed",
                                request_id = req.request_id,
                                "worker response receiver closed before finish"
                            );
                            continue;
                        }
                        trace_worker_snapshot(
                            inflight.load(),
                            "index",
                            "terminal",
                            WorkerTraceContext {
                                worker_id: &worker_id,
                                request_id: Some(req.request_id),
                                tab_id: Some(req.tab_id),
                                epoch: None,
                                outcome: "completed",
                            },
                        );
                    }
                    Err(error) => {
                        if error == "superseded" {
                            info!(
                                flow = "index",
                                event = "superseded",
                                request_id = req.request_id,
                                "worker request superseded"
                            );
                            let _ = tx_res_worker.send(IndexResponse::Canceled {
                                request_id: req.request_id,
                            });
                            trace_worker_snapshot(
                                inflight.load(),
                                "index",
                                "terminal",
                                WorkerTraceContext {
                                    worker_id: &worker_id,
                                    request_id: Some(req.request_id),
                                    tab_id: Some(req.tab_id),
                                    epoch: None,
                                    outcome: "canceled",
                                },
                            );
                            continue;
                        }
                        warn!(
                            flow = "index",
                            event = "failed",
                            request_id = req.request_id,
                            error = %error,
                            "worker request failed"
                        );
                        if tx_res_worker
                            .send(IndexResponse::Failed {
                                request_id: req.request_id,
                                error,
                            })
                            .is_err()
                        {
                            warn!(
                                flow = "index",
                                event = "receiver_closed",
                                request_id = req.request_id,
                                "worker response receiver closed before failure"
                            );
                            continue;
                        }
                        trace_worker_snapshot(
                            inflight.load(),
                            "index",
                            "terminal",
                            WorkerTraceContext {
                                worker_id: &worker_id,
                                request_id: Some(req.request_id),
                                tab_id: Some(req.tab_id),
                                epoch: None,
                                outcome: "failed",
                            },
                        );
                    }
                }
            })
            .expect("spawn index worker");
        handles.push(handle);
    }

    (tx_req, rx_res, response_mailboxes, handles)
}

pub(super) fn mailbox_for_dequeued_request(
    response_mailboxes: &Mutex<HashMap<u64, Arc<IndexResponseMailbox>>>,
    request_id: u64,
) -> Option<Arc<IndexResponseMailbox>> {
    // Regression guard: cleanup is the terminal owner transition for a request.
    // Never recreate a missing mailbox here; a dequeued stale request must be dropped.
    // Paired test: tc_206_dequeued_worker_request_regression_cannot_recreate_mailbox_after_cleanup.
    response_mailboxes
        .lock()
        .ok()
        .and_then(|mailboxes| mailboxes.get(&request_id).cloned())
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests;

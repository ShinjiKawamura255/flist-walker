//! Read-only indexing children with bounded, pollable supervision.
use super::{IndexEntry, IndexRequest, IndexResponse, IndexResponseSink, MailboxResponseSink};
use crate::app::freshness::{observe_file, FileObservation, SnapshotFreshness};
use crate::indexer::IndexSource;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
#[cfg_attr(unix, path = "process/output_unix.rs")]
#[cfg_attr(windows, path = "process/output_windows.rs")]
mod output;
use output::{wait_after_eof, PollableOutput};
mod wire;
use wire::{Decoder, Event, Frame, Protocol, Request, Source};
const INTERNAL_FLAG: &str = "--internal-index-worker-v1";
// A typical Windows cache frame fits in one overlapped read. The
// decoder still consumes and checks cancellation in 16 KiB slices.
#[cfg(windows)]
const READ_SIZE: usize = 128 * 1024;
#[cfg(unix)]
const READ_SIZE: usize = wire::READ_SLICE;
const POLL: Duration = Duration::from_millis(5);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
static PHYSICAL: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Lease(&'static AtomicUsize);
impl Lease {
    fn acquire(counter: &'static AtomicUsize, limit: usize) -> Result<Self, String> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < limit).then_some(n + 1)
            })
            .map(|_| Self(counter))
            .map_err(|_| {
                "index process capacity exhausted; termination is pending, retry later".into()
            })
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
struct ReapItem {
    child: Child,
    output: PollableOutput,
    _lease: Lease,
}
impl ReapItem {
    fn terminate_and_poll(&mut self) -> bool {
        // The lease covers both process exit and any outstanding Windows read.
        let output_done = self.output.cancel_and_poll();
        let exited = match self.child.try_wait() {
            Ok(Some(_)) => true,
            _ => {
                let _ = self.child.kill();
                matches!(self.child.try_wait(), Ok(Some(_)))
            }
        };
        exited && output_done
    }
}
// OS-refused termination is retained with its physical lease, including after
// bounded shutdown. A later pool retries these same owners; it cannot overbook.
fn retained_children() -> &'static Mutex<Vec<ReapItem>> {
    static RETAINED: OnceLock<Mutex<Vec<ReapItem>>> = OnceLock::new();
    RETAINED.get_or_init(|| Mutex::new(Vec::with_capacity(4)))
}
struct ReaperState {
    pending: Mutex<Vec<ReapItem>>,
    stopping: AtomicBool,
    active: AtomicUsize,
    retired: AtomicBool,
}
impl ReaperState {
    fn retain_unconfirmed(&self, item: ReapItem) {
        let mut queue = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if self.retired.load(Ordering::Acquire) {
            retained_children()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(item);
        } else {
            queue.push(item);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProcessOutcome {
    Completed,
    Failed,
}
impl ProcessOutcome {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

struct ChildOwner {
    item: Option<ReapItem>,
    reaper: Arc<ReaperState>,
}
impl ChildOwner {
    fn live(&mut self) -> &mut ReapItem {
        self.item.as_mut().expect("live child owner")
    }
    fn mark_reaped(&mut self) {
        self.item.take();
    }
}
impl Drop for ChildOwner {
    fn drop(&mut self) {
        if let Some(mut item) = self.item.take() {
            if !item.terminate_and_poll() {
                // The same pending lock orders retirement and late admission.
                // Keep the physical lease even if shutdown already ended reaping.
                self.reaper.retain_unconfirmed(item);
            }
        }
    }
}
pub(super) struct ProcessPool {
    #[cfg(test)]
    executable: Option<PathBuf>,
    reaper: Arc<ReaperState>,
    shutdown: Arc<AtomicBool>,
}
impl ProcessPool {
    pub(super) fn new(shutdown: Arc<AtomicBool>) -> (Arc<Self>, JoinHandle<()>) {
        let retained = std::mem::take(
            &mut *retained_children()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let reaper = Arc::new(ReaperState {
            pending: Mutex::new(retained),
            stopping: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            retired: AtomicBool::new(false),
        });
        let pool = Arc::new(Self {
            #[cfg(test)]
            executable: None,
            reaper: reaper.clone(),
            shutdown: shutdown.clone(),
        });
        let handle = thread::spawn(move || {
            let mut stopping_at = None;
            loop {
                let mut queue = reaper.pending.lock().unwrap_or_else(|e| e.into_inner());
                queue.retain_mut(|item| !item.terminate_and_poll());
                if reaper.stopping.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
                    let start = stopping_at.get_or_insert_with(Instant::now);
                    if queue.is_empty() && reaper.active.load(Ordering::Acquire) == 0 {
                        reaper.retired.store(true, Ordering::Release);
                        break;
                    }
                    if start.elapsed() >= SHUTDOWN_GRACE {
                        reaper.retired.store(true, Ordering::Release);
                        retained_children()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .append(&mut queue);
                        break;
                    }
                }
                drop(queue);
                thread::sleep(POLL);
            }
        });
        (pool, handle)
    }
    #[cfg(test)]
    pub(super) fn new_with_executable(
        shutdown: Arc<AtomicBool>,
        executable: PathBuf,
    ) -> (Arc<Self>, JoinHandle<()>) {
        let (mut pool, reaper) = Self::new(shutdown);
        Arc::get_mut(&mut pool)
            .expect("newly created exclusive pool")
            .executable = Some(executable);
        (pool, reaper)
    }
    pub(super) fn run(
        &self,
        req: &IndexRequest,
        sink: &MailboxResponseSink,
    ) -> Result<ProcessOutcome, String> {
        let snapshot = serde_json::to_string(&Request::capture(req, &sink.mailbox))
            .map_err(|e| e.to_string())?;
        if snapshot.len() > 16_384 {
            return Err("index worker settings exceed argument limit".into());
        }
        #[cfg(test)]
        let executable = self
            .executable
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_exe)
            .map_err(|e| e.to_string())?;
        #[cfg(not(test))]
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = Command::new(executable);
        command.arg(INTERNAL_FLAG).arg(&req.root).arg(snapshot);
        self.run_command(req, sink, &mut command)
    }
    fn run_command(
        &self,
        req: &IndexRequest,
        sink: &MailboxResponseSink,
        command: &mut Command,
    ) -> Result<ProcessOutcome, String> {
        if self.shutdown.load(Ordering::Acquire) || !sink.request_is_current() {
            return Err("superseded".into());
        }
        let _active = Lease::acquire(&ACTIVE, 2)?;
        let lease = Lease::acquire(&PHYSICAL, 4)?;
        self.reaper.active.fetch_add(1, Ordering::AcqRel);
        struct Running<'a>(&'a ReaperState);
        impl Drop for Running<'_> {
            fn drop(&mut self) {
                self.0.active.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let _running = Running(&self.reaper);
        sink.mailbox.record_worker_phase("Starting index process");
        let (output, writer) =
            PollableOutput::pair().map_err(|e| format!("cannot create index process pipe: {e}"))?;
        let cached = sink
            .mailbox
            .ignore_plan
            .get()
            .and_then(|p| p.previous.patterns.clone())
            .filter(|p| p.has_directories());
        command
            .stdin(if cached.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(writer)
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let spawned = command.spawn();
        // Command retains custom stdio across spawns. Release the parent's writer
        // immediately so the last child write can be followed by EOF.
        command.stdout(Stdio::null());
        let child = spawned.map_err(|e| format!("cannot start index process: {e}"))?;
        // Register cleanup immediately, before any further fallible operation.
        let mut owner = ChildOwner {
            item: Some(ReapItem {
                child,
                output,
                _lease: lease,
            }),
            reaper: self.reaper.clone(),
        };
        // Keep rules out of process arguments. Never block the supervisor on
        // a pipe: killing/reaping the child closes its reader on cancellation.
        if let Some(patterns) = cached {
            static WRITERS: AtomicUsize = AtomicUsize::new(0);
            let lease = Lease::acquire(&WRITERS, 4)?;
            let input = owner.live().child.stdin.take().ok_or("missing rule pipe")?;
            thread::Builder::new()
                .name("flistwalker-index-rules".into())
                .spawn(move || {
                    let _lease = lease;
                    // The child requires a complete JSON value; a short write fails the request.
                    let _ =
                        serde_json::to_writer(std::io::BufWriter::new(input), &patterns.lines());
                })
                .map_err(|e| format!("cannot start rule transfer: {e}"))?;
        }
        let mut decoder = Decoder::default();
        let mut protocol = Protocol::new();
        let mut eof = false;
        let mut exit = None;
        let mut closing_at: Option<Instant> = None;
        let current = || !self.shutdown.load(Ordering::Acquire) && sink.request_is_current();
        loop {
            if !current() {
                return Err("superseded".into());
            }
            let was_eof = eof;
            if !eof {
                match owner.live().output.read_for(POLL) {
                    Ok(Some([])) => eof = true,
                    Ok(Some(bytes)) => {
                        decoder.follow_cache(&protocol);
                        decoder
                            .consume(bytes, current, |frame| protocol.accept(frame, req, sink))?;
                        continue;
                    }
                    Ok(None) => protocol.flush_cache(sink)?,
                    Err(e) => return Err(format!("index process output failed: {e}")),
                }
            }
            if exit.is_none() {
                exit = owner
                    .live()
                    .child
                    .try_wait()
                    .map_err(|e| format!("index process status failed: {e}"))?;
            }
            if (protocol.terminal() || eof || exit.is_some()) && closing_at.is_none() {
                closing_at = Some(Instant::now());
            }
            if closing_at.is_some_and(|start| start.elapsed() >= Duration::from_secs(1)) {
                return Err("index process did not close output and exit after completion".into());
            }
            if let Some(status) = exit {
                if eof {
                    owner.mark_reaped();
                    if !decoder.is_empty() {
                        return Err("index process exited with partial IPC frame".into());
                    }
                    if !status.success() {
                        return Err(format!("index process exited unexpectedly: {status}"));
                    }
                    if !protocol.terminal() {
                        return Err("index process exited without terminal response".into());
                    }
                    return protocol.publish_terminal(sink);
                }
            }
            // After EOF the pipe is permanently readable. Only process exit
            // remains, so avoid spinning while preserving the closing deadline.
            if eof {
                wait_after_eof(&owner.live().child, !was_eof, POLL);
            }
        }
    }
}

impl Drop for ProcessPool {
    fn drop(&mut self) {
        self.reaper.stopping.store(true, Ordering::Release);
    }
}
struct ChildWriter<W> {
    output: W,
    request_id: u64,
    tab_id: u64,
    sequence: u64,
    prefix_rows: usize,
    baseline: Option<(Source, FileObservation)>,
}
impl<W: Write> ChildWriter<W> {
    fn new(output: W, request_id: u64, tab_id: u64) -> Self {
        Self {
            output,
            request_id,
            tab_id,
            sequence: 0,
            prefix_rows: 0,
            baseline: None,
        }
    }

    fn serialize_event(&self, event: Event) -> Result<Vec<u8>, ()> {
        serde_json::to_vec(&Frame {
            shared_root: None,
            version: 1,
            request_id: self.request_id,
            tab_id: self.tab_id,
            sequence: self.sequence,
            event,
        })
        .map_err(|_| ())
    }

    fn write_frame(&mut self, data: &[u8]) -> Result<(), ()> {
        if data.len() > wire::MAX_FRAME {
            return Err(());
        }
        self.sequence = self.sequence.checked_add(1).ok_or(())?;
        self.output
            .write_all(&(data.len() as u32).to_le_bytes())
            .map_err(|_| ())?;
        self.output.write_all(data).map_err(|_| ())?;
        self.output.flush().map_err(|_| ())
    }

    fn write_cache_capacity(&mut self, rows: usize, prefix_entries: bool) -> Result<(), ()> {
        let data = self.serialize_event(Event::CacheCapacity { rows })?;
        self.write_frame(&data)?;
        self.prefix_rows = if prefix_entries { rows } else { 0 };
        Ok(())
    }

    fn write_binary_batch(
        &mut self,
        entries: Vec<IndexEntry>,
        replace: bool,
        utf8_entries: bool,
        root: &std::path::Path,
    ) -> Result<(), ()> {
        if replace {
            self.prefix_rows = 0;
        }
        let cached = entries.len() <= self.prefix_rows;
        self.prefix_rows = self.prefix_rows.saturating_sub(entries.len());
        if cached && self.try_write_cached_prefix(&entries, root)? {
            return Ok(());
        }
        self.write_binary_entries(entries, replace, utf8_entries)
    }

    fn begin_data_frame(&self, replace: bool) -> Result<Vec<u8>, ()> {
        let entries = Vec::new();
        let event = if replace {
            Event::ReplaceAll { entries }
        } else {
            Event::Batch { entries }
        };
        let mut data = self.serialize_event(event)?;
        // Keep the canonical v1 envelope and open its trailing entries array.
        // Reject a schema change before publishing an incorrectly framed batch.
        if !data.ends_with(br#""entries":[]}}"#) {
            return Err(());
        }
        data.truncate(data.len() - DATA_FRAME_TRAILER.len());
        Ok(data)
    }

    fn write_entries(&mut self, entries: Vec<IndexEntry>, replace: bool) -> Result<(), ()> {
        if entries.is_empty() && !replace {
            return Ok(());
        }
        let mut data = self.begin_data_frame(replace)?;
        let mut encoded = Vec::new();
        let mut count = 0;
        let mut size = 0;
        for entry in entries {
            encoded.clear();
            serde_json::to_writer(&mut encoded, &wire::Entry::encode(entry).map_err(|_| ())?)
                .map_err(|_| ())?;
            // v1 counts encoded entry bytes only, excluding commas and envelope.
            if count > 0 && (size + encoded.len() > 1024 * 1024 || count == wire::MAX_ENTRIES) {
                data.extend_from_slice(DATA_FRAME_TRAILER);
                self.write_frame(&data)?;
                data = self.begin_data_frame(false)?;
                count = 0;
                size = 0;
            }
            if count > 0 {
                data.push(b',');
            }
            data.extend_from_slice(&encoded);
            count += 1;
            size += encoded.len();
        }
        data.extend_from_slice(DATA_FRAME_TRAILER);
        self.write_frame(&data)
    }
}
const DATA_FRAME_TRAILER: &[u8] = b"]}}";

struct ChildSink {
    root: PathBuf,
    patterns: OnceLock<Arc<crate::ignore_list::Patterns>>,
    binary_entries: bool,
    utf8_entries: bool,
    prefix_entries: bool,
    report_cache_capacity: bool,
    filelist_from_cache: std::cell::Cell<bool>,
    walked_root: OnceLock<(crate::indexer::WalkedRoot, bool)>,
    writer: Mutex<ChildWriter<std::io::Stdout>>,
}
impl ChildSink {
    fn emit(&self, event: Event) -> Result<(), ()> {
        let mut writer = self.writer.lock().map_err(|_| ())?;
        let data = writer.serialize_event(event)?;
        writer.write_frame(&data)
    }
    fn phase(&self, phase: &str) -> Result<(), ()> {
        self.emit(Event::Phase {
            phase: phase.into(),
        })
    }
    fn snapshot(&self, source: &IndexSource, initial: bool) -> Result<(), ()> {
        let wire = Source::encode(source).map_err(|_| ())?;
        self.phase("Observing FileList freshness")?;
        let current = match source {
            IndexSource::FileList(path) => observe_file(path),
            _ => FileObservation::Unavailable,
        };
        let baseline = {
            let mut writer = self.writer.lock().map_err(|_| ())?;
            if initial {
                writer.baseline = Some((wire.clone(), current.clone()));
            }
            writer
                .baseline
                .as_ref()
                .filter(|(s, _)| s == &wire)
                .map(|(_, b)| b.clone())
                .ok_or(())?
        };
        let walked_root = self
            .walked_root
            .get()
            .map(|(root, _)| {
                wire::NativePath::encode(&root.path).map(|path| (path, root.identity.clone()))
            })
            .transpose()
            .map_err(|_| ())?;
        let mut warnings = Vec::new();
        if let Some((walked, _)) = self.walked_root.get() {
            let total = walked.warnings.len();
            for (path, reason) in walked.warnings.rows() {
                warnings.push(crate::indexer::auto::Warning {
                    path: path.into(),
                    reason: reason.into(),
                });
                if total > wire::WARNING_CHUNK && warnings.len() == wire::WARNING_CHUNK {
                    self.emit(Event::ScanWarnings {
                        total,
                        rows: std::mem::take(&mut warnings),
                    })?;
                }
            }
            if total > wire::WARNING_CHUNK && !warnings.is_empty() {
                self.emit(Event::ScanWarnings {
                    total,
                    rows: std::mem::take(&mut warnings),
                })?;
            }
        }
        self.emit(Event::Snapshot {
            filelist_from_cache: self.filelist_from_cache.get(),
            warnings,
            reusable_walker: self
                .walked_root
                .get()
                .is_some_and(|(_, reusable)| *reusable),
            walked_root,
            source: wire,
            baseline,
            current,
        })
    }
    fn finish(&self, source: IndexSource) -> Result<(), ()> {
        self.snapshot(&source, false)?;
        self.emit(Event::Finished {
            source: Source::encode(&source).map_err(|_| ())?,
        })
    }
    fn entries(&self, mut entries: Vec<IndexEntry>, replace: bool) -> Result<(), ()> {
        if let Some(patterns) = self.patterns.get() {
            super::resolve_ignore_dirs(&self.root, patterns, &mut entries, || false);
        }
        let mut writer = self.writer.lock().map_err(|_| ())?;
        if self.binary_entries {
            writer.write_binary_batch(entries, replace, self.utf8_entries, &self.root)
        } else {
            writer.write_entries(entries, replace)
        }
    }
}
impl IndexResponseSink for ChildSink {
    fn record_filelist_cache_hit(&self) {
        self.filelist_from_cache.set(true);
    }
    fn try_flat_cache(
        &self,
        cache: &crate::indexer::CachedFileList,
        canceled: &dyn Fn() -> bool,
    ) -> Result<bool, ()> {
        if !self.binary_entries
            || !self.prefix_entries
            || !self.report_cache_capacity
            || self.patterns.get().is_some_and(|p| p.has_directories())
        {
            return Ok(false);
        }
        self.writer.lock().map_err(|_| ())?.try_write_flat_cache(
            &self.root,
            cache,
            self.utf8_entries,
            canceled,
        )
    }

    fn cache_capacity(&self, rows: usize) -> Result<(), ()> {
        if self.report_cache_capacity {
            self.writer
                .lock()
                .map_err(|_| ())?
                .write_cache_capacity(rows, self.prefix_entries)?;
        }
        Ok(())
    }
    fn record_walked_root(
        &self,
        root: crate::indexer::WalkedRoot,
        reusable_follow_links: Option<bool>,
    ) -> Result<(), ()> {
        self.walked_root
            .set((root, reusable_follow_links.is_some()))
            .map_err(|_| ())
    }
    fn send(&self, response: IndexResponse) -> Result<(), ()> {
        match response {
            IndexResponse::Started { source, .. } => {
                self.emit(Event::Started {
                    source: Source::encode(&source).map_err(|_| ())?,
                })?;
                self.snapshot(&source, true)?;
                self.phase(match source {
                    IndexSource::FileList(_) => "Reading FileList",
                    IndexSource::Walker => "Walking directory",
                    IndexSource::None => "Indexing",
                })
            }
            IndexResponse::Batch { entries, .. } => self.entries(entries, false),
            IndexResponse::ReplaceAll { entries, .. } => self.entries(entries, true),
            IndexResponse::Truncated { limit, .. } => self.emit(Event::Truncated { limit }),
            _ => Err(()),
        }
    }
}
// A private child serves a single immutable request. Only the parent
// can supersede it and the supervisor still checks every read and kills
// stale children. Do not lock and hash a one-element map for each path.
struct ChildGeneration {
    tab_id: u64,
    request_id: u64,
}

impl super::RequestGeneration for ChildGeneration {
    fn matches(&self, req: &IndexRequest) -> bool {
        self.tab_id == req.tab_id && self.request_id == req.request_id
    }
}

/// Dispatch before tracing, updater, persisted settings or normal CLI parsing.
pub(crate) fn run_internal_if_requested() -> anyhow::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(INTERNAL_FLAG)) {
        return Ok(false);
    }
    let root = PathBuf::from(
        args.next()
            .ok_or_else(|| anyhow::anyhow!("missing private indexing root"))?,
    );
    let raw = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing private indexing request"))?;
    let raw = raw
        .to_str()
        .filter(|s| s.len() <= 16_384)
        .ok_or_else(|| anyhow::anyhow!("invalid private indexing request"))?;
    anyhow::ensure!(
        args.next().is_none(),
        "unexpected private indexing argument"
    );
    let request = serde_json::from_str::<Request>(raw)?;
    let reload_ignore = request.reload_ignore;
    let cached = if request.cached_patterns {
        let input = std::io::stdin().lock().take(wire::MAX_FRAME as u64 + 1);
        let lines: Vec<(String, bool)> = serde_json::from_reader(input)?;
        crate::ignore_list::Patterns::compile(&lines)?
    } else {
        None
    };
    let binary_entries = request.binary_entries;
    let utf8_entries = request.utf8_entries;
    let prefix_entries = request.prefix_entries && binary_entries && (cfg!(unix) || utf8_entries);
    let report_cache_capacity = request.report_cache_capacity;
    let require_filelist = request.require_filelist;
    let snapshot_filter = request.snapshot_filter;
    let req = request.into_request(root).map_err(anyhow::Error::msg)?;
    let sink = ChildSink {
        root: req.root.clone(),
        patterns: OnceLock::new(),
        binary_entries,
        utf8_entries,
        prefix_entries,
        report_cache_capacity,
        filelist_from_cache: Default::default(),
        walked_root: OnceLock::new(),
        writer: Mutex::new(ChildWriter::new(
            std::io::stdout(),
            req.request_id,
            req.tab_id,
        )),
    };
    let shutdown = AtomicBool::new(false);
    let latest = ChildGeneration {
        tab_id: req.tab_id,
        request_id: req.request_id,
    };
    let patterns = if reload_ignore {
        let _ = sink.phase("Reading Ignore List");
        let rules = crate::ignore_list::IgnoreSource::Auto
            .load(&req.root, true)
            .map_err(|e| format!("{e:#}"));
        let effective = rules.as_ref().map(|r| r.patterns.clone()).unwrap_or(cached);
        sink.emit(Event::Ignore { rules })
            .map_err(|_| anyhow::anyhow!("private Ignore List IPC failed"))?;
        effective
    } else {
        cached
    };
    if let Some(patterns) = patterns {
        let _ = sink.patterns.set(patterns);
    }
    let _ = sink.phase("Resolving root and detecting source");
    match super::build_index_request(
        &sink,
        &req,
        require_filelist,
        snapshot_filter,
        &shutdown,
        &latest,
        &|root| std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
    ) {
        Ok(source) => {
            sink.finish(source)
                .map_err(|()| anyhow::anyhow!("private index IPC closed"))?;
        }
        Err(error) => {
            sink.emit(Event::Failed {
                error: error.chars().take(1024).collect(),
            })
            .map_err(|()| anyhow::anyhow!("private index IPC closed"))?;
        }
    }
    Ok(true)
}
#[cfg(test)]
mod tests;

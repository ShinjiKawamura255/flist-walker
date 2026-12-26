//! Overlap IPC decoding and hint registration with filtering the preceding
//! frames. Only the index worker owns this stream, never the GUI or mailbox.
use super::*;
use crate::app::index_mailbox::{FileListBuilder, PreparedBatch};
use crate::app::index_worker::preparation_thread::Completion;
use std::sync::mpsc::{self, Receiver, SyncSender};

type Rows = Vec<IndexEntry>;

enum Work {
    Raw(Rows),
    Packed(super::binary::Packed),
}

// A send precedes the oldest receive, so the two endpoints together own
// at most two preceding frames plus the current one, even during teardown.
const AHEAD: usize = 2;

pub(super) struct Stream {
    job: Assembly,
    helper: Option<Preparer>,
}

pub(super) enum Append {
    Staged { stop: bool },
    Unprepared(Rows),
}

impl Stream {
    pub(super) fn new(job: Assembly, sink: &MailboxResponseSink) -> Self {
        let helper = if !job.needs_page() && job.has_preparation_work() {
            Preparer::start(sink)
        } else {
            None
        };
        Self { job, helper }
    }

    pub(super) fn can_pack(&self) -> bool {
        // Only the first four mirrored frames need separate raw rows.
        // Further matches can fill a sparse page from packed frames.
        !self.job.needs_page()
    }

    pub(super) fn can_defer_root(&self) -> bool {
        self.helper.as_ref().is_some_and(|h| h.expand_root)
    }

    pub(super) fn wait_for_room(
        &mut self,
        count: usize,
        sink: &MailboxResponseSink,
    ) -> Result<bool, String> {
        let inflight = count + self.helper.as_ref().map_or(0, |h| h.pending * MAX_ENTRIES);
        self.job
            .wait_for_room(inflight, || sink.request_is_current())
            .map_err(|_| "superseded".into())
    }

    pub(super) fn append_packed(
        &mut self,
        entries: super::binary::Packed,
        sink: &MailboxResponseSink,
    ) -> Result<bool, String> {
        if let Some(helper) = &mut self.helper {
            return helper.submit(Work::Packed(entries), &mut self.job, sink);
        }
        let rows = entries.into_rows()?;
        let (batch, rows) = sink
            .filelist
            .get()
            .ok_or("missing FileList worker")?
            .prepare_packed(rows, || sink.request_is_current())
            .map_err(|_| "superseded")?;
        self.job
            .append(batch, rows)
            .map_err(|_| "superseded".into())
    }

    pub(super) fn append(
        &mut self,
        rows: Rows,
        sink: &MailboxResponseSink,
    ) -> Result<Append, String> {
        if !self.wait_for_room(rows.len(), sink)? {
            return Ok(Append::Unprepared(rows));
        }
        if self.job.page_incomplete()
            && (rows.len() != MAX_ENTRIES
                || rows
                    .iter()
                    .any(|r| r.path.as_os_str().len() > COMPACT_PATH_LIMIT))
        {
            return Ok(Append::Unprepared(rows));
        }
        if let Some(helper) = &mut self.helper {
            // Only send frames whose preparation cannot decline. A long
            // path or live resolution ends read-ahead for this request.
            if rows.iter().all(|r| {
                r.path.as_os_str().len() <= COMPACT_PATH_LIMIT && FileListBuilder::can_prepare(r)
            }) {
                let stop = helper.submit(Work::Raw(rows), &mut self.job, sink)?;
                return Ok(Append::Staged { stop });
            }
            self.drain(sink)?;
            self.helper = None;
        }
        let Some(batch) = sink
            .filelist
            .get()
            .ok_or("missing FileList worker")?
            .prepare(&rows, || sink.request_is_current())
            .map_err(|_| "superseded")?
        else {
            return Ok(Append::Unprepared(rows));
        };
        let stop = if self.job.needs_page() {
            let stop = self
                .job
                .append(batch, rows.clone())
                .map_err(|_| "superseded")?;
            sink.publish(
                IndexResponse::Batch {
                    request_id: sink.request_id,
                    entries: rows,
                },
                false,
            )
            .map_err(|_| "superseded")?;
            if !stop && !self.job.needs_page() {
                self.helper = Preparer::start(sink);
            }
            stop
        } else {
            self.job.append(batch, rows).map_err(|_| "superseded")?
        };
        Ok(Append::Staged { stop })
    }

    // Flush on an idle pipe too, so a pause after a short frame cannot
    // hide ready work or prevent a tab/query transition.
    pub(super) fn flush(&mut self, sink: &MailboxResponseSink) -> Result<bool, String> {
        self.drain(sink)?;
        self.job
            .handoff_on_idle(|| sink.request_is_current())
            .map_err(|_| "superseded".into())
    }

    fn drain(&mut self, sink: &MailboxResponseSink) -> Result<(), String> {
        if let Some(helper) = &mut self.helper {
            while helper.pending > 0 {
                helper.receive(&mut self.job, sink)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        sink: &MailboxResponseSink,
    ) -> Result<Option<(crate::app::tab_state::ReplayRows, usize)>, String> {
        self.drain(sink)?;
        drop(self.helper);
        self.job
            .finish(|| sink.request_is_current())
            .map_err(|_| "superseded".into())
    }
}

struct Channels {
    work: SyncSender<Work>,
    results: Receiver<(PreparedBatch, Vec<crate::app::Entry>)>,
    handle: Completion,
}

struct Preparer {
    channels: Option<Channels>,
    pending: usize,
    expand_root: bool,
}

impl Preparer {
    fn start(sink: &MailboxResponseSink) -> Option<Self> {
        // One optional helper across all requests. Contention or a failed
        // spawn leaves the ordinary, serial worker fully functional.
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        let lease = Lease::acquire(&RUNNING, 1).ok()?;
        let builder = Arc::clone(sink.filelist.get()?);
        let expand_root = builder.can_expand_root();
        let (work, rx) = mpsc::sync_channel::<Work>(AHEAD);
        let (tx, results) = mpsc::sync_channel(AHEAD);
        let latest = Arc::clone(&sink.latest_request_ids);
        let shutdown = Arc::clone(&sink.shutdown);
        let (tab, id) = (sink.tab_id, sink.request_id);
        let handle = sink.preparation.run(move || {
            let _lease = lease;
            let current = || {
                !shutdown.load(Ordering::Relaxed)
                    && latest.lock().is_ok_and(|map| map.get(&tab) == Some(&id))
            };
            while let Ok(work) = rx.recv() {
                let prepared = match work {
                    Work::Raw(rows) => builder.prepare_frame(rows, current),
                    Work::Packed(frame) => {
                        let Ok(rows) = frame.into_rows() else { break };
                        builder.prepare_packed(rows, current)
                    }
                };
                let Ok((batch, rows)) = prepared else {
                    break;
                };
                if tx.send((batch, rows)).is_err() {
                    break;
                }
            }
        })?;
        Some(Self {
            channels: Some(Channels {
                work,
                results,
                handle,
            }),
            pending: 0,
            expand_root,
        })
    }

    fn channels(&self) -> &Channels {
        self.channels.as_ref().expect("open until drop")
    }

    // Either end can disconnect first when the request is superseded.
    // Check after the channel operation, including on a failed send.
    fn current<T>(sink: &MailboxResponseSink, value: Option<T>) -> Result<T, String> {
        if !sink.request_is_current() {
            return Err("superseded".into());
        }
        value.ok_or_else(|| "FileList preparation stopped".into())
    }

    fn submit(
        &mut self,
        work: Work,
        stage: &mut Assembly,
        sink: &MailboxResponseSink,
    ) -> Result<bool, String> {
        debug_assert!(self.pending <= AHEAD);
        Self::current(sink, self.channels().work.send(work).ok())?;
        self.pending += 1;
        // A newly submitted batch may itself satisfy a pending loan.
        // Append it (or its predecessor) before deciding to end the stream.
        if self.pending > AHEAD || stage.stop_requested() {
            self.receive(stage, sink)
        } else {
            Ok(false)
        }
    }

    fn receive(
        &mut self,
        stage: &mut Assembly,
        sink: &MailboxResponseSink,
    ) -> Result<bool, String> {
        // A search may arrive with up to AHEAD older frames in flight.
        // Drain those replies in order before lending a single snapshot.
        loop {
            let (batch, rows) = Self::current(sink, self.channels().results.recv().ok())?;
            self.pending -= 1;
            let stop = stage
                .append_buffered(batch, rows, self.pending)
                .map_err(|_| "superseded")?;
            if !stop || self.pending == 0 {
                return Ok(stop);
            }
        }
    }
}

impl Drop for Preparer {
    fn drop(&mut self) {
        if let Some(c) = self.channels.take() {
            // Release both directions before joining, including on a
            // malformed frame or cancellation with a full reply queue.
            drop(c.work);
            drop(c.results);
            c.handle.join();
        }
    }
}

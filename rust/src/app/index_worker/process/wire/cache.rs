//! FileList cache frame admission, batching and fallback to the ordinary
//! index stream. Only original input frames count against the announced rows.
use super::*;

#[derive(Default)]
pub(super) struct CacheBatches {
    pub(super) remaining: usize,
    pending: Vec<IndexEntry>,
    assembly: Option<preparation::Stream>,
    saturated_stream: bool,
}

impl CacheBatches {
    pub(super) fn packed_stream(&self) -> Option<&preparation::Stream> {
        if !self.pending.is_empty() {
            return None;
        }
        self.assembly.as_ref().filter(|stream| stream.can_pack())
    }

    pub(super) fn before_control(
        &mut self,
        event: &Event,
        sink: &MailboxResponseSink,
    ) -> Result<(), String> {
        // Never hand off a failed build. Previously held ordinary rows
        // still precede the control event, even on failure.
        if matches!(event, Event::Failed { .. }) {
            self.assembly = None;
        } else {
            self.finish_assembly(sink)?;
        }
        self.flush(sink)?;
        if matches!(event, Event::ReplaceAll { .. }) {
            self.remaining = 0;
        }
        Ok(())
    }

    fn finish_assembly(&mut self, sink: &MailboxResponseSink) -> Result<(), String> {
        let Some(job) = self.assembly.take() else {
            return Ok(());
        };
        let rows = job.finish(sink)?;
        let Some((rows, sent)) = rows else {
            return Ok(());
        };
        // The page is already in the ordinary stream. All staged rows are
        // unprobed FileList records, so their hint codes are reversible.
        let mut rows = rows.into_rows().skip(sent);
        loop {
            if !sink.request_is_current() {
                return Err("superseded".into());
            }
            let entries = rows
                .by_ref()
                .take(MAX_ENTRIES)
                .map(|e| IndexEntry {
                    kind: e.kind.unwrap_or_else(crate::entry::EntryKind::file),
                    path: e.into_path(),
                    kind_known: false,
                })
                .collect::<Vec<_>>();
            if entries.is_empty() {
                return Ok(());
            }
            sink.publish(
                IndexResponse::Batch {
                    request_id: sink.request_id,
                    entries,
                },
                false,
            )
            .map_err(|_| "superseded")?;
        }
    }

    pub(super) fn flush(&mut self, sink: &MailboxResponseSink) -> Result<(), String> {
        if let Some(stream) = &mut self.assembly {
            if stream.flush(sink)? {
                self.finish_assembly(sink)?;
            }
        }
        self.saturated_stream = false;
        if !self.pending.is_empty() {
            sink.publish(
                IndexResponse::Batch {
                    request_id: sink.request_id,
                    entries: std::mem::take(&mut self.pending),
                },
                false,
            )
            .map_err(|()| "superseded".to_string())?;
        }
        Ok(())
    }

    // None means that the assembly or the bounded pending batch owns the
    // rows. Only the protocol publishes a returned batch.
    pub(super) fn admit(
        &mut self,
        frame: Frame,
        n: usize,
        first: bool,
        pressure: (bool, bool),
        sink: &MailboxResponseSink,
    ) -> Result<Option<Vec<IndexEntry>>, String> {
        let (under_pressure, full) = pressure;
        if self.assembly.is_some() && n > self.remaining {
            self.finish_assembly(sink)?;
        }
        // A full queue means the producer outran a GUI frame. Keep
        // packing similar short cache rows across GUI drains until
        // a timeout, control message or ineligible frame breaks the run.
        if full && self.pending.is_empty() && self.remaining > 0 && sink.filelist.get().is_some() {
            self.saturated_stream = true;
        }
        // Shared frames have already passed the strict capacity check.
        // Ordinary batches may outlive the cache hint. Charge once before
        // any packed fallback, pending-row merge or replay.
        self.remaining = self.remaining.saturating_sub(n);
        let entries = match frame.event {
            // An earlier frame in this read may already have ended assembly.
            Event::Packed { rows } if self.packed_stream().is_some() => {
                if let Some(short) = rows.admission() {
                    let stream = self.assembly.as_mut().ok_or("missing FileList assembly")?;
                    if stream.wait_for_room(n, sink)? {
                        self.saturated_stream &= short;
                        let stop = stream.append_packed(rows, sink)?;
                        if stop || self.remaining == 0 {
                            self.finish_assembly(sink)?;
                        }
                        return Ok(None);
                    }
                    self.finish_assembly(sink)?;
                }
                rows.entries().collect()
            }
            other => other.batch_entries()?,
        };
        self.admit_ordinary(
            entries,
            first,
            frame.shared_root.is_some(),
            under_pressure,
            sink,
        )
    }

    fn admit_ordinary(
        &mut self,
        entries: Vec<Entry>,
        first: bool,
        shared_root: bool,
        under_pressure: bool,
        sink: &MailboxResponseSink,
    ) -> Result<Option<Vec<IndexEntry>>, String> {
        self.saturated_stream =
            self.saturated_stream && Entry::short_cache_frame(&entries, &self.pending);
        if !self.saturated_stream
            && self.pending.len() >= 2 * MAX_ENTRIES
            && (self.pending.len() > 2 * MAX_ENTRIES
                // A held pair of hints cannot take a plain third frame.
                || self.pending[0].kind.needs_resolution()
                || !under_pressure
                || entries.len() != MAX_ENTRIES
                || !entries
                    .iter()
                    .all(|row| !row.kind_known && row.kind == 0 && row.path.compact()))
        {
            self.flush(sink)?;
        }
        let can_hold = !first && self.remaining >= MAX_ENTRIES && entries.len() == MAX_ENTRIES;
        let pair = can_hold && self.pending.is_empty();
        let mut rows = std::mem::take(&mut self.pending);
        rows.reserve_exact(
            if (pair && self.assembly.is_none())
                || (self.saturated_stream && rows.len() == 2 * MAX_ENTRIES)
            {
                2 * MAX_ENTRIES
            } else {
                entries.len()
            },
        );
        for entry in entries {
            rows.push(entry.decode()?);
        }
        let Some(rows) = self.stage(rows, first && shared_root, sink)? else {
            return Ok(None);
        };
        let hold_short = self.saturated_stream && can_hold && rows.len() < 4 * MAX_ENTRIES;
        let hold_pair = !self.saturated_stream
            && can_hold
            && under_pressure
            && rows.len() == 2 * MAX_ENTRIES
            && sink.filelist.get().is_some()
            && rows.iter().all(|row| {
                !row.kind_known
                    && row.kind == crate::entry::EntryKind::file()
                    && row.path.as_os_str().len() <= COMPACT_PATH_LIMIT
            });
        if pair || hold_short || hold_pair {
            self.pending = rows;
            return Ok(None);
        }
        Ok(Some(rows))
    }

    fn stage(
        &mut self,
        mut rows: Vec<IndexEntry>,
        start: bool,
        sink: &MailboxResponseSink,
    ) -> Result<Option<Vec<IndexEntry>>, String> {
        // Positive directory probes are generation-local. Deliver
        // their original marker through the ordinary publisher
        // before preparing the corresponding filter candidates.
        if (start || self.assembly.is_some())
            && rows.iter().any(|row| row.kind.is_dir == Some(true))
        {
            self.finish_assembly(sink)?;
        } else if start {
            if let Some(builder) = sink.filelist.get() {
                self.assembly = Assembly::start(
                    &sink.mailbox,
                    builder,
                    &rows,
                    self.remaining + rows.len(),
                    || sink.request_is_current(),
                )
                .map_err(|_| "superseded")?
                .map(|job| preparation::Stream::new(job, sink));
            }
        } else if let Some(stream) = &mut self.assembly {
            match stream.append(rows, sink)? {
                preparation::Append::Staged { stop } => {
                    if stop || self.remaining == 0 {
                        self.finish_assembly(sink)?;
                    }
                    return Ok(None);
                }
                preparation::Append::Unprepared(unprepared) => {
                    self.finish_assembly(sink)?;
                    rows = unprepared;
                }
            }
        }
        Ok(Some(rows))
    }
}

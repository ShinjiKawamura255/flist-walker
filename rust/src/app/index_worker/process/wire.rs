//! Private, versioned IPC. Paths retain native units rather than lossy Unicode.
use super::*;
use crate::app::index_mailbox::Assembly;
use crate::entry::EntryDisplayKind;
use crate::runtime_config::RuntimeConfig;
use serde::{Deserialize, Serialize};

mod binary;
mod preparation;

pub(super) const READ_SLICE: usize = 16 * 1024;
pub(super) const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_PATH_UNITS: usize = 65_536;
pub(super) const MAX_ENTRIES: usize = super::super::FILELIST_BATCH_SIZE;
// A third frame is only worthwhile for cheap, untyped rows. Bound both
// native input units and the retained decoded paths of the waiting pair.
const COMPACT_PATH_LIMIT: usize = 256;
// Limit each full frame by its total path bytes, so a few longer names
// can use space left by short ones. Three waiting frames plus row slots:
// 3 * 144 + 4 * 32 < 2 * (256 + 32) on 64-bit, excluding string spare capacity.
const SHORT_PATH_MEAN_LIMIT: usize = 144;
// Even 256 maximally escaped 4,608-byte warnings fit an 8 MiB frame.
pub(super) const WARNING_CHUNK: usize = 256;

#[cfg(unix)]
type NativeUnit = u8;
#[cfg(windows)]
type NativeUnit = u16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct NativePath(Vec<NativeUnit>);
impl NativePath {
    pub(super) fn encode(path: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        let units = {
            use std::os::unix::ffi::OsStrExt;
            path.as_os_str().as_bytes().to_vec()
        };
        #[cfg(windows)]
        let units = {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str().encode_wide().collect::<Vec<_>>()
        };
        if units.len() > MAX_PATH_UNITS {
            return Err("index IPC path exceeds native-unit limit".into());
        }
        Ok(Self(units))
    }
    fn from_path_buf(path: PathBuf) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bytes = path.into_os_string().into_vec();
            if bytes.len() > MAX_PATH_UNITS {
                return Err("index IPC path exceeds native-unit limit".into());
            }
            Ok(Self(bytes))
        }
        #[cfg(windows)]
        Self::encode(&path)
    }

    pub(super) fn decode(&self) -> Result<PathBuf, String> {
        self.clone().into_path()
    }

    fn into_path(self) -> Result<PathBuf, String> {
        if self.0.len() > MAX_PATH_UNITS || self.0.contains(&0) {
            return Err("invalid native IPC path".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_vec(self.0).into())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_wide(&self.0).into())
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "path", rename_all = "snake_case")]
pub(super) enum Source {
    FileList(NativePath),
    Walker,
    None,
}
impl Source {
    pub(super) fn encode(source: &IndexSource) -> Result<Self, String> {
        Ok(match source {
            IndexSource::FileList(p) => Self::FileList(NativePath::encode(p)?),
            IndexSource::Walker => Self::Walker,
            IndexSource::None => Self::None,
        })
    }
    pub(super) fn decode(&self) -> Result<IndexSource, String> {
        Ok(match self {
            Self::FileList(p) => IndexSource::FileList(p.decode()?),
            Self::Walker => IndexSource::Walker,
            Self::None => IndexSource::None,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    walker_max_entries: usize,
    walker_metrics: bool,
    #[serde(default)]
    walker_metrics_log_path: String,
    walker_adaptive_initial_limit: Option<usize>,
    walker_adaptive_max_limit: Option<usize>,
}
impl Settings {
    fn capture() -> Self {
        let c = crate::runtime_config::current_runtime_config();
        Self {
            walker_max_entries: c.walker_max_entries,
            walker_metrics: c.developer.walker_metrics,
            walker_metrics_log_path: c.developer.walker_metrics_log_path,
            walker_adaptive_initial_limit: c.developer.walker_adaptive_initial_limit,
            walker_adaptive_max_limit: c.developer.walker_adaptive_max_limit,
        }
    }
    pub(super) fn install(self) -> Result<(), String> {
        if self.walker_max_entries == 0 || self.walker_metrics_log_path.len() > 4096 {
            return Err("invalid index settings snapshot".into());
        }
        let mut c = RuntimeConfig {
            walker_max_entries: self.walker_max_entries,
            ..RuntimeConfig::default()
        };
        c.developer.walker_metrics = self.walker_metrics;
        c.developer.walker_metrics_log_path = self.walker_metrics_log_path;
        c.developer.walker_adaptive_initial_limit = self.walker_adaptive_initial_limit;
        c.developer.walker_adaptive_max_limit = self.walker_adaptive_max_limit;
        crate::runtime_config::set_process_runtime_config(c);
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    request_id: u64,
    tab_id: u64,
    use_filelist: bool,
    #[serde(default)]
    pub(super) require_filelist: bool,
    #[serde(default)]
    pub(super) snapshot_filter: bool,
    // Requests without this extension retain the original JSON byte stream.
    #[serde(default)]
    pub(super) binary_entries: bool,
    #[serde(default)]
    pub(super) utf8_entries: bool,
    #[serde(default)]
    pub(super) prefix_entries: bool,
    #[serde(default)]
    pub(super) report_cache_capacity: bool,
    include_files: bool,
    include_dirs: bool,
    max_depth: crate::indexer::MaxDepth,
    follow_links: bool,
    complete_walker_snapshot: bool,
    #[serde(default)]
    pub(super) reload_ignore: bool,
    #[serde(default)]
    pub(super) cached_patterns: bool,
    pub(super) settings: Settings,
}
impl Request {
    pub(super) fn capture(
        r: &IndexRequest,
        mailbox: &crate::app::index_mailbox::IndexResponseMailbox,
    ) -> Self {
        Self {
            request_id: r.request_id,
            tab_id: r.tab_id,
            use_filelist: r.use_filelist,
            require_filelist: mailbox.require_filelist,
            snapshot_filter: mailbox.snapshot_filter,
            binary_entries: true,
            utf8_entries: cfg!(windows),
            prefix_entries: r.use_filelist,
            report_cache_capacity: true,
            include_files: r.include_files,
            include_dirs: r.include_dirs,
            max_depth: r.max_depth,
            follow_links: r.follow_links,
            complete_walker_snapshot: r.complete_walker_snapshot,
            reload_ignore: mailbox.ignore_plan.get().is_some_and(|p| p.reload),
            cached_patterns: mailbox.ignore_plan.get().is_some_and(|p| {
                p.previous
                    .patterns
                    .as_ref()
                    .is_some_and(|p| p.has_directories())
            }),
            settings: Settings::capture(),
        }
    }
    pub(super) fn into_request(self, root: PathBuf) -> Result<IndexRequest, String> {
        self.settings.install()?;
        Ok(IndexRequest {
            request_id: self.request_id,
            tab_id: self.tab_id,
            root,
            use_filelist: self.use_filelist,
            include_files: self.include_files,
            include_dirs: self.include_dirs,
            max_depth: self.max_depth,
            follow_links: self.follow_links,
            complete_walker_snapshot: self.complete_walker_snapshot,
        })
    }
}

// Only the binary decoder can supply a validated string or a packed
// frame. JSON keeps its native-unit array (including non-Unicode filenames).
#[derive(Serialize, Deserialize)]
#[serde(untagged, from = "NativePath")]
enum EntryPath {
    Native(NativePath),
    #[serde(skip)]
    Utf8(String),
    #[serde(skip)]
    Packed(crate::app::catalog_entry::PackedPath),
}

impl From<NativePath> for EntryPath {
    fn from(path: NativePath) -> Self {
        Self::Native(path)
    }
}

impl EntryPath {
    fn decoded_byte_bound(&self) -> usize {
        match self {
            Self::Utf8(path) => path.len(),
            Self::Packed(path) => path.bytes.len(),
            // A Windows native unit can expand to three WTF-8 bytes.
            Self::Native(path) => path.0.len() * if cfg!(windows) { 3 } else { 1 },
        }
    }

    fn compact(&self) -> bool {
        match self {
            Self::Native(path) => path.0.len() <= COMPACT_PATH_LIMIT,
            Self::Packed(path) => path.bytes.len() <= COMPACT_PATH_LIMIT,
            Self::Utf8(path) => {
                path.len() <= COMPACT_PATH_LIMIT
                    || (cfg!(windows)
                        && path.len() <= COMPACT_PATH_LIMIT * 3
                        && path.encode_utf16().count() <= COMPACT_PATH_LIMIT)
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    #[cfg_attr(test, serde(serialize_with = "observe_entry_serialization"))]
    path: EntryPath,
    kind: u8,
    kind_known: bool,
}
#[cfg(test)]
thread_local! {
    pub(super) static SERIALIZED_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
fn observe_entry_serialization<S: serde::Serializer>(
    path: &EntryPath,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    SERIALIZED_ENTRIES.with(|count| count.set(count.get() + 1));
    path.serialize(serializer)
}
impl Entry {
    pub(super) fn encode(e: IndexEntry) -> Result<Self, String> {
        Ok(Self {
            path: NativePath::from_path_buf(e.path)?.into(),
            kind: Self::kind_code(e.kind),
            kind_known: e.kind_known,
        })
    }
    fn kind_code(kind: crate::entry::EntryKind) -> u8 {
        match kind.display {
            EntryDisplayKind::File if kind.is_dir.is_none() => 6,
            EntryDisplayKind::Dir if kind.is_dir.is_none() => 7,
            EntryDisplayKind::File => 0,
            EntryDisplayKind::Dir => 1,
            EntryDisplayKind::Link if kind.cached_link_is_dir.is_some() => {
                if kind.cached_link_is_dir == Some(true) {
                    9
                } else {
                    8
                }
            }
            EntryDisplayKind::Link => match kind.is_dir {
                Some(false) => 2,
                Some(true) => 3,
                None => 4,
            },
            EntryDisplayKind::Other => 5,
        }
    }
    // Do not mix plain cache frames and frames that require a hint index.
    // In particular, a lone hint must not expand an ordinary waiting pair.
    fn short_cache_frame(entries: &[Self], pending: &[IndexEntry]) -> bool {
        if entries.len() != MAX_ENTRIES {
            return false;
        }
        let hinted = entries[0].kind != 0;
        if pending
            .first()
            .is_some_and(|row| row.kind.needs_resolution() != hinted)
        {
            return false;
        }
        // Charge the frame by actual bytes (conservatively for UTF-16).
        // A single path must still fit the compact per-row bound.
        let mut remaining = MAX_ENTRIES * SHORT_PATH_MEAN_LIMIT;
        entries.iter().all(|row| {
            let bytes = row.path.decoded_byte_bound();
            if bytes > COMPACT_PATH_LIMIT || bytes > remaining {
                return false;
            }
            remaining -= bytes;
            !row.kind_known
                && if hinted {
                    matches!(row.kind, 4 | 6..=9)
                } else {
                    row.kind == 0
                }
        })
    }

    // Live kinds and generation-local directory probes still travel
    // through the ordinary publisher, which owns their interpretation.
    fn eligible(kind: u8, known: bool, len: usize) -> bool {
        !known && matches!(kind, 0 | 4 | 6..=9) && len <= COMPACT_PATH_LIMIT
    }

    fn packable(&self) -> bool {
        matches!(&self.path, EntryPath::Packed(p) if Self::eligible(self.kind, self.kind_known, p.bytes.len()))
    }

    fn into_packed(self) -> Result<crate::app::Entry, String> {
        debug_assert!(self.packable());
        let kind = self.checked_kind()?;
        let EntryPath::Packed(path) = self.path else {
            return Err("missing packed path".into());
        };
        Ok(crate::app::Entry::packed(
            path,
            (self.kind != 0).then_some(kind),
        ))
    }

    fn checked_kind(&self) -> Result<crate::entry::EntryKind, String> {
        Ok(match self.kind {
            0 => crate::entry::EntryKind::file(),
            1 => crate::entry::EntryKind::dir(),
            2 => crate::entry::EntryKind::link(false),
            3 => crate::entry::EntryKind::link(true),
            4 => crate::entry::EntryKind::link_unknown(),
            5 => crate::entry::EntryKind::other(),
            6..=9 if !self.kind_known => {
                let code = match self.kind {
                    6 => 1,
                    7 => 2,
                    8 => 4,
                    _ => 5,
                };
                crate::entry::EntryKind::filelist_hint(code).ok_or("invalid FileList hint")?
            }
            _ => return Err("invalid index IPC entry kind".into()),
        })
    }

    pub(super) fn decode(self) -> Result<IndexEntry, String> {
        let kind = self.checked_kind()?;
        Ok(IndexEntry {
            path: match self.path {
                EntryPath::Native(path) => path.into_path()?,
                EntryPath::Packed(path) => path.path().to_path_buf(),
                EntryPath::Utf8(path) => path.into(),
            },
            kind,
            kind_known: self.kind_known,
        })
    }
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Event {
    Ignore {
        rules: Result<crate::ignore_list::IgnoreRules, String>,
    },
    Phase {
        phase: String,
    },
    CacheCapacity {
        rows: usize,
    },
    Started {
        source: Source,
    },
    Batch {
        entries: Vec<Entry>,
    },
    // Decoder-only form of Batch. No new wire type or JSON input.
    #[serde(skip)]
    Packed {
        rows: binary::Packed,
    },
    ReplaceAll {
        entries: Vec<Entry>,
    },
    ScanWarnings {
        total: usize,
        rows: Vec<crate::indexer::auto::Warning>,
    },
    Snapshot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        walked_root: Option<(NativePath, crate::indexer::FileSystemObjectIdentity)>,
        #[serde(default)]
        reusable_walker: bool,
        #[serde(default)]
        filelist_from_cache: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<crate::indexer::auto::Warning>,
        source: Source,
        baseline: FileObservation,
        current: FileObservation,
    },
    Finished {
        source: Source,
    },
    Failed {
        error: String,
    },
    Truncated {
        limit: usize,
    },
}

impl Event {
    fn batch_len(&self) -> Option<usize> {
        match self {
            Self::Batch { entries } => Some(entries.len()),
            Self::Packed { rows } => Some(rows.len()),
            _ => None,
        }
    }

    fn batch_entries(self) -> Result<Vec<Entry>, String> {
        match self {
            Self::Batch { entries } => Ok(entries),
            Self::Packed { rows } => Ok(rows.entries().collect()),
            _ => Err("missing index IPC batch".into()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    pub(super) version: u32,
    pub(super) request_id: u64,
    pub(super) tab_id: u64,
    pub(super) sequence: u64,
    // Only binary decoding may attach a shared prefix. Keep it until the
    // owning request has checked the exact root and remaining cache rows.
    #[serde(skip)]
    pub(super) shared_root: Option<Vec<u8>>,
    pub(super) event: Event,
}

#[derive(Default)]
pub(super) struct Decoder {
    pub(super) pack_cache: bool,
    pub(super) defer_root: bool,
    bytes: Vec<u8>,
    expected: Option<usize>,
}
impl Decoder {
    // A read may contain several frames. A helper or a late change
    // to the stream only affects who expands paths, never their contents.
    pub(super) fn follow_cache(&mut self, protocol: &Protocol) {
        self.pack_cache = protocol.wants_packed_rows();
        self.defer_root = self.pack_cache
            && protocol
                .assembly
                .as_ref()
                .is_some_and(preparation::Stream::can_defer_root);
    }

    pub(super) fn consume(
        &mut self,
        bytes: &[u8],
        mut current: impl FnMut() -> bool,
        mut accept: impl FnMut(Frame) -> Result<(), String>,
    ) -> Result<(), String> {
        // A read may finish a maximum-size frame and already contain
        // another. Drain between slices to bound both staging and tail moves.
        for chunk in bytes.chunks(READ_SLICE) {
            if !current() {
                return Err("superseded".into());
            }
            self.push(chunk)?;
            while let Some(frame) = self.next()? {
                accept(frame)?;
            }
        }
        Ok(())
    }

    pub(super) fn push(&mut self, chunk: &[u8]) -> Result<(), String> {
        if self.bytes.len().saturating_add(chunk.len()) > MAX_FRAME + 4 + READ_SLICE {
            return Err("index IPC receive buffer limit".into());
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }
    pub(super) fn next(&mut self) -> Result<Option<Frame>, String> {
        if self.expected.is_none() && self.bytes.len() >= 4 {
            let len =
                u32::from_le_bytes(self.bytes[..4].try_into().expect("length checked")) as usize;
            if len == 0 || len > MAX_FRAME {
                return Err("invalid index IPC frame length".into());
            }
            self.expected = Some(len);
        }
        let Some(len) = self.expected else {
            return Ok(None);
        };
        if self.bytes.len() < len + 4 {
            return Ok(None);
        }
        let payload = &self.bytes[4..len + 4];
        let frame = if let Some(body) = payload.strip_prefix(binary::MAGIC) {
            binary::decode(body, binary::Format::Native)?
        } else if let Some(body) = payload.strip_prefix(binary::UTF8_MAGIC) {
            binary::decode(body, binary::Format::Utf8)?
        } else if let Some(body) = payload.strip_prefix(binary::PREFIX_MAGIC) {
            binary::decode(
                body,
                if self.defer_root {
                    binary::Format::DeferredRoot
                } else if self.pack_cache {
                    binary::Format::PackedRoot
                } else {
                    binary::Format::SharedRoot
                },
            )?
        } else {
            serde_json::from_slice(payload).map_err(|e| format!("invalid index IPC frame: {e}"))?
        };
        self.bytes.drain(..len + 4);
        self.expected = None;
        Ok(Some(frame))
    }
    pub(super) fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

pub(super) struct Protocol {
    next_sequence: u64,
    source: Option<Source>,
    data_started: bool,
    cache_remaining: usize,
    pending_cache: Vec<IndexEntry>,
    assembly: Option<preparation::Stream>,
    saturated_stream: bool,
    terminal: bool,
    snapshot: bool,
    truncated: bool,
    walker_complete: bool,
    warning_rows: Vec<crate::indexer::auto::Warning>,
    warning_total: usize,
    warning_bytes: usize,
    pending_terminal: Option<IndexResponse>,
}
impl Protocol {
    pub(super) fn new() -> Self {
        Self {
            next_sequence: 0,
            source: None,
            data_started: false,
            cache_remaining: 0,
            pending_cache: Vec::new(),
            assembly: None,
            saturated_stream: false,
            terminal: false,
            snapshot: false,
            truncated: false,
            walker_complete: false,
            warning_rows: Vec::new(),
            warning_total: 0,
            warning_bytes: 0,
            pending_terminal: None,
        }
    }
    pub(super) fn wants_packed_rows(&self) -> bool {
        self.pending_cache.is_empty()
            && self
                .assembly
                .as_ref()
                .is_some_and(preparation::Stream::can_pack)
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
    pub(super) fn flush_cache(&mut self, sink: &MailboxResponseSink) -> Result<(), String> {
        if let Some(stream) = &mut self.assembly {
            if stream.flush(sink)? {
                self.finish_assembly(sink)?;
            }
        }
        self.saturated_stream = false;
        if !self.pending_cache.is_empty() {
            sink.publish(
                IndexResponse::Batch {
                    request_id: sink.request_id,
                    entries: std::mem::take(&mut self.pending_cache),
                },
                false,
            )
            .map_err(|()| "superseded".to_string())?;
        }
        Ok(())
    }

    // A read may contain a frame that ends the assembly before this one
    // is accepted. Recheck eligibility here. None means the assembly took
    // ownership; otherwise the caller must publish the ordinary batch.
    fn admit_batch(
        &mut self,
        event: Event,
        full: bool,
        sink: &MailboxResponseSink,
    ) -> Result<Option<Vec<Entry>>, String> {
        let n = event.batch_len().ok_or("missing batch size")?;
        if self.source.is_none() || n > MAX_ENTRIES {
            return Err("index IPC data before start or excess entries".into());
        }
        if self.assembly.is_some() && n > self.cache_remaining {
            self.finish_assembly(sink)?;
        }
        // A full queue means the producer outran a GUI frame. Keep
        // packing similar short cache rows across GUI drains until
        // a timeout, control message or ineligible frame breaks the run.
        if full
            && self.pending_cache.is_empty()
            && self.cache_remaining > 0
            && sink.filelist.get().is_some()
        {
            self.saturated_stream = true;
        }
        let rows = match event {
            Event::Packed { rows } if self.wants_packed_rows() => rows,
            other => return other.batch_entries().map(Some),
        };
        if let Some(short) = rows.admission() {
            let stream = self.assembly.as_mut().ok_or("missing FileList assembly")?;
            if stream.wait_for_room(n, sink)? {
                self.saturated_stream &= short;
                self.cache_remaining -= n;
                let stop = stream.append_packed(rows, sink)?;
                if stop || self.cache_remaining == 0 {
                    self.finish_assembly(sink)?;
                }
                return Ok(None);
            }
            self.finish_assembly(sink)?;
        }
        Ok(Some(rows.entries().collect()))
    }

    pub(super) fn accept(
        &mut self,
        frame: Frame,
        req: &IndexRequest,
        sink: &MailboxResponseSink,
    ) -> Result<(), String> {
        if frame.version != 1
            || frame.request_id != req.request_id
            || frame.tab_id != req.tab_id
            || frame.sequence != self.next_sequence
            || self.terminal
        {
            return Err("index IPC version, identity or ordering mismatch".into());
        }
        let batch_len = frame.event.batch_len();
        if let Some(root) = frame.shared_root.as_deref() {
            if !req.use_filelist
                || root != req.root.as_os_str().as_encoded_bytes()
                || batch_len.is_none_or(|n| n > self.cache_remaining)
            {
                return Err("unexpected index IPC cache prefix".into());
            }
        } else if matches!(frame.event, Event::Packed { .. }) {
            return Err("missing index IPC cache prefix".into());
        }
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .ok_or("index IPC sequence overflow")?;
        let (under_pressure, full) = sink.mailbox.record_worker_activity();
        let id = req.request_id;
        if self.walker_complete
            && !matches!(
                frame.event,
                Event::Finished { .. } | Event::Failed { .. } | Event::Phase { .. }
            )
        {
            return Err("unexpected data after final Walker snapshot".into());
        }
        if self.warning_total != 0
            && !matches!(
                frame.event,
                Event::ScanWarnings { .. } | Event::Snapshot { .. } | Event::Failed { .. }
            )
        {
            return Err("incomplete Walker warning stream".into());
        }
        let first = !self.data_started;
        if matches!(frame.event, Event::Failed { .. }) {
            self.assembly = None;
        }
        if batch_len.is_none() {
            self.finish_assembly(sink)?;
            self.flush_cache(sink)?;
        }
        if matches!(frame.event, Event::ReplaceAll { .. }) {
            self.cache_remaining = 0;
        }
        if batch_len.is_some() || matches!(frame.event, Event::ReplaceAll { .. }) {
            self.data_started = true;
        }
        let response = match frame.event {
            Event::CacheCapacity { rows } => {
                if self.data_started
                    || !matches!(self.source, Some(Source::FileList(_)))
                    || !req.max_depth.is_unlimited()
                    || !(1..=crate::indexer::MAX_FILELIST_CACHE_ROWS).contains(&rows)
                    || sink.mailbox.record_cache_rows(rows).is_err()
                {
                    return Err("invalid FileList cache capacity".into());
                }
                self.cache_remaining = rows;
                return Ok(());
            }
            Event::Ignore { rules } => {
                let plan = sink
                    .mailbox
                    .ignore_plan
                    .get()
                    .filter(|plan| plan.reload && self.source.is_none())
                    .ok_or("unexpected Ignore List response")?;
                let mut rules =
                    rules.unwrap_or_else(|error| plan.previous.failed(&req.root, error));
                rules.root = Some(req.root.clone());
                return sink.mailbox.accept_rules(rules);
            }
            Event::ScanWarnings { total, rows } => {
                use crate::indexer::auto::{MAX_WARNINGS, MAX_WARNING_BYTES};
                if !req.complete_walker_snapshot
                    || !req.covers_full_tree()
                    || self.source != Some(Source::Walker)
                    || self.truncated
                    || rows.is_empty()
                    || rows.len() > WARNING_CHUNK
                    || total > MAX_WARNINGS
                    || (self.warning_total != 0 && total != self.warning_total)
                    || self.warning_rows.len() + rows.len() > total
                {
                    return Err("invalid Walker warning stream".into());
                }
                self.warning_total = total;
                for w in rows {
                    self.warning_bytes += w.weight();
                    if !w.valid() || self.warning_bytes > MAX_WARNING_BYTES {
                        return Err("invalid Walker warning row".into());
                    }
                    self.warning_rows.push(w);
                }
                return Ok(());
            }
            Event::Phase { phase } => {
                if phase.len() > 96 || phase.chars().any(char::is_control) {
                    return Err("invalid index IPC phase".into());
                }
                sink.mailbox.record_worker_phase(&phase);
                return Ok(());
            }
            Event::Started { source } => {
                if sink.mailbox.ignore_plan.get().is_some_and(|p| p.reload)
                    && sink.mailbox.loaded_rules.get().is_none()
                {
                    return Err("missing Ignore List response".into());
                }
                if self.source.is_some() {
                    return Err("duplicate index IPC start".into());
                }
                if sink.mailbox.require_filelist && !matches!(source, Source::FileList(_)) {
                    return Err("required FileList missing in index IPC".into());
                }
                let decoded = source.decode()?;
                self.source = Some(source);
                tracing::info!(
                    flow = "index",
                    source_kind = super::super::index_source_kind(&decoded),
                    event = "started",
                    request_id = id,
                    tab_id = req.tab_id,
                    "isolated worker request started"
                );
                IndexResponse::Started {
                    request_id: id,
                    source: decoded,
                }
            }
            Event::ReplaceAll { ref entries }
                if self.source.is_none() || entries.len() > MAX_ENTRIES =>
            {
                return Err("index IPC data before start or excess entries".into())
            }
            Event::Batch { .. } | Event::Packed { .. } => {
                let Some(entries) = self.admit_batch(frame.event, full, sink)? else {
                    return Ok(());
                };
                self.saturated_stream = self.saturated_stream
                    && Entry::short_cache_frame(&entries, &self.pending_cache);
                if !self.saturated_stream
                    && self.pending_cache.len() >= 2 * MAX_ENTRIES
                    && (self.pending_cache.len() > 2 * MAX_ENTRIES
                        // A held pair of hints cannot take a plain third frame.
                        || self.pending_cache[0].kind.needs_resolution()
                        || !under_pressure
                        || entries.len() != MAX_ENTRIES
                        || !entries
                            .iter()
                            .all(|row| !row.kind_known && row.kind == 0 && row.path.compact()))
                {
                    self.flush_cache(sink)?;
                }
                self.cache_remaining = self.cache_remaining.saturating_sub(entries.len());
                let can_hold =
                    !first && self.cache_remaining >= MAX_ENTRIES && entries.len() == MAX_ENTRIES;
                let pair = can_hold && self.pending_cache.is_empty();
                let mut rows = std::mem::take(&mut self.pending_cache);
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
                let start = first && frame.shared_root.is_some();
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
                            self.cache_remaining + rows.len(),
                            || sink.request_is_current(),
                        )
                        .map_err(|_| "superseded")?
                        .map(|job| preparation::Stream::new(job, sink));
                    }
                } else if let Some(stream) = &mut self.assembly {
                    match stream.append(rows, sink)? {
                        preparation::Append::Staged { stop } => {
                            if stop || self.cache_remaining == 0 {
                                self.finish_assembly(sink)?;
                            }
                            return Ok(());
                        }
                        preparation::Append::Unprepared(unprepared) => {
                            self.finish_assembly(sink)?;
                            rows = unprepared;
                        }
                    }
                }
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
                    self.pending_cache = rows;
                    return Ok(());
                }
                IndexResponse::Batch {
                    request_id: id,
                    entries: rows,
                }
            }
            Event::ReplaceAll { entries } => IndexResponse::ReplaceAll {
                request_id: id,
                entries: entries
                    .into_iter()
                    .map(Entry::decode)
                    .collect::<Result<_, _>>()?,
            },
            Event::Snapshot {
                filelist_from_cache,
                warnings,
                reusable_walker,
                walked_root,
                source,
                baseline,
                current,
            } => {
                if self.source.as_ref() != Some(&source) {
                    return Err("index IPC snapshot source mismatch".into());
                }
                let mut snapshot = SnapshotFreshness::acquired(
                    id,
                    req.root.clone(),
                    source.decode()?,
                    baseline,
                    current,
                );
                if filelist_from_cache && !matches!(source, Source::FileList(_)) {
                    return Err("unexpected FileList cache source".into());
                }
                snapshot.filelist_from_cache = filelist_from_cache;
                let warnings = if self.warning_total == 0 {
                    warnings
                } else {
                    if self.warning_rows.len() != self.warning_total || !warnings.is_empty() {
                        return Err("incomplete Walker warnings".into());
                    }
                    self.warning_total = 0;
                    std::mem::take(&mut self.warning_rows)
                };
                if !warnings.is_empty()
                    && (reusable_walker
                        || self.truncated
                        || !req.covers_full_tree()
                        || !req.complete_walker_snapshot
                        || walked_root.is_none()
                        || warnings.len() > crate::indexer::auto::MAX_WARNINGS
                        || warnings.iter().any(|w| !w.valid()))
                {
                    return Err("invalid partial Walker snapshot".into());
                }
                if reusable_walker {
                    if self.truncated || !req.covers_full_tree() || walked_root.is_none() {
                        return Err("incomplete Walker snapshot".into());
                    }
                    snapshot.reusable_walker_follow_links = Some(req.follow_links);
                }
                if let Some((path, identity)) = walked_root {
                    if (!req.complete_walker_snapshot && !reusable_walker)
                        || source != Source::Walker
                    {
                        return Err("unexpected Walker root".into());
                    }
                    self.walker_complete = true;
                    snapshot.walked_root = Some(crate::indexer::WalkedRoot {
                        path: path.decode()?,
                        warnings: crate::indexer::auto::Warnings::collect(warnings)
                            .map_err(|e| e.to_string())?,
                        identity,
                    });
                }
                sink.mailbox.set_snapshot(snapshot);
                self.snapshot = true;
                return Ok(());
            }
            Event::Finished { source } => {
                if self.source.as_ref() != Some(&source) || !self.snapshot {
                    return Err("index IPC completion without matching snapshot".into());
                }
                self.terminal = true;
                IndexResponse::Finished {
                    request_id: id,
                    source: source.decode()?,
                }
            }
            Event::Failed { error } => {
                if error.len() > 4096 {
                    return Err("index IPC error too long".into());
                }
                self.terminal = true;
                IndexResponse::Failed {
                    request_id: id,
                    error,
                }
            }
            Event::Truncated { limit } => {
                if self.source.is_none()
                    || limit == 0
                    || sink
                        .mailbox
                        .snapshot()
                        .is_some_and(|s| s.reusable_walker_follow_links.is_some())
                {
                    return Err("invalid index IPC truncation".into());
                }
                self.truncated = true;
                IndexResponse::Truncated {
                    request_id: id,
                    limit,
                }
            }
        };
        if self.terminal {
            self.pending_terminal = Some(response);
            Ok(())
        } else {
            sink.publish(response, false)
                .map_err(|()| "superseded".to_string())?;
            sink.mailbox.record_worker_activity();
            Ok(())
        }
    }
    pub(super) fn terminal(&self) -> bool {
        self.terminal
    }
    pub(super) fn publish_terminal(
        &mut self,
        sink: &MailboxResponseSink,
    ) -> Result<ProcessOutcome, String> {
        let terminal = self
            .pending_terminal
            .take()
            .ok_or("index process missing terminal response")?;
        let outcome = match &terminal {
            IndexResponse::Finished { .. } => ProcessOutcome::Completed,
            _ => ProcessOutcome::Failed,
        };
        sink.publish(terminal, false)
            .map_err(|()| "superseded".to_string())?;
        Ok(outcome)
    }
}

#[test]
fn tc_235_cached_short_frames_budget_uneven_path_lengths_in_bytes() {
    let path = |n: usize| EntryPath::Utf8("x".repeat(n));
    for kind in [0, 6] {
        let mut rows: Vec<_> = (0..MAX_ENTRIES)
            .map(|_| Entry {
                path: EntryPath::Utf8("文".repeat(48)),
                kind,
                kind_known: false,
            })
            .collect();
        rows[0].path = path(256);
        rows[MAX_ENTRIES - 1].path = path(32);
        assert!(Entry::short_cache_frame(&rows, &[]));
        rows[MAX_ENTRIES - 1].path = path(33);
        assert!(!Entry::short_cache_frame(&rows, &[]));
        rows[MAX_ENTRIES - 1].path = path(31);
        rows[0].path = path(257);
        assert!(!Entry::short_cache_frame(&rows, &[]));
        rows[0].path = path(240);
        rows[1].kind = 6 - kind;
        assert!(!Entry::short_cache_frame(&rows, &[]));
        rows[1].kind = kind;
        rows[1].kind_known = true;
        assert!(!Entry::short_cache_frame(&rows, &[]));
        rows[1].kind_known = false;
        rows.reverse();
        assert!(Entry::short_cache_frame(&rows, &[]));
    }
}

#[test]
fn tc_235_cached_short_frames_bound_path_and_reserved_row_storage() {
    let stride = size_of::<IndexEntry>();
    assert!(3 * SHORT_PATH_MEAN_LIMIT + 4 * stride <= 2 * (COMPACT_PATH_LIMIT + stride));
    let short = |path: EntryPath| path.decoded_byte_bound() <= SHORT_PATH_MEAN_LIMIT;
    let name = "文".repeat(SHORT_PATH_MEAN_LIMIT / 3);
    assert!(short(EntryPath::Utf8(name.clone())));
    assert!(!short(EntryPath::Utf8(name + "x")));
    let n = SHORT_PATH_MEAN_LIMIT / if cfg!(windows) { 3 } else { 1 };
    assert!(short(EntryPath::Native(NativePath(vec![65; n]))));
    assert!(!short(EntryPath::Native(NativePath(vec![65; n + 1]))));
}

#[test]
fn tc_237_filelist_hints_round_trip_without_live_authority() {
    use crate::entry::EntryKind;
    for (code, dir) in [
        (1, Some(false)),
        (2, Some(true)),
        (3, None),
        (4, Some(false)),
        (5, Some(true)),
    ] {
        let hint = EntryKind::filelist_hint(code).unwrap();
        let wire = Entry::encode(IndexEntry {
            path: "hint".into(),
            kind: hint,
            kind_known: false,
        })
        .unwrap();
        let decoded = wire.decode().unwrap();
        assert!(!decoded.kind_known);
        assert_eq!(decoded.kind, hint);
        assert!(decoded.kind.needs_resolution());
        let entry = crate::entry::Entry::from(decoded);
        assert!(entry.matches_filelist_filter(true, true));
        assert_eq!(
            entry.matches_filelist_filter(true, false),
            dir == Some(false)
        );
        assert_eq!(
            entry.matches_filelist_filter(false, true),
            dir == Some(true)
        );
    }
}

#[test]
fn root_ignore_v2_directory_probe_does_not_classify_unknown_rows() {
    use crate::entry::EntryKind;
    for (kind, expected) in [
        (EntryKind::dir(), None),
        (EntryKind::link(true), Some(EntryKind::link_unknown())),
    ] {
        let wire = Entry::encode(IndexEntry {
            path: ".git".into(),
            kind,
            kind_known: false,
        })
        .unwrap();
        let decoded = wire.decode().unwrap();
        let mut rules = crate::ignore_list::IgnoreRules::default();
        let probes = Arc::default();
        rules.probed_dirs = Arc::downgrade(&probes);
        decoded.record_ignore_directory(&rules);
        let row = crate::entry::Entry::from(decoded);
        assert_eq!(row.kind, expected);
        assert!(rules.is_directory(&row));
        assert!(!rules.for_new_index().is_directory(&row));
        assert!(!row.matches_filelist_filter(false, true));
    }
}

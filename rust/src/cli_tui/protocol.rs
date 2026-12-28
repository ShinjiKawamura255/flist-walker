use super::CliTuiOptions;
use crate::actions::{
    execute_or_open, AuthorizedActionBackend, AuthorizedActionGuard, AuthorizedActionMode,
    AuthorizedActionReport, AuthorizedActionRequest,
};
use crate::entry::Entry;
use crate::indexer::FileListWriteReport;
use crate::indexer::MaxDepth;
use crate::persistence::AsyncHistoryPersistence;
use crate::search::SearchSortMode;
use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

pub(super) const EVENT_POLL: Duration = Duration::from_millis(50);
pub(super) const WORKER_JOIN_TIMEOUT: Duration = Duration::from_millis(250);

// A single pending request plus a coalesced wake-up. The worker never holds
// the slot lock while processing a request, nor does the UI wait for capacity.
pub(super) struct LatestSender<T> {
    slot: Arc<Mutex<Option<T>>>,
    wake: mpsc::SyncSender<()>,
}

pub(super) struct LatestReceiver<T> {
    slot: Arc<Mutex<Option<T>>>,
    wake: mpsc::Receiver<()>,
}

pub(super) fn latest_request<T>() -> (LatestSender<T>, LatestReceiver<T>) {
    let slot = Arc::new(Mutex::new(None));
    let (tx, rx) = mpsc::sync_channel(1);
    (
        LatestSender {
            slot: Arc::clone(&slot),
            wake: tx,
        },
        LatestReceiver { slot, wake: rx },
    )
}

impl<T> LatestSender<T> {
    pub(super) fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        let mut slot = self.slot.lock().expect("request slot");
        match self.wake.try_send(()) {
            Ok(()) | Err(mpsc::TrySendError::Full(())) => {
                let superseded = slot.replace(value);
                drop(slot);
                drop(superseded);
                Ok(())
            }
            Err(mpsc::TrySendError::Disconnected(())) => Err(mpsc::SendError(value)),
        }
    }
}

impl<T> LatestReceiver<T> {
    fn take(&self) -> T {
        let mut slot = self.slot.lock().expect("request slot");
        // A producer may have replaced the value after we consumed the wake.
        // Drain its redundant signal while further sends are excluded.
        let _ = self.wake.try_recv();
        slot.take().expect("wake has an associated request")
    }

    pub(super) fn recv_timeout(&self, timeout: Duration) -> Result<T, mpsc::RecvTimeoutError> {
        self.wake.recv_timeout(timeout)?;
        Ok(self.take())
    }

    #[cfg(test)]
    pub(super) fn try_recv(&self) -> Result<T, mpsc::TryRecvError> {
        self.wake.try_recv()?;
        Ok(self.take())
    }
}

pub(super) enum WorkerResponse {
    IgnoreLoaded {
        request_id: u64,
        root: PathBuf,
        rules: anyhow::Result<Arc<crate::ignore_list::IgnoreRules>>,
    },
    IndexedSharedBatch {
        request_id: u64,
        root: PathBuf,
        batch: CandidateBatch,
    },
    IndexedBatch {
        request_id: u64,
        root: PathBuf,
        entries: Vec<Entry>,
    },
    IndexedFinished {
        request_id: u64,
        root: PathBuf,
        root_filelist: Option<RootFileList>,
    },
    IndexTruncated {
        request_id: u64,
        root: PathBuf,
        limit: usize,
    },
    IndexFailed {
        request_id: u64,
        root: PathBuf,
        root_filelist: Option<RootFileList>,
        error: String,
    },
    Searched {
        request_id: u64,
        root: PathBuf,
        query: String,
        options: SearchOptions,
        results: Arc<SearchRows>,
        error: Option<String>,
    },
    Previewed {
        request_id: u64,
        root: PathBuf,
        path: PathBuf,
        preview: String,
    },
    Actioned {
        request_id: u64,
        root: PathBuf,
        selected_path: PathBuf,
        report: AuthorizedActionReport,
    },
}

pub(super) enum FileListWorkerResult {
    DiscoveryFinished {
        request_id: u64,
        root: PathBuf,
        discovered: Option<PathBuf>,
        canceled: bool,
    },
    Finished {
        request_id: u64,
        root: PathBuf,
        report: FileListWriteReport,
    },
    Failed {
        request_id: u64,
        root: PathBuf,
        error: String,
    },
}

pub(super) struct SearchRequest {
    pub(super) request_id: u64,
    pub(super) query: String,
    pub(super) entries: Arc<Vec<CandidateBatch>>,
    pub(super) root: PathBuf,
    pub(super) limit: usize,
    pub(super) options: SearchOptions,
    pub(super) ignore_terms: Arc<crate::ignore_list::IgnoreRules>,
    pub(super) cancel: Arc<AtomicBool>,
}

// Keep the lookup and rows under the same producer-owned retirement guard.
#[derive(Default)]
pub(super) struct SearchRows {
    pub(super) row_directories: Vec<Option<bool>>,
    rows: Vec<(PathBuf, f64)>,
    pub(super) total_match_count: usize,
    positions: std::collections::HashMap<PathBuf, usize>,
}

impl SearchRows {
    const LINEAR_LIMIT: usize = 256;

    pub(super) fn build(
        rows: Vec<(PathBuf, f64)>,
        row_directories: Vec<Option<bool>>,
        total_match_count: usize,
        canceled: impl Fn() -> bool,
    ) -> Option<Arc<Self>> {
        let mut positions = std::collections::HashMap::new();
        if rows.len() > Self::LINEAR_LIMIT {
            positions.reserve(rows.len());
            for (index, (path, _)) in rows.iter().enumerate() {
                if index.is_multiple_of(Self::LINEAR_LIMIT) && canceled() {
                    return None;
                }
                positions.entry(path.clone()).or_insert(index);
            }
        }
        Some(Arc::new(Self {
            row_directories,
            rows,
            total_match_count,
            positions,
        }))
    }

    pub(super) fn position(&self, selected: &Path) -> Option<usize> {
        if self.rows.len() <= Self::LINEAR_LIMIT {
            self.rows.iter().position(|(path, _)| path == selected)
        } else {
            self.positions.get(selected).copied()
        }
    }
}

impl std::ops::Deref for SearchRows {
    type Target = [(PathBuf, f64)];
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

pub(super) type IndexBatchOwner = Arc<Mutex<Vec<Arc<[Entry]>>>>;

// The owner field drops after entries. The recycler retains the owner while any
// response, UI snapshot or search request may still hold one of its batches.
#[derive(Clone, Debug)]
pub(super) struct CandidateBatch {
    pub(super) entries: Arc<[Entry]>,
    pub(super) _owner: Option<IndexBatchOwner>,
}
#[cfg(test)]
impl From<Vec<PathBuf>> for CandidateBatch {
    fn from(entries: Vec<PathBuf>) -> Self {
        Self {
            entries: entries.into_iter().map(Entry::from).collect(),
            _owner: None,
        }
    }
}
impl std::ops::Deref for CandidateBatch {
    type Target = [Entry];
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct CandidateBatches {
    pub(super) batches: Arc<Vec<CandidateBatch>>,
    pub(super) len: usize,
}

impl CandidateBatches {
    pub(super) fn push(&mut self, entries: Vec<Entry>) {
        if entries.is_empty() {
            return;
        }
        self.push_shared(CandidateBatch {
            entries: Arc::from(entries),
            _owner: None,
        });
    }

    pub(super) fn push_shared(&mut self, batch: CandidateBatch) {
        self.len = self.len.saturating_add(batch.len());
        Arc::make_mut(&mut self.batches).push(batch);
    }

    pub(super) fn clear(&mut self) {
        self.batches = Arc::new(Vec::new());
        self.len = 0;
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn snapshot(&self) -> Arc<Vec<CandidateBatch>> {
        Arc::clone(&self.batches)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SearchOptions {
    pub(super) regex: bool,
    pub(super) ignore_case: bool,
    pub(super) ignore_enabled: bool,
    pub(super) sort_mode: SearchSortMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TuiSource {
    Auto,
    FileList,
    Walker,
}

impl TuiSource {
    const ALL: [Self; 3] = [Self::Auto, Self::FileList, Self::Walker];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::FileList => "FileList",
            Self::Walker => "Walker",
        }
    }

    pub(super) fn next(self) -> Self {
        let index = Self::ALL.iter().position(|item| *item == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TuiRuntimeOptions {
    pub(super) include_files: bool,
    pub(super) include_dirs: bool,
    pub(super) regex: bool,
    pub(super) ignore_case: bool,
    pub(super) ignore_enabled: bool,
    pub(super) source: TuiSource,
}

impl TuiRuntimeOptions {
    pub(super) fn from_startup(options: &CliTuiOptions) -> Self {
        let source = if options.require_filelist {
            TuiSource::FileList
        } else if options.use_filelist {
            TuiSource::Auto
        } else {
            TuiSource::Walker
        };
        Self {
            include_files: options.include_files,
            include_dirs: options.include_dirs,
            regex: options.regex,
            ignore_case: options.ignore_case,
            ignore_enabled: options.ignore_enabled,
            source,
        }
    }

    pub(super) fn search_options(self, sort_mode: SearchSortMode) -> SearchOptions {
        SearchOptions {
            regex: self.regex,
            ignore_case: self.ignore_case,
            ignore_enabled: self.ignore_enabled,
            sort_mode,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RootFileList {
    Text(std::ffi::OsString),
    Cache,
}

impl RootFileList {
    pub(super) fn from_path(path: &Path) -> Self {
        if crate::indexer::is_cache_list(path) {
            Self::Cache
        } else {
            Self::Text(path.file_name().unwrap_or_default().to_owned())
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum FileListDiscoveryOwnership {
    WorkerOwned,
    Completed(Option<PathBuf>),
}

// A new cell per index generation. Only workers (or pre-terminal
// discovery) populate it. Never wait for filesystem work on the input thread.
#[derive(Debug, Default)]
pub(super) struct FileListRoot {
    first: std::sync::OnceLock<crate::indexer::WalkedRoot>,
    invalid: AtomicBool,
}

impl FileListRoot {
    // Observe every discovery, even if indexing already captured a directory.
    // A failed observation disables writes for this generation, never reads.
    pub(super) fn observe(&self, root: &Path) -> bool {
        let consistent = crate::indexer::WalkedRoot::standalone(root)
            .is_ok_and(|current| self.first.get_or_init(|| current.clone()) == &current);
        if !consistent {
            self.invalid.store(true, Ordering::Release);
        }
        !self.invalid.load(Ordering::Acquire)
    }

    pub(super) fn confirmed(&self) -> Option<crate::indexer::WalkedRoot> {
        let first = self.first.get()?;
        (!self.invalid.load(Ordering::Acquire)).then(|| first.clone())
    }
}

#[derive(Clone, Debug)]
pub(super) struct IndexRequest {
    pub(super) reload_ignore: Option<(
        crate::ignore_list::IgnoreSource,
        Arc<crate::ignore_list::IgnoreRules>,
    )>,
    pub(super) filelist_root: Arc<FileListRoot>,
    pub(super) request_id: u64,
    pub(super) root: PathBuf,
    pub(super) include_files: bool,
    pub(super) include_dirs: bool,
    pub(super) source: TuiSource,
    pub(super) filelist_discovery: FileListDiscoveryOwnership,
    pub(super) max_depth: MaxDepth,
    pub(super) follow_links: bool,
}

pub(super) struct TuiIndexFreshness {
    pub(super) current_request_id: AtomicU64,
}

impl TuiIndexFreshness {
    pub(super) fn new() -> Self {
        Self {
            current_request_id: AtomicU64::new(0),
        }
    }

    pub(super) fn activate(&self, request_id: u64) {
        self.current_request_id.store(request_id, Ordering::Release);
    }

    pub(super) fn is_current(&self, request_id: u64) -> bool {
        self.current_request_id.load(Ordering::Acquire) == request_id
    }
}

pub(super) struct PreviewRequest {
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) request_id: u64,
    pub(super) root: PathBuf,
    pub(super) path: PathBuf,
}

pub(super) struct TuiActionRequest {
    pub(super) request: AuthorizedActionRequest,
    pub(super) selected_path: PathBuf,
}

pub(super) struct TuiFileListRequest {
    pub(super) confirmed_root: Option<crate::indexer::WalkedRoot>,
    pub(super) request_id: u64,
    pub(super) follow_links: bool,
    pub(super) root: PathBuf,
    pub(super) propagate_to_ancestors: bool,
    pub(super) confirmed_output: Option<RootFileList>,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct TuiFileListDiscoveryRequest {
    pub(super) filelist_root: Arc<FileListRoot>,
    pub(super) request_id: u64,
    pub(super) root: PathBuf,
    pub(super) cancel: Arc<AtomicBool>,
}

pub(super) struct TuiActionFreshness {
    pub(super) current_request_id: AtomicU64,
    pub(super) trusted_root: Mutex<PathBuf>,
}

impl TuiActionFreshness {
    pub(super) fn new() -> Self {
        Self {
            current_request_id: AtomicU64::new(0),
            trusted_root: Mutex::new(PathBuf::new()),
        }
    }

    pub(super) fn activate(&self, request_id: u64, root: &Path) {
        if let Ok(mut trusted_root) = self.trusted_root.lock() {
            *trusted_root = root.to_path_buf();
        }
        self.current_request_id.store(request_id, Ordering::Release);
    }
}

impl AuthorizedActionGuard for TuiActionFreshness {
    fn is_current(&self, request_id: u64, trusted_root: &Path) -> bool {
        self.current_request_id.load(Ordering::Acquire) == request_id
            && self
                .trusted_root
                .lock()
                .is_ok_and(|current_root| current_root.as_path() == trusted_root)
    }
}

pub(super) struct TuiActionBackend;

impl AuthorizedActionBackend for TuiActionBackend {
    fn execute_or_open(&self, path: &Path) -> Result<()> {
        execute_or_open(path)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        execute_or_open(path)
    }
    fn reveal_items(&self, parent: &Path, items: &[PathBuf]) -> Result<()> {
        crate::actions::reveal_items(parent, items)
    }
}

pub(super) struct EventLoopContext<'a> {
    pub(super) preset_worker: &'a super::presets::PresetWorker,
    pub(super) index_tx: &'a LatestSender<IndexRequest>,
    pub(super) index_freshness: Arc<TuiIndexFreshness>,
    pub(super) search_tx: &'a LatestSender<SearchRequest>,
    pub(super) preview_tx: &'a LatestSender<PreviewRequest>,
    pub(super) action_tx: &'a LatestSender<TuiActionRequest>,
    pub(super) rx: &'a mpsc::Receiver<WorkerResponse>,
    pub(super) root: PathBuf,
    pub(super) initial_filelist_root: Arc<FileListRoot>,
    pub(super) initial_filelist_discovery: FileListDiscoveryOwnership,
    pub(super) saved_roots_error: Option<String>,
    pub(super) saved_roots: Vec<PathBuf>,
    pub(super) options: &'a CliTuiOptions,
    pub(super) history_enabled: bool,
    pub(super) history_entries: Vec<String>,
    pub(super) history_persistence: Option<&'a AsyncHistoryPersistence>,
    pub(super) action_freshness: Arc<TuiActionFreshness>,
    pub(super) cancellation: Arc<AtomicBool>,
}

pub(super) enum TuiExit {
    Cancelled,
    Failed(String),
    Selected {
        paths: Vec<PathBuf>,
        query: String,
        root: PathBuf,
    },
}

// Capture the entire output at confirmation, before another input or
// worker result can change the row, PINs or the query recorded in history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OutputSelection {
    pub(super) paths: Vec<PathBuf>,
    pub(super) query: String,
    pub(super) root: PathBuf,
    pub(super) pinned: bool,
}

impl OutputSelection {
    pub(super) fn into_exit(self) -> TuiExit {
        TuiExit::Selected {
            paths: self.paths,
            query: self.query,
            root: self.root,
        }
    }
}

pub(super) enum KeyAction {
    OpenPresets,
    PresetOperation(super::presets::PresetOperation),
    Continue,
    Cancel,
    Select(OutputSelection),
    HistoryApplied,
    HistoryOpened(Option<String>),
    DispatchAction(AuthorizedActionMode),
    Reindex,
    Refresh,
    SwitchRoot(PathBuf),
    OpenFileList,
    StartFileList {
        propagate_to_ancestors: bool,
        confirmed_output: Option<RootFileList>,
    },
}

use super::protocol::LatestSender;
use super::protocol::{
    CandidateBatches, FileListDiscoveryOwnership, FileListWorkerResult, IndexRequest,
    PreviewRequest, RootFileList, SearchRequest, TuiActionFreshness, TuiActionRequest,
    TuiFileListDiscoveryRequest, TuiFileListRequest, TuiIndexFreshness, TuiRuntimeOptions,
    TuiSource,
};
use super::tui_path_label;
use crate::actions::{AuthorizedActionMode, AuthorizedActionRequest};
use crate::indexer::MaxDepth;
use crate::query_history::{history_matches, history_with_query};
use crate::search::SearchSortMode;
use crate::walker_runtime::walker_truncated_notice;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Instant;

pub(super) struct TuiState {
    pub(super) preset_modal: Option<super::presets::PresetModal>,
    pub(super) pending_preset: Option<super::presets::PresetPending>,
    pub(super) next_preset_request_id: u64,
    pub(super) preset_exit_pending: Option<super::protocol::TuiExit>,
    pub(super) query: String,
    pub(super) query_cursor: usize,
    pub(super) results: Arc<super::protocol::SearchRows>,
    pub(super) highlight: super::render::HighlightCache,
    pub(super) selected: usize,
    pub(super) offset: usize,
    pub(super) status: String,
    pub(super) update_notice: Option<String>,
    pub(super) dirty: bool,
    // Incremental batches for the same input do not invalidate a displayed row.
    pub(super) awaiting_input_results: bool,
    // A partial refresh may not contain the previous row yet.
    pub(super) refresh_target: Option<PathBuf>,
    pub(super) last_query_change: Option<Instant>,
    pub(super) indexed: bool,
    pub(super) root_filelist_known: bool,
    pub(super) filelist_root: Arc<super::protocol::FileListRoot>,
    pub(super) root_filelist: Option<RootFileList>,
    pub(super) index_discovery_invalidated: bool,
    pub(super) entries: CandidateBatches,
    pub(super) root: PathBuf,
    pub(super) saved_roots_error: Option<String>,
    pub(super) saved_roots: Vec<PathBuf>,
    pub(super) root_picker: Option<RootPicker>,
    pub(super) runtime_options: TuiRuntimeOptions,
    pub(super) max_depth: MaxDepth,
    pub(super) follow_links: bool,
    pub(super) ignore_terms: Arc<crate::ignore_list::IgnoreRules>,
    pub(super) ignore_source: Option<crate::ignore_list::IgnoreSource>,
    pub(super) refresh_rules: bool,
    pub(super) custom_ignore_file: bool,
    pub(super) sort_mode: SearchSortMode,
    pub(super) source_changed_on_apply: bool,
    pub(super) next_index_request_id: u64,
    pub(super) active_index_request: Option<(u64, PathBuf)>,
    pub(super) index_truncated_limit: Option<usize>,
    pub(super) pinned: Vec<PathBuf>,
    pub(super) hidden_pins: usize,
    pub(super) emacs_keybindings_enabled: bool,
    pub(super) tab_pin_moves_to_next_row: bool,
    pub(super) kill_buffer: String,
    pub(super) viewport_rows: usize,
    pub(super) next_search_request_id: u64,
    pub(super) active_search_request_id: Option<u64>,
    pub(super) active_search_cancel: Option<Arc<AtomicBool>>,
    pub(super) last_incremental_search: Option<Instant>,
    pub(super) preview_preferred: bool,
    pub(super) preview_visible: bool,
    pub(super) preview: String,
    pub(super) next_preview_request_id: u64,
    pub(super) active_preview_request: Option<PreviewRequestIdentity>,
    pub(super) active_preview_cancel: Option<Arc<AtomicBool>>,
    pub(super) history_enabled: bool,
    pub(super) history_entries: Vec<String>,
    pub(super) history: Option<HistoryOverlay>,
    pub(super) help: Option<HelpContext>,
    pub(super) help_scroll: usize,
    pub(super) options_overlay: Option<OptionsOverlay>,
    pub(super) sort_picker: Option<SortPicker>,
    pub(super) filelist_confirmation: Option<FileListConfirmation>,
    pub(super) next_filelist_request_id: u64,
    pub(super) active_filelist: Option<ActiveFileList>,
    pub(super) pending_filelist_intent: Option<PendingFileListIntent>,
    pub(super) filelist_failure: Option<String>,
    pub(super) filelist_failure_scroll: usize,
    pub(super) next_action_request_id: u64,
    pub(super) active_action_request: Option<(u64, PathBuf)>,
}

pub(super) fn refresh_history_results(history: &mut HistoryOverlay, entries: &[String]) {
    history.results = history_matches(&history.filter, entries.iter());
    history.selected = 0;
    history.offset = 0;
}

#[derive(Clone, Debug)]
pub(super) struct HistoryOverlay {
    pub(super) draft_query: String,
    pub(super) filter: String,
    pub(super) filter_cursor: usize,
    pub(super) results: Vec<String>,
    pub(super) selected: usize,
    pub(super) offset: usize,
}

#[derive(Clone, Debug)]
pub(super) struct OptionsOverlay {
    pub(super) draft: TuiRuntimeOptions,
    pub(super) selected: usize,
}

#[derive(Clone, Debug)]
pub(super) struct SortPicker {
    pub(super) selected: usize,
}

#[derive(Clone, Debug)]
pub(super) struct RootPicker {
    pub(super) selected: usize,
}

#[derive(Clone, Debug)]
pub(super) enum FileListConfirmation {
    Mode {
        propagate_to_ancestors: bool,
    },
    Overwrite {
        propagate_to_ancestors: bool,
        target: RootFileList,
    },
}

#[derive(Clone, Debug)]
pub(super) struct ActiveFileList {
    pub(super) request_id: u64,
    pub(super) root: PathBuf,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) kind: ActiveFileListKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ActiveFileListKind {
    Discovery,
    Creation,
}

pub(super) struct ActiveFileListWorker {
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) result: mpsc::Receiver<FileListWorkerResult>,
    pub(super) done: mpsc::Receiver<()>,
    pub(super) handle: Option<thread::JoinHandle<()>>,
}

impl ActiveFileListWorker {
    pub(super) fn poll_result(&self) -> Option<Result<FileListWorkerResult, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(Ok(result)),
            // Empty is never terminal: a send can precede is_finished() by a
            // single instruction. Only Disconnected proves the queue is drained.
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) if self.is_finished() => {
                Some(Err("FileList worker disconnected without a result".into()))
            }
            Err(mpsc::TryRecvError::Disconnected) => None,
        }
    }

    pub(super) fn join(mut self) {
        let _ = self.done.recv();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub(super) fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(thread::JoinHandle::is_finished)
    }
}

impl Drop for ActiveFileListWorker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.done.recv();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PendingFileListIntent {
    SelectOutput(super::protocol::OutputSelection),
    SwitchRoot(PathBuf),
    CancelExit,
}

pub(super) const SORT_MODES: [SearchSortMode; 11] = [
    SearchSortMode::Score,
    SearchSortMode::NameAsc,
    SearchSortMode::NameDesc,
    SearchSortMode::PathAsc,
    SearchSortMode::PathDesc,
    SearchSortMode::ModifiedDesc,
    SearchSortMode::ModifiedAsc,
    SearchSortMode::CreatedDesc,
    SearchSortMode::CreatedAsc,
    SearchSortMode::SizeDesc,
    SearchSortMode::SizeAsc,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HelpContext {
    Normal,
    History,
    FileList,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PreviewRequestIdentity {
    pub(super) request_id: u64,
    pub(super) root: PathBuf,
    pub(super) path: PathBuf,
}

impl TuiState {
    pub(super) fn dispatch_current_index(
        &mut self,
        index_tx: &LatestSender<IndexRequest>,
        freshness: &TuiIndexFreshness,
    ) -> Result<(), mpsc::SendError<()>> {
        let request = self.next_index_request(self.root.clone());
        freshness.activate(request.request_id);
        // Callers only need to know the worker disconnected. Release the
        // unsent request and its rule snapshot here.
        index_tx.send(request).map_err(|_| mpsc::SendError(()))
    }

    pub(super) fn prepare_root_switch(
        &mut self,
        action_freshness: &TuiActionFreshness,
        root: PathBuf,
    ) {
        self.root = root.clone();
        self.refresh_target = None;
        self.clear_pins();
        self.clear_preview();
        self.cancel_active_search();
        self.sort_mode = SearchSortMode::Score;
        self.active_action_request = None;
        action_freshness.activate(0, &root);
        self.status = format!("Switching root to {}...", tui_path_label(&root));
        self.dirty = true;
    }

    pub(super) fn prepare_refresh(&mut self) {
        self.refresh_rules = true;
        if self.refresh_target.is_none() && !self.awaiting_input_results {
            self.refresh_target = self.current_path().cloned();
        }
        self.sort_mode = SearchSortMode::Score;
        self.cancel_active_search();
        self.status = format!("Refreshing {}...", tui_path_label(&self.root));
        self.dirty = true;
    }

    pub(super) fn new(query: &str) -> Self {
        Self {
            preset_modal: None,
            pending_preset: None,
            next_preset_request_id: 0,
            preset_exit_pending: None,
            query: query.to_string(),
            query_cursor: query.chars().count(),
            results: Arc::default(),
            highlight: Default::default(),
            selected: 0,
            offset: 0,
            status: "Indexing...".to_string(),
            update_notice: None,
            dirty: true,
            awaiting_input_results: false,
            refresh_target: None,
            last_query_change: Some(Instant::now()),
            indexed: false,
            root_filelist_known: false,
            filelist_root: Default::default(),
            root_filelist: None,
            index_discovery_invalidated: false,
            entries: CandidateBatches::default(),
            root: PathBuf::new(),
            saved_roots_error: None,
            saved_roots: Vec::new(),
            root_picker: None,
            runtime_options: TuiRuntimeOptions {
                include_files: true,
                include_dirs: true,
                regex: false,
                ignore_case: false,
                ignore_enabled: true,
                source: TuiSource::Auto,
            },
            max_depth: MaxDepth::unlimited(),
            follow_links: false,
            ignore_terms: Arc::default(),
            ignore_source: None,
            refresh_rules: false,
            custom_ignore_file: false,
            sort_mode: SearchSortMode::Score,
            source_changed_on_apply: false,
            next_index_request_id: 0,
            active_index_request: None,
            index_truncated_limit: None,
            pinned: Vec::new(),
            hidden_pins: 0,
            emacs_keybindings_enabled: true,
            tab_pin_moves_to_next_row: false,
            kill_buffer: String::new(),
            viewport_rows: 1,
            next_search_request_id: 0,
            active_search_request_id: None,
            active_search_cancel: None,
            last_incremental_search: None,
            preview_preferred: true,
            preview_visible: false,
            preview: String::new(),
            next_preview_request_id: 0,
            active_preview_request: None,
            active_preview_cancel: None,
            history_enabled: false,
            history_entries: Vec::new(),
            history: None,
            help: None,
            help_scroll: 0,
            options_overlay: None,
            sort_picker: None,
            filelist_confirmation: None,
            next_filelist_request_id: 0,
            active_filelist: None,
            pending_filelist_intent: None,
            filelist_failure: None,
            filelist_failure_scroll: 0,
            next_action_request_id: 0,
            active_action_request: None,
        }
    }

    #[cfg(test)]
    pub(super) fn status_line(&self) -> String {
        self.status_for_width(usize::MAX)
    }

    pub(super) fn status_for_width(&self, width: usize) -> String {
        use super::render::clip_to_width;
        let status = self.current_status();
        if self.runtime_options.ignore_enabled {
            if let Some(error) = &self.ignore_terms.error {
                // Show the line number ahead of the potentially long path.
                let detail = error
                    .rsplit_once(": line ")
                    .map(|(prefix, line)| format!("line {line} ({prefix})"))
                    .unwrap_or_else(|| error.clone());
                let warning = clip_to_width(
                    &format!("Ignore: {detail}"),
                    width.saturating_sub(3) / 3 * 2,
                );
                return clip_to_width(&format!("{warning} | {status}"), width);
            }
        }
        clip_to_width(&status, width)
    }

    fn current_status(&self) -> String {
        if self.refresh_target.is_some()
            && self.active_index_request.is_some()
            && !self.results.is_empty()
        {
            return "Restoring selection... Move to choose another row.".into();
        }
        match &self.update_notice {
            Some(notice) => format!("{notice} | {}", self.status),
            None => self.status.clone(),
        }
    }

    pub(super) fn clear_pins(&mut self) {
        self.pinned.clear();
        self.hidden_pins = 0;
    }

    pub(super) fn set_results(
        &mut self,
        results: Arc<super::protocol::SearchRows>,
        error: Option<String>,
    ) {
        let target = self.refresh_target.as_ref().or_else(|| self.current_path());
        let position = target.and_then(|path| results.position(path));
        self.selected = position.unwrap_or(0);
        // Index completion schedules one last search. A partial response can
        // still be in the same queue ahead of that search's dispatch.
        if position.is_some()
            || error.is_some()
            || (self.active_index_request.is_none() && self.last_query_change.is_none())
        {
            self.refresh_target = None;
        }
        self.awaiting_input_results = error.is_some();
        // Toggling a visible row cannot change the hidden count. Recount
        // only on result replacement, using the worker-built path index.
        self.hidden_pins = self
            .pinned
            .iter()
            .filter(|path| results.position(path).is_none())
            .count();
        self.results = results;
        self.ensure_selection_visible();
        self.status = error.unwrap_or_else(|| {
            let shown = self.results.len();
            let total = self.results.total_match_count;
            let count = if total > shown {
                format!("{shown} of {total}")
            } else {
                shown.to_string()
            };
            let warning = self
                .index_truncated_limit
                .map(|limit| format!("{} | ", walker_truncated_notice(limit)))
                .unwrap_or_default();
            format!(
                "{count} result(s) | {warning}{}",
                self.current_options_summary()
            )
        });
        self.dirty = true;
    }

    pub(super) fn next_search_request(&mut self, root: PathBuf, limit: usize) -> SearchRequest {
        if let Some(cancel) = self.active_search_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.next_search_request_id = self.next_search_request_id.wrapping_add(1);
        let request_id = self.next_search_request_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_search_request_id = Some(request_id);
        self.active_search_cancel = Some(Arc::clone(&cancel));
        SearchRequest {
            request_id,
            query: self.query.clone(),
            entries: self.entries.snapshot(),
            root,
            limit,
            options: self.runtime_options.search_options(self.sort_mode),
            ignore_terms: Arc::clone(&self.ignore_terms),
            cancel,
        }
    }

    pub(super) fn cancel_active_search(&mut self) {
        if let Some(cancel) = self.active_search_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.active_search_request_id = None;
    }

    pub(super) fn finish_search_request(&mut self, request_id: u64) {
        if self.active_search_request_id == Some(request_id) {
            self.active_search_request_id = None;
            self.active_search_cancel = None;
        }
    }

    pub(super) fn apply_index_discovery(&mut self, discovered: Option<RootFileList>) {
        // F6 may have replaced the file or rediscovered it since this index began.
        if !self.index_discovery_invalidated {
            self.root_filelist_known = self.runtime_options.source != TuiSource::Walker;
            self.root_filelist = discovered.filter(|_| self.root_filelist_known);
        }
    }

    pub(super) fn next_index_request(&mut self, root: PathBuf) -> IndexRequest {
        self.next_index_request_id = self.next_index_request_id.wrapping_add(1);
        let request_id = self.next_index_request_id;
        self.active_index_request = Some((request_id, root.clone()));
        self.index_truncated_limit = None;
        self.indexed = false;
        self.root_filelist_known = false;
        self.root_filelist = None;
        self.index_discovery_invalidated = false;
        self.entries.clear();
        self.results = Arc::default();
        self.hidden_pins = self.pinned.len();
        self.selected = 0;
        self.offset = 0;
        self.clear_preview();
        self.cancel_active_search();
        self.status = "Indexing...".to_string();
        self.dirty = true;
        self.filelist_root = Default::default();
        IndexRequest {
            reload_ignore: self
                .ignore_source
                .as_ref()
                .filter(|_| self.refresh_rules || self.ignore_terms.root.as_ref() != Some(&root))
                .map(|source| (source.clone(), self.ignore_terms.clone())),
            filelist_root: Arc::clone(&self.filelist_root),
            request_id,
            root,
            include_files: self.runtime_options.include_files,
            include_dirs: self.runtime_options.include_dirs,
            source: self.runtime_options.source,
            filelist_discovery: FileListDiscoveryOwnership::WorkerOwned,
            max_depth: self.max_depth,
            follow_links: self.follow_links,
        }
    }

    pub(super) fn ensure_selection_visible(&mut self) {
        if self.results.is_empty() {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        self.selected = self.selected.min(self.results.len() - 1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + self.viewport_rows.max(1) {
            self.offset = self
                .selected
                .saturating_add(1)
                .saturating_sub(self.viewport_rows.max(1));
        }
        let max_offset = self.results.len().saturating_sub(self.viewport_rows.max(1));
        self.offset = self.offset.min(max_offset);
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        if self.results.is_empty() {
            return;
        }
        let next = if delta.is_negative() {
            self.selected.saturating_sub(delta.unsigned_abs())
        } else {
            self.selected
                .saturating_add(delta as usize)
                .min(self.results.len() - 1)
        };
        if next != self.selected {
            self.refresh_target = None;
            self.selected = next;
        }
        self.ensure_selection_visible();
    }

    pub(super) fn mark_query_changed(&mut self) {
        self.sort_mode = SearchSortMode::Score;
        self.invalidate_input_results();
    }

    pub(super) fn invalidate_input_results(&mut self) {
        self.refresh_target = None;
        self.cancel_active_search();
        self.awaiting_input_results = true;
        self.last_query_change = Some(Instant::now());
    }

    pub(super) fn current_options_summary(&self) -> String {
        format!(
            "Root: {} | Sort: {} | Source: {} | Files: {} | Folders: {} | Regex: {} | Ignore Case: {} | Ignore: {}",
            tui_path_label(&self.root),
            self.sort_mode.label(),
            self.runtime_options.source.label(),
            if self.runtime_options.include_files { "on" } else { "off" },
            if self.runtime_options.include_dirs { "on" } else { "off" },
            if self.runtime_options.regex { "on" } else { "off" },
            if self.runtime_options.ignore_case { "on" } else { "off" },
            if self.runtime_options.ignore_enabled { "on" } else { "off" },
        )
    }

    pub(super) fn open_options(&mut self) {
        self.options_overlay = Some(OptionsOverlay {
            draft: self.runtime_options,
            selected: 0,
        });
    }

    pub(super) fn open_sort_picker(&mut self) {
        self.sort_picker = Some(SortPicker {
            selected: SORT_MODES
                .iter()
                .position(|mode| *mode == self.sort_mode)
                .unwrap_or(0),
        });
    }

    pub(super) fn open_root_picker(&mut self) {
        if let Some(error) = &self.saved_roots_error {
            self.status = error.clone();
            self.dirty = true;
            return;
        }
        self.root_picker = Some(RootPicker { selected: 0 });
    }

    pub(super) fn open_filelist_confirmation(&mut self) {
        self.filelist_confirmation = Some(FileListConfirmation::Mode {
            propagate_to_ancestors: false,
        });
        self.dirty = true;
    }

    pub(super) fn open_filelist_if_ready(&mut self) -> Option<TuiFileListDiscoveryRequest> {
        if self.active_filelist.is_some() {
            return None;
        }
        if self.root_filelist_known {
            self.open_filelist_confirmation();
            None
        } else {
            self.next_filelist_request_id = self.next_filelist_request_id.wrapping_add(1);
            let request_id = self.next_filelist_request_id;
            let cancel = Arc::new(AtomicBool::new(false));
            self.active_filelist = Some(ActiveFileList {
                request_id,
                root: self.root.clone(),
                cancel: Arc::clone(&cancel),
                kind: ActiveFileListKind::Discovery,
            });
            self.status = "Checking FileList...".to_string();
            self.dirty = true;
            Some(TuiFileListDiscoveryRequest {
                filelist_root: Arc::clone(&self.filelist_root),
                request_id,
                root: self.root.clone(),
                cancel,
            })
        }
    }

    pub(super) fn next_filelist_request(
        &mut self,
        propagate_to_ancestors: bool,
        confirmed_output: Option<RootFileList>,
    ) -> TuiFileListRequest {
        self.next_filelist_request_id = self.next_filelist_request_id.wrapping_add(1);
        let request_id = self.next_filelist_request_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_filelist = Some(ActiveFileList {
            request_id,
            root: self.root.clone(),
            cancel: Arc::clone(&cancel),
            kind: ActiveFileListKind::Creation,
        });
        self.status = "Creating FileList...".to_string();
        self.dirty = true;
        TuiFileListRequest {
            confirmed_root: self.filelist_root.confirmed(),
            request_id,
            follow_links: self.follow_links,

            root: self.root.clone(),
            propagate_to_ancestors,
            confirmed_output,
            cancel,
        }
    }

    pub(super) fn active_filelist_is_discovery(&self) -> bool {
        self.active_filelist
            .as_ref()
            .is_some_and(|active| active.kind == ActiveFileListKind::Discovery)
    }

    pub(super) fn cancel_active_filelist(&mut self) {
        if let Some(active) = self.active_filelist.as_ref() {
            active.cancel.store(true, Ordering::Release);
            self.status = if active.kind == ActiveFileListKind::Discovery {
                "Canceling FileList check...".to_string()
            } else {
                "Canceling FileList creation...".to_string()
            };
            self.dirty = true;
        }
    }

    pub(super) fn record_filelist_intent(&mut self, intent: PendingFileListIntent) {
        let replace = match (&self.pending_filelist_intent, &intent) {
            (Some(PendingFileListIntent::CancelExit), _) => false,
            (_, PendingFileListIntent::CancelExit) => true,
            (_, PendingFileListIntent::SwitchRoot(_)) => true,
            (None, PendingFileListIntent::SelectOutput(_)) => true,
            _ => false,
        };
        if replace {
            self.pending_filelist_intent = Some(intent);
        }
        self.cancel_active_filelist();
    }

    pub(super) fn current_path(&self) -> Option<&PathBuf> {
        self.results.get(self.selected).map(|(path, _)| path)
    }

    pub(super) fn clear_preview(&mut self) {
        if let Some(cancel) = self.active_preview_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.preview.clear();
        self.active_preview_request = None;
    }

    pub(super) fn next_preview_request(&mut self) -> Option<PreviewRequest> {
        if !self.preview_visible {
            self.clear_preview();
            return None;
        }
        let Some(path) = self.current_path().cloned() else {
            self.clear_preview();
            return None;
        };
        self.next_preview_request_id = self.next_preview_request_id.wrapping_add(1);
        let identity = PreviewRequestIdentity {
            request_id: self.next_preview_request_id,
            root: self.root.clone(),
            path: path.clone(),
        };
        self.clear_preview();
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_preview_cancel = Some(Arc::clone(&cancel));
        self.active_preview_request = Some(identity.clone());
        self.preview = "Loading preview...".to_string();
        Some(PreviewRequest {
            request_id: identity.request_id,
            root: identity.root,
            path,
            cancel,
        })
    }

    pub(super) fn begin_history(&mut self) {
        if !self.history_enabled || self.history.is_some() {
            return;
        }
        let mut history = HistoryOverlay {
            draft_query: self.query.clone(),
            filter: String::new(),
            filter_cursor: 0,
            results: Vec::new(),
            selected: 0,
            offset: 0,
        };
        refresh_history_results(&mut history, &self.history_entries);
        self.history = Some(history);
    }

    pub(super) fn commit_query_to_history(&mut self) -> Option<String> {
        let query = self.query.trim().to_string();
        self.history_entries = history_with_query(self.history_entries.iter(), &query)?;
        Some(query)
    }

    pub(super) fn cancel_history(&mut self) {
        if let Some(history) = self.history.take() {
            self.query = history.draft_query;
            self.query_cursor = self.query.chars().count();
        }
    }

    pub(super) fn accept_history(&mut self) -> Option<String> {
        let history = self.history.take()?;
        let selected = history.results.get(history.selected)?.clone();
        self.query = selected.clone();
        self.query_cursor = self.query.chars().count();
        self.mark_query_changed();
        Some(selected)
    }

    pub(super) fn open_help(&mut self) {
        self.help_scroll = 0;
        self.help = Some(if self.active_filelist.is_some() {
            HelpContext::FileList
        } else if self.history.is_some() {
            HelpContext::History
        } else {
            HelpContext::Normal
        });
    }

    pub(super) fn close_help(&mut self) {
        self.help = None;
    }

    pub(super) fn next_action_request(
        &mut self,
        mode: AuthorizedActionMode,
        freshness: &TuiActionFreshness,
        cancellation: Arc<AtomicBool>,
    ) -> Option<TuiActionRequest> {
        let selected_path = self.current_path()?.clone();
        self.next_action_request_id = self.next_action_request_id.wrapping_add(1);
        let request_id = self.next_action_request_id;
        freshness.activate(request_id, &self.root);
        self.active_action_request = Some((request_id, selected_path.clone()));
        self.status = match mode {
            AuthorizedActionMode::ExecuteOrOpen => "Opening selected item...".to_string(),
            AuthorizedActionMode::Reveal => "Revealing selected item...".to_string(),
        };
        Some(TuiActionRequest {
            request: AuthorizedActionRequest::new_with_cancellation(
                request_id,
                self.root.clone(),
                vec![selected_path.clone()],
                mode,
                cancellation,
            ),
            selected_path,
        })
    }
}

use crate::actions::{AuthorizedActionOutcome, AuthorizedActionReport};
use crate::indexer::{find_filelist_in_first_level, MaxDepth};
#[cfg(test)]
use crate::path_utils::output_path_bytes;
use crate::persistence::{
    history_persistence_enabled, load_roots_with_status, AsyncHistoryPersistence,
};
use crate::runtime_config::current_runtime_config;
use crate::search::SearchSortMode;
use crate::walker_runtime::walker_truncated_notice;
use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::style::Colored;
use crossterm::terminal;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const INPUT_DEBOUNCE: Duration = Duration::from_millis(35);
const INDEX_REFRESH_THROTTLE: Duration = Duration::from_millis(100);
const MAX_WORKER_RESPONSES_PER_TICK: usize = 64;
const PREVIEW_MIN_WIDTH: u16 = 100;
const PREVIEW_MIN_HEIGHT: u16 = 8;

fn format_tui_update_notice(target_version: &str) -> String {
    format!(
        "Update available: v{target_version} — Run {} --update after exiting",
        crate::updater::running_binary_command_name()
    )
}

#[derive(Clone, Debug)]
pub struct CliTuiOptions {
    pub initial_query: String,
    pub limit: usize,
    pub max_depth: MaxDepth,
    pub follow_links: bool,
    pub absolute: bool,
    pub print0: bool,
    pub include_files: bool,
    pub include_dirs: bool,
    pub use_filelist: bool,
    pub require_filelist: bool,
    pub regex: bool,
    pub ignore_case: bool,
    pub ignore_enabled: bool,
    pub ignore_terms: Vec<String>,
    pub sort_mode: SearchSortMode,
    pub color_enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliTuiOutcome {
    Selected { paths: Vec<PathBuf>, root: PathBuf },
    Cancelled,
}

mod filelist;
mod input;
mod presets;
mod protocol;
mod render;
mod retirement;
mod state;
#[path = "cli_tui/terminal.rs"]
mod terminal_io;
mod workers;

use filelist::*;
use input::*;
use presets::*;
use protocol::*;
use render::*;
use state::*;
use terminal_io::*;
use workers::*;

// Regression guard: every TUI-owned user-facing path must cross this boundary so
// Windows extended prefixes never leak. Do not replace it with Path::display or
// to_string_lossy without updating the paired tc_177_regression_tui tests.
fn tui_path_label(path: &Path) -> String {
    crate::path_utils::normalize_path_for_display(path)
}

fn missing_required_filelist_message(root: &Path) -> String {
    format!(
        "FileList was required but none was found in {}",
        tui_path_label(root)
    )
}

// `--color always` must override NO_COLOR for the interactive renderer too.
// crossterm memoizes that environment setting separately from our CLI mode.
fn force_tui_color_output(color_enabled: bool) {
    if color_enabled {
        Colored::set_ansi_color_disabled(false);
    }
}

pub fn run_cli_tui(root: &Path, options: &CliTuiOptions) -> Result<CliTuiOutcome> {
    run_cli_tui_with_ignore_source(root, options, None)
}

/// An explicit ignore file cannot be represented by the preset's on/off flag.
pub(crate) fn run_cli_tui_with_ignore_source(
    root: &Path,
    options: &CliTuiOptions,
    ignore_source: Option<crate::ignore_list::IgnoreSource>,
) -> Result<CliTuiOutcome> {
    let initial_source = TuiRuntimeOptions::from_startup(options).source;
    let initial_filelist_root = Arc::new(protocol::FileListRoot::default());
    if initial_source == TuiSource::FileList {
        initial_filelist_root.observe(root);
    }
    let initial_filelist_discovery =
        initial_filelist_discovery_with(root, initial_source, find_filelist_in_first_level)?;
    if initial_source == TuiSource::FileList {
        initial_filelist_root.observe(root);
    }
    if !interactive_terminal_supported(io::stdin().is_terminal(), io::stderr().is_terminal()) {
        anyhow::bail!("--interactive requires terminal stdin and stderr");
    }
    force_tui_color_output(options.color_enabled);

    let (persisted_roots_and_history, saved_roots_error) = load_roots_with_status();
    let history_enabled = history_persistence_enabled();
    let history_entries = if history_enabled {
        persisted_roots_and_history.query_history
    } else {
        Vec::new()
    };
    let saved_roots = persisted_roots_and_history.saved_roots;
    let history_persistence = history_enabled
        .then(AsyncHistoryPersistence::new_default)
        .flatten();

    let guard = TerminalGuard::start(CrosstermOps, io::stderr())?;
    let root = root.to_path_buf();
    let workers = TuiWorkerSet::start(options.color_enabled)?;
    let result = run_terminal_operation(guard, |terminal_output| {
        run_event_loop(
            terminal_output,
            EventLoopContext {
                preset_worker: workers.preset_worker(),
                index_tx: workers.index_tx(),
                index_freshness: workers.index_freshness(),
                search_tx: workers.search_tx(),
                preview_tx: workers.preview_tx(),
                action_tx: workers.action_tx(),
                rx: workers.response_rx(),
                root: root.clone(),
                initial_filelist_root,
                initial_filelist_discovery,
                saved_roots,
                saved_roots_error,
                options,
                history_enabled,
                history_entries,
                history_persistence: history_persistence.as_ref(),
                action_freshness: workers.action_freshness(),
                cancellation: workers.cancellation(),
            },
            ignore_source,
        )
    });
    workers.shutdown();

    if let Ok(TuiExit::Selected { query, .. }) = &result {
        if let Err(error) = enqueue_history_delta(history_persistence.as_ref(), query) {
            eprintln!("warning: failed to enqueue query history: {error}");
        }
    }
    if let Some(persistence) = history_persistence {
        if let Err(error) = persistence.shutdown(WORKER_JOIN_TIMEOUT) {
            eprintln!("warning: failed to persist query history: {error}");
        }
    }

    match result? {
        TuiExit::Cancelled => Ok(CliTuiOutcome::Cancelled),
        TuiExit::Failed(error) => anyhow::bail!(error),
        TuiExit::Selected { paths, root, .. } => Ok(CliTuiOutcome::Selected { paths, root }),
    }
}

fn initial_filelist_discovery_with<F>(
    root: &Path,
    source: TuiSource,
    discover: F,
) -> Result<FileListDiscoveryOwnership>
where
    F: FnOnce(&Path) -> Option<PathBuf>,
{
    // Regression guard: Auto discovery belongs to the cancellable index worker.
    // Only required FileList may perform this bounded first-level fail-fast check
    // before terminal ownership; it cannot receive terminal cancellation yet.
    if source != TuiSource::FileList {
        return Ok(FileListDiscoveryOwnership::WorkerOwned);
    }
    let discovered = discover(root);
    if discovered.is_none() {
        anyhow::bail!(missing_required_filelist_message(root));
    }
    Ok(FileListDiscoveryOwnership::Completed(discovered))
}

fn run_event_loop<W: Write>(
    terminal_output: &mut W,
    context: EventLoopContext<'_>,
    ignore_source: Option<crate::ignore_list::IgnoreSource>,
) -> Result<TuiExit> {
    let EventLoopContext {
        preset_worker,
        index_tx,
        index_freshness,
        search_tx,
        preview_tx,
        action_tx,
        rx,
        root,
        initial_filelist_root,
        initial_filelist_discovery,
        saved_roots,
        saved_roots_error,
        options,
        history_enabled,
        history_entries,
        history_persistence,
        action_freshness,
        cancellation,
    } = context;
    let mut state = TuiState::new(&options.initial_query);
    let runtime_config = current_runtime_config();
    state.emacs_keybindings_enabled = runtime_config.emacs_keybindings_enabled;
    state.tab_pin_moves_to_next_row = runtime_config.tab_pin_moves_to_next_row;
    state.root = root.clone();
    state.saved_roots = saved_roots;
    state.saved_roots_error = saved_roots_error;
    state.runtime_options = TuiRuntimeOptions::from_startup(options);
    state.max_depth = options.max_depth;
    state.follow_links = options.follow_links;
    state.sort_mode = options.sort_mode;
    state.ignore_terms = Arc::new(options.ignore_terms.clone().into());
    state.custom_ignore_file = matches!(
        ignore_source,
        Some(crate::ignore_list::IgnoreSource::Explicit { .. })
    );
    state.ignore_source = ignore_source;
    state.history_enabled = history_enabled;
    state.history_entries = history_entries;
    let update_rx = spawn_tui_update_check();
    let mut initial_request = state.next_index_request(state.root.clone());
    state.filelist_root = Arc::clone(&initial_filelist_root);
    initial_request.filelist_root = initial_filelist_root;
    initial_request.filelist_discovery = initial_filelist_discovery;
    index_freshness.activate(initial_request.request_id);
    if index_tx.send(initial_request).is_err() {
        anyhow::bail!("index worker unavailable");
    }
    let mut filelist_worker: Option<ActiveFileListWorker> = None;
    let mut display = DisplayCache::default();
    loop {
        match preset_worker.poll() {
            Ok(response) => apply_preset_response(&mut state, response),
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(pending) = &state.pending_preset {
                    let request_id = pending.request_id;
                    apply_preset_response(
                        &mut state,
                        PresetResponse {
                            request_id,
                            result: Err("Preset worker unavailable".into()),
                        },
                    );
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if state.pending_preset.is_none() {
            if let Some(exit) = state.preset_exit_pending.take() {
                cancellation.store(true, Ordering::Release);
                return Ok(exit);
            }
        }

        if let Ok(Some(candidate)) = update_rx.try_recv() {
            state.update_notice = Some(format_tui_update_notice(&candidate.target_version));
            state.dirty = true;
        }
        let filelist_result = filelist_worker
            .as_ref()
            .and_then(ActiveFileListWorker::poll_result);
        if let Some(filelist_result) = filelist_result {
            if let Some(worker) = filelist_worker.take() {
                worker.join();
            }
            let settlement = match filelist_result {
                Ok(FileListWorkerResult::Finished {
                    request_id,
                    root,
                    report,
                }) => filelist_settlement_from_report(&mut state, request_id, &root, report),
                Ok(FileListWorkerResult::Failed {
                    request_id,
                    root,
                    error,
                }) => {
                    if state.active_filelist_is_discovery() {
                        if let Some(exit) = settle_filelist_discovery(
                            &mut state,
                            request_id,
                            &root,
                            FileListDiscoverySettlement::Failed(error),
                            index_tx,
                            index_freshness.as_ref(),
                            action_freshness.as_ref(),
                        ) {
                            return Ok(exit);
                        }
                        None
                    } else {
                        filelist_worker_failure(&mut state, request_id, &root, error)
                    }
                }
                Ok(FileListWorkerResult::DiscoveryFinished {
                    request_id,
                    root,
                    discovered,
                    canceled,
                }) => {
                    let discovery_settlement = if canceled {
                        FileListDiscoverySettlement::Canceled
                    } else {
                        FileListDiscoverySettlement::Completed(discovered)
                    };
                    if let Some(exit) = settle_filelist_discovery(
                        &mut state,
                        request_id,
                        &root,
                        discovery_settlement,
                        index_tx,
                        index_freshness.as_ref(),
                        action_freshness.as_ref(),
                    ) {
                        return Ok(exit);
                    }
                    None
                }
                Err(error) if state.active_filelist_is_discovery() => {
                    if let Some((request_id, root)) = state.active_filelist.as_ref().map(|active| {
                        debug_assert_eq!(active.kind, ActiveFileListKind::Discovery);
                        (active.request_id, active.root.clone())
                    }) {
                        if let Some(exit) = settle_filelist_discovery(
                            &mut state,
                            request_id,
                            &root,
                            FileListDiscoverySettlement::Failed(error),
                            index_tx,
                            index_freshness.as_ref(),
                            action_freshness.as_ref(),
                        ) {
                            return Ok(exit);
                        }
                    }
                    None
                }
                Err(error) => state
                    .active_filelist
                    .take()
                    .map(|_| FileListSettlement::Failed(error)),
            };
            if let Some(settlement) = settlement {
                if let Some(exit) = settle_filelist(
                    &mut state,
                    settlement,
                    index_tx,
                    index_freshness.as_ref(),
                    action_freshness.as_ref(),
                ) {
                    return Ok(exit);
                }
            }
        }
        let ready_responses = take_ready_responses(rx, MAX_WORKER_RESPONSES_PER_TICK);
        let worker_backlog = ready_responses.len() == MAX_WORKER_RESPONSES_PER_TICK;
        for response in ready_responses {
            let preview_path_before = state.current_path().cloned();
            apply_worker_response(&mut state, response)?;
            if preview_path_before != state.current_path().cloned() {
                request_preview_for_current(&mut state, preview_tx);
            }
        }

        let (width, height) = terminal::size()?;
        if update_preview_visibility(&mut state, width, height) {
            request_preview_for_current(&mut state, preview_tx);
        }

        if state.indexed
            && state
                .last_query_change
                .is_some_and(|at| at.elapsed() >= INPUT_DEBOUNCE)
        {
            state.last_query_change = None;
            state.status = "Searching...".to_string();
            state.dirty = true;
            if search_tx
                .send(state.next_search_request(state.root.clone(), options.limit))
                .is_err()
            {
                state.cancel_active_search();
                state.status = "Search worker unavailable".into();
            }
        }

        if state.dirty {
            display.draw_at(
                terminal_output,
                &mut state,
                options.color_enabled,
                width,
                height,
            )?;
            state.dirty = false;
        }
        let poll_timeout = if worker_backlog {
            Duration::ZERO
        } else {
            EVENT_POLL
        };
        if event::poll(poll_timeout)? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    let preview_path_before = state.current_path().cloned();
                    let preview_preferred_before = state.preview_preferred;
                    match route_key(&mut state, key) {
                        KeyAction::OpenPresets => {
                            if state.pending_preset.is_none() {
                                state.open_presets();
                                dispatch_preset(&mut state, preset_worker, PresetOperation::Load);
                            }
                        }
                        KeyAction::PresetOperation(operation) => {
                            dispatch_preset(&mut state, preset_worker, operation)
                        }
                        KeyAction::Cancel => {
                            if let Some(error) = state.filelist_failure.take() {
                                cancellation.store(true, Ordering::Release);
                                return Ok(TuiExit::Failed(error));
                            }
                            if state.pending_preset.is_some() {
                                state.cancel_preset_request();
                                state.preset_exit_pending = Some(TuiExit::Cancelled);
                                state.status = "Waiting for preset operation to settle...".into();
                                state.dirty = true;
                                continue;
                            }
                            cancellation.store(true, Ordering::Release);
                            return Ok(TuiExit::Cancelled);
                        }
                        KeyAction::Select(output) => {
                            if state.pending_preset.is_some() {
                                state.preset_exit_pending = Some(output.into_exit());
                                state.status =
                                    "Waiting for preset operation before output...".into();
                                state.dirty = true;
                                continue;
                            }
                            if state.active_filelist.is_some() {
                                state.record_filelist_intent(PendingFileListIntent::SelectOutput(
                                    output,
                                ));
                                continue;
                            }
                            cancellation.store(true, Ordering::Release);
                            return Ok(output.into_exit());
                        }
                        KeyAction::HistoryApplied => {
                            if let Err(error) =
                                enqueue_history_delta(history_persistence, &state.query)
                            {
                                state.status = format!("History persistence unavailable: {error}");
                                state.dirty = true;
                            }
                        }
                        KeyAction::HistoryOpened(query) => {
                            if let Some(query) = query {
                                if let Err(error) =
                                    enqueue_history_delta(history_persistence, &query)
                                {
                                    state.status =
                                        format!("History persistence unavailable: {error}");
                                    state.dirty = true;
                                }
                            }
                        }
                        KeyAction::DispatchAction(mode) => {
                            if let Some(request) = state.next_action_request(
                                mode,
                                action_freshness.as_ref(),
                                Arc::clone(&cancellation),
                            ) {
                                if action_tx.send(request).is_err() {
                                    state.active_action_request = None;
                                    state.status = "Action worker unavailable".to_string();
                                }
                                state.dirty = true;
                            } else {
                                state.status = "No selection".to_string();
                                state.dirty = true;
                            }
                        }
                        KeyAction::Reindex => {
                            if state.source_changed_on_apply {
                                prepare_source_transition(
                                    &mut state,
                                    action_freshness.as_ref(),
                                    &root,
                                );
                            }
                            if state
                                .dispatch_current_index(index_tx, index_freshness.as_ref())
                                .is_err()
                            {
                                state.status = "Index worker unavailable".to_string();
                                state.dirty = true;
                            }
                        }
                        KeyAction::Refresh => {
                            if state.active_filelist.is_some() {
                                continue;
                            }
                            state.prepare_refresh();
                            if state
                                .dispatch_current_index(index_tx, index_freshness.as_ref())
                                .is_err()
                            {
                                state.status = "Index worker unavailable".to_string();
                                state.dirty = true;
                            }
                        }
                        KeyAction::SwitchRoot(new_root) => {
                            if state.active_filelist.is_some() {
                                state.record_filelist_intent(PendingFileListIntent::SwitchRoot(
                                    new_root,
                                ));
                                continue;
                            }
                            state.prepare_root_switch(action_freshness.as_ref(), new_root);
                            if state
                                .dispatch_current_index(index_tx, index_freshness.as_ref())
                                .is_err()
                            {
                                state.status = "Index worker unavailable".to_string();
                                state.dirty = true;
                            }
                        }
                        KeyAction::OpenFileList => {
                            if let Some(request) = state.open_filelist_if_ready() {
                                match spawn_filelist_discovery_worker(request) {
                                    Ok(worker) => filelist_worker = Some(worker),
                                    Err(error) => {
                                        state.active_filelist = None;
                                        state.status =
                                            format!("FileList discovery unavailable: {error}");
                                        state.dirty = true;
                                    }
                                }
                            }
                        }
                        KeyAction::StartFileList {
                            propagate_to_ancestors,
                            allow_root_overwrite,
                        } => {
                            let request = state.next_filelist_request(
                                propagate_to_ancestors,
                                allow_root_overwrite,
                            );
                            match spawn_filelist_worker(request) {
                                Ok(worker) => filelist_worker = Some(worker),
                                Err(error) => {
                                    state.active_filelist = None;
                                    state.status = format!("FileList worker unavailable: {error}");
                                    state.dirty = true;
                                }
                            }
                        }
                        KeyAction::Continue => {
                            if preview_path_before != state.current_path().cloned()
                                || preview_preferred_before != state.preview_preferred
                            {
                                request_preview_for_current(&mut state, preview_tx);
                            }
                        }
                    }
                }
                Event::Paste(text) => insert_paste(&mut state, &text),
                Event::Resize(_, _) => {
                    display.invalidate();
                    state.dirty = true;
                }
                _ => {}
            }
        }
    }
}

fn take_ready_responses<T>(rx: &mpsc::Receiver<T>, limit: usize) -> Vec<T> {
    rx.try_iter().take(limit).collect()
}

fn prepare_source_transition(
    state: &mut TuiState,
    action_freshness: &TuiActionFreshness,
    root: &Path,
) {
    state.clear_pins();
    state.clear_preview();
    state.active_action_request = None;
    action_freshness.activate(0, root);
    state.source_changed_on_apply = false;
}

fn mark_incremental_index_ready(state: &mut TuiState) {
    state.indexed = true;
    let now = Instant::now();
    if state
        .last_incremental_search
        .is_none_or(|last| now.duration_since(last) >= INDEX_REFRESH_THROTTLE)
    {
        state.last_query_change = Some(now.checked_sub(INPUT_DEBOUNCE).unwrap_or(now));
        state.last_incremental_search = Some(now);
    }
    state.status = format!("Indexing... {} candidates", state.entries.len());
    state.dirty = true;
}

fn apply_worker_response(state: &mut TuiState, response: WorkerResponse) -> Result<()> {
    match response {
        WorkerResponse::IgnoreLoaded {
            request_id,
            root,
            rules,
        } => {
            if state.active_index_request.as_ref() == Some(&(request_id, root)) {
                state.ignore_terms = rules?;
                state.refresh_rules = false;
                state.dirty = true;
            }
        }
        WorkerResponse::IndexedSharedBatch {
            request_id,
            root,
            batch,
        } => {
            if state.active_index_request.as_ref() != Some(&(request_id, root)) {
                return Ok(());
            }
            state.entries.push_shared(batch);
            mark_incremental_index_ready(state);
        }
        WorkerResponse::IndexedBatch {
            request_id,
            root,
            entries,
        } => {
            if state.active_index_request.as_ref() != Some(&(request_id, root)) {
                return Ok(());
            }
            state.entries.push(entries);
            mark_incremental_index_ready(state);
        }
        WorkerResponse::IndexedFinished {
            request_id,
            root,
            has_root_filelist,
        } => {
            if state.active_index_request.as_ref() != Some(&(request_id, root)) {
                return Ok(());
            }
            state.active_index_request = None;
            state.indexed = true;
            // Explicit Walker intentionally performs no discovery while indexing;
            // F6 owns the cancellable lazy existence check instead.
            state.apply_index_discovery(has_root_filelist);
            state.status = state
                .index_truncated_limit
                .map(walker_truncated_notice)
                .unwrap_or_else(|| format!("Ready | {}", state.current_options_summary()));
            state.last_query_change = Some(
                Instant::now()
                    .checked_sub(INPUT_DEBOUNCE)
                    .unwrap_or_else(Instant::now),
            );
            state.dirty = true;
        }
        WorkerResponse::IndexTruncated {
            request_id,
            root,
            limit,
        } => {
            if state.active_index_request.as_ref() != Some(&(request_id, root)) {
                return Ok(());
            }
            state.index_truncated_limit = Some(limit);
            state.status = walker_truncated_notice(limit);
            state.dirty = true;
        }
        WorkerResponse::IndexFailed {
            request_id,
            root,
            has_root_filelist,
            error,
        } => {
            if state.active_index_request.as_ref() == Some(&(request_id, root)) {
                state.active_index_request = None;
                state.cancel_active_search();
                state.last_query_change = None;
                state.indexed = false;
                state.apply_index_discovery(has_root_filelist);
                state.status = format!("Indexing failed: {error}. Adjust options in F2 and retry.");
                state.dirty = true;
            }
        }
        WorkerResponse::Searched {
            request_id,
            root,
            query,
            options,
            results,
            error,
        } => apply_search_response(state, request_id, &root, &query, options, results, error),
        WorkerResponse::Previewed {
            request_id,
            root,
            path,
            preview,
        } => apply_preview_response(state, request_id, &root, &path, preview),
        WorkerResponse::Actioned {
            request_id,
            root,
            selected_path,
            report,
        } => apply_action_response(state, request_id, &root, &selected_path, &report),
    }
    Ok(())
}

fn apply_action_response(
    state: &mut TuiState,
    request_id: u64,
    root: &Path,
    selected_path: &Path,
    report: &AuthorizedActionReport,
) {
    if state
        .active_action_request
        .as_ref()
        .is_none_or(|(active_id, active_path)| {
            *active_id != request_id || active_path.as_path() != selected_path
        })
        || state.root.as_path() != root
    {
        return;
    }
    state.active_action_request = None;
    state.status = tui_action_status(report);
    state.dirty = true;
}

// Both discovery and creation own deferred exits until the worker has settled.
fn route_key(state: &mut TuiState, key: crossterm::event::KeyEvent) -> KeyAction {
    match handle_key(state, key) {
        KeyAction::Cancel if state.active_filelist.is_some() => {
            state.record_filelist_intent(PendingFileListIntent::CancelExit);
            KeyAction::Continue
        }
        action @ (KeyAction::Select(_) | KeyAction::DispatchAction(_))
            if (state.awaiting_input_results || state.refresh_target.is_some())
                && !matches!(&action, KeyAction::Select(output) if output.pinned) =>
        {
            if state.last_query_change.is_some() || state.active_search_request_id.is_some() {
                state.status = "Waiting for current results. Confirm again when ready.".into();
            }
            state.dirty = true;
            KeyAction::Continue
        }
        action => action,
    }
}

fn tui_action_status(report: &AuthorizedActionReport) -> String {
    match report.outcome {
        AuthorizedActionOutcome::Completed => "Action completed".to_string(),
        AuthorizedActionOutcome::Blocked => format!(
            "Action blocked: {}",
            report
                .diagnostic
                .as_deref()
                .unwrap_or("authorization failed")
        ),
        AuthorizedActionOutcome::Canceled | AuthorizedActionOutcome::Superseded => {
            "Action canceled".to_string()
        }
        AuthorizedActionOutcome::Failed | AuthorizedActionOutcome::PartialFailure => {
            "Action failed: executor failed".to_string()
        }
    }
}

fn interactive_terminal_supported(stdin_is_tty: bool, stderr_is_tty: bool) -> bool {
    stdin_is_tty && stderr_is_tty
}

fn apply_search_response(
    state: &mut TuiState,
    request_id: u64,
    root: &Path,
    query: &str,
    options: SearchOptions,
    results: Arc<SearchRows>,
    error: Option<String>,
) {
    if state.active_search_request_id == Some(request_id)
        && state.root.as_path() == root
        && query == state.query
        && options == state.runtime_options.search_options(state.sort_mode)
    {
        state.finish_search_request(request_id);
        state.set_results(results, error);
    }
}

fn preview_visible_for_size(preferred: bool, width: u16, height: u16) -> bool {
    preferred && width >= PREVIEW_MIN_WIDTH && height >= PREVIEW_MIN_HEIGHT
}

fn update_preview_visibility(state: &mut TuiState, width: u16, height: u16) -> bool {
    let visible = preview_visible_for_size(state.preview_preferred, width, height);
    if state.preview_visible == visible {
        return false;
    }
    state.preview_visible = visible;
    state.clear_preview();
    state.dirty = true;
    visible
}

fn request_preview_for_current(state: &mut TuiState, preview_tx: &LatestSender<PreviewRequest>) {
    let Some(request) = state.next_preview_request() else {
        state.dirty = true;
        return;
    };
    if preview_tx.send(request).is_err() {
        state.preview = "<preview unavailable>".to_string();
        state.active_preview_request = None;
    }
    state.dirty = true;
}

fn apply_preview_response(
    state: &mut TuiState,
    request_id: u64,
    root: &Path,
    path: &Path,
    preview: String,
) {
    let expected = PreviewRequestIdentity {
        request_id,
        root: root.to_path_buf(),
        path: path.to_path_buf(),
    };
    if state.preview_visible
        && state.active_preview_request.as_ref() == Some(&expected)
        && state.root.as_path() == root
        && state.current_path().is_some_and(|current| current == path)
    {
        state.preview = preview;
        state.active_preview_request = None;
        state.dirty = true;
    }
}

#[cfg(test)]
mod tests;

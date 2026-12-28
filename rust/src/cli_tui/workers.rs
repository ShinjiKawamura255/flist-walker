use super::protocol::LatestSender;
use super::protocol::{
    CandidateBatch, FileListDiscoveryOwnership, IndexRequest, PreviewRequest, RootFileList,
    SearchRequest, TuiActionBackend, TuiActionFreshness, TuiActionRequest, TuiIndexFreshness,
    TuiSource, WorkerResponse, EVENT_POLL, WORKER_JOIN_TIMEOUT,
};
use super::retirement::RetirementWorker;
use crate::actions::execute_authorized_action_request;
use crate::entry::Entry;
use crate::indexer::{
    build_index_with_metadata_from_discovery_cancellable_and_options,
    find_filelist_in_first_level_cancellable, is_index_build_cancelled,
};
use crate::query::{CompiledIgnoreTerms, QueryScope};
use crate::runtime_config::{current_runtime_config, RuntimeConfig};
use crate::search::{
    rank_search_results_cancellable_with_cache, SearchPrefixCache, SearchRunOutcome,
    SearchSortScope,
};
use crate::ui_model::build_preview_text_with_kind_cancellable;
#[cfg(not(test))]
use crate::updater::check_for_update;
use crate::updater::UpdateCandidate;
use crate::walker_runtime::{
    classify_walker_entry, walk_adaptive_with_options, walker_runtime_settings, AdaptiveWalkerEntry,
};
use anyhow::{Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::thread;

const SEARCH_CANCELLATION_CHECK_INTERVAL: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchPublishDecision {
    Publish,
    SkipRequest,
    StopWorker,
}

pub(super) fn search_publish_decision(
    shutdown: &AtomicBool,
    request_cancel: &AtomicBool,
) -> SearchPublishDecision {
    if shutdown.load(Ordering::Relaxed) {
        SearchPublishDecision::StopWorker
    } else if request_cancel.load(Ordering::Acquire) {
        SearchPublishDecision::SkipRequest
    } else {
        SearchPublishDecision::Publish
    }
}

#[cfg(not(test))]
pub(super) fn spawn_tui_update_check() -> mpsc::Receiver<Option<UpdateCandidate>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let candidate = check_for_update().ok().flatten();
        let _ = tx.send(candidate);
    });
    rx
}

#[cfg(test)]
pub(super) fn spawn_tui_update_check() -> mpsc::Receiver<Option<UpdateCandidate>> {
    let (_tx, rx) = mpsc::channel();
    rx
}

struct WorkerHandle {
    handle: thread::JoinHandle<()>,
    done: mpsc::Receiver<()>,
}

pub(super) struct TuiWorkerSet {
    cancellation: Arc<AtomicBool>,
    retirement: RetirementWorker,
    preset: super::presets::PresetWorker,
    response_rx: mpsc::Receiver<WorkerResponse>,
    search_tx: LatestSender<SearchRequest>,
    preview_tx: LatestSender<PreviewRequest>,
    action_tx: LatestSender<TuiActionRequest>,
    index_tx: LatestSender<IndexRequest>,
    search: WorkerHandle,
    preview: WorkerHandle,
    action: WorkerHandle,
    index: WorkerHandle,
    index_freshness: Arc<TuiIndexFreshness>,
    action_freshness: Arc<TuiActionFreshness>,
}

impl TuiWorkerSet {
    pub(super) fn start(color_enabled: bool) -> Result<Self> {
        let cancellation = Arc::new(AtomicBool::new(false));
        let retirement =
            RetirementWorker::start().context("failed to start CLI retirement worker")?;
        let preset = super::presets::PresetWorker::start(retirement.sender.clone())
            .context("failed to start CLI preset worker")?;
        let (response_tx, response_rx) = mpsc::sync_channel(super::MAX_WORKER_RESPONSES_PER_TICK);
        let search_retirement = retirement.sender.clone();

        let (search_tx, search_rx) = super::protocol::latest_request::<SearchRequest>();
        let (search_done_tx, search_done_rx) = mpsc::channel();
        let search_cancelled = Arc::clone(&cancellation);
        let search_response_tx = response_tx.clone();
        let search_handle = thread::Builder::new()
            .name("flistwalker-cli-search".to_string())
            .spawn(move || {
                let mut prefix_cache = SearchPrefixCache::default();
                let mut snapshot_cache = TuiSearchSnapshotCache::default();
                while !search_cancelled.load(Ordering::Relaxed) {
                    let request = match search_rx.recv_timeout(EVENT_POLL) {
                        Ok(request) => request,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let cancellation_requested = || {
                        search_cancelled.load(Ordering::Relaxed)
                            || request.cancel.load(Ordering::Acquire)
                    };
                    let Some((results, error)) = search_rows(
                        &request,
                        &mut prefix_cache,
                        &mut snapshot_cache,
                        color_enabled,
                        &cancellation_requested,
                    ) else {
                        continue;
                    };
                    if !search_retirement.retain(&results, cancellation_requested) {
                        continue;
                    }
                    match search_publish_decision(&search_cancelled, &request.cancel) {
                        SearchPublishDecision::StopWorker => break,
                        SearchPublishDecision::SkipRequest => continue,
                        SearchPublishDecision::Publish => {}
                    }
                    if search_response_tx
                        .send(WorkerResponse::Searched {
                            request_id: request.request_id,
                            root: request.root,
                            query: request.query,
                            options: request.options,
                            results,
                            error,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                let _ = search_done_tx.send(());
            })
            .context("failed to start CLI search worker")?;
        let search = WorkerHandle {
            handle: search_handle,
            done: search_done_rx,
        };

        let (preview_tx, preview_rx) = super::protocol::latest_request::<PreviewRequest>();
        let (preview_done_tx, preview_done_rx) = mpsc::channel();
        let preview_cancelled = Arc::clone(&cancellation);
        let preview_response_tx = response_tx.clone();
        let preview_handle = match thread::Builder::new()
            .name("flistwalker-cli-preview".to_string())
            .spawn(move || {
                while !preview_cancelled.load(Ordering::Relaxed) {
                    let request = match preview_rx.recv_timeout(EVENT_POLL) {
                        Ok(request) => request,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let canceled = || {
                        preview_cancelled.load(Ordering::Acquire)
                            || request.cancel.load(Ordering::Acquire)
                    };
                    if canceled() {
                        continue;
                    }
                    let is_dir = request.path.is_dir();
                    let Some(preview) =
                        build_preview_text_with_kind_cancellable(&request.path, is_dir, &canceled)
                    else {
                        continue;
                    };
                    if preview_cancelled.load(Ordering::Relaxed)
                        || preview_response_tx
                            .send(WorkerResponse::Previewed {
                                request_id: request.request_id,
                                root: request.root,
                                path: request.path,
                                preview,
                            })
                            .is_err()
                    {
                        break;
                    }
                }
                let _ = preview_done_tx.send(());
            }) {
            Ok(handle) => handle,
            Err(error) => {
                cancellation.store(true, Ordering::Relaxed);
                drop(search_tx);
                finish_worker(search.handle, search.done);
                return Err(error).context("failed to start CLI preview worker");
            }
        };
        let preview = WorkerHandle {
            handle: preview_handle,
            done: preview_done_rx,
        };

        let action_freshness = Arc::new(TuiActionFreshness::new());
        let (action_tx, action_rx) = super::protocol::latest_request::<TuiActionRequest>();
        let (action_done_tx, action_done_rx) = mpsc::channel();
        let action_cancelled = Arc::clone(&cancellation);
        let action_response_tx = response_tx.clone();
        let action_worker_freshness = Arc::clone(&action_freshness);
        let action_handle = match thread::Builder::new()
            .name("flistwalker-cli-action".to_string())
            .spawn(move || {
                while !action_cancelled.load(Ordering::Acquire) {
                    let action = match action_rx.recv_timeout(EVENT_POLL) {
                        Ok(action) => action,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let request_id = action.request.request_id;
                    let root = action.request.trusted_root.clone();
                    let selected_path = action.selected_path;
                    let report = execute_authorized_action_request(
                        &action.request,
                        action_worker_freshness.as_ref(),
                        &TuiActionBackend,
                    );
                    if action_cancelled.load(Ordering::Acquire)
                        || action_response_tx
                            .send(WorkerResponse::Actioned {
                                request_id,
                                root,
                                selected_path,
                                report,
                            })
                            .is_err()
                    {
                        break;
                    }
                }
                let _ = action_done_tx.send(());
            }) {
            Ok(handle) => handle,
            Err(error) => {
                cancellation.store(true, Ordering::Release);
                drop(search_tx);
                drop(preview_tx);
                finish_worker(search.handle, search.done);
                finish_worker(preview.handle, preview.done);
                return Err(error).context("failed to start CLI action worker");
            }
        };
        let action = WorkerHandle {
            handle: action_handle,
            done: action_done_rx,
        };

        let (index_tx, index_rx) = super::protocol::latest_request::<IndexRequest>();
        let (index_done_tx, index_done_rx) = mpsc::channel();
        let index_cancelled = Arc::clone(&cancellation);
        let index_response_tx = response_tx.clone();
        let index_freshness = Arc::new(TuiIndexFreshness::new());
        let worker_index_freshness = Arc::clone(&index_freshness);
        let index_retirement = retirement.sender.clone();
        let index_handle = match thread::Builder::new()
            .name("flistwalker-cli-index-search".to_string())
            .spawn(move || {
                while !index_cancelled.load(Ordering::Relaxed) {
                    let request = match index_rx.recv_timeout(EVENT_POLL) {
                        Ok(request) => request,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let request_id = request.request_id;
                    let should_cancel = || {
                        index_cancelled.load(Ordering::Relaxed)
                            || !worker_index_freshness.is_current(request_id)
                    };
                    let owner = Arc::new(Mutex::new(Vec::<Arc<[Entry]>>::new()));
                    if !index_retirement.retain(&owner, should_cancel) {
                        continue;
                    }
                    process_index_request(request, &should_cancel, |response| {
                        let response = match response {
                            WorkerResponse::IndexedBatch {
                                request_id,
                                root,
                                entries,
                            } => {
                                let entries: Arc<[Entry]> = Arc::from(entries);
                                owner
                                    .lock()
                                    .expect("private index owner")
                                    .push(Arc::clone(&entries));
                                WorkerResponse::IndexedSharedBatch {
                                    request_id,
                                    root,
                                    batch: CandidateBatch {
                                        entries,
                                        _owner: Some(Arc::clone(&owner)),
                                    },
                                }
                            }
                            other => other,
                        };
                        let _ = index_response_tx.send(response);
                    });
                }
                let _ = index_done_tx.send(());
            }) {
            Ok(handle) => handle,
            Err(error) => {
                cancellation.store(true, Ordering::Relaxed);
                drop(search_tx);
                drop(preview_tx);
                drop(action_tx);
                finish_worker(search.handle, search.done);
                finish_worker(preview.handle, preview.done);
                finish_worker(action.handle, action.done);
                return Err(error).context("failed to start CLI index worker");
            }
        };

        Ok(Self {
            cancellation,
            retirement,
            preset,
            response_rx,
            search_tx,
            preview_tx,
            action_tx,
            index_tx,
            search,
            preview,
            action,
            index: WorkerHandle {
                handle: index_handle,
                done: index_done_rx,
            },
            index_freshness,
            action_freshness,
        })
    }

    pub(super) fn preset_worker(&self) -> &super::presets::PresetWorker {
        &self.preset
    }

    pub(super) fn search_tx(&self) -> &LatestSender<SearchRequest> {
        &self.search_tx
    }

    pub(super) fn preview_tx(&self) -> &LatestSender<PreviewRequest> {
        &self.preview_tx
    }

    pub(super) fn action_tx(&self) -> &LatestSender<TuiActionRequest> {
        &self.action_tx
    }

    pub(super) fn index_tx(&self) -> &LatestSender<IndexRequest> {
        &self.index_tx
    }

    pub(super) fn response_rx(&self) -> &mpsc::Receiver<WorkerResponse> {
        &self.response_rx
    }

    pub(super) fn index_freshness(&self) -> Arc<TuiIndexFreshness> {
        Arc::clone(&self.index_freshness)
    }

    pub(super) fn action_freshness(&self) -> Arc<TuiActionFreshness> {
        Arc::clone(&self.action_freshness)
    }

    pub(super) fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancellation)
    }

    pub(super) fn shutdown(self) {
        let Self {
            cancellation,
            retirement,
            preset,
            response_rx,
            search_tx,
            preview_tx,
            action_tx,
            index_tx,
            search,
            preview,
            action,
            index,
            index_freshness,
            action_freshness,
        } = self;
        cancellation.store(true, Ordering::Release);
        // Unblock any producer parked behind a full response queue before join.
        drop(response_rx);
        drop(search_tx);
        drop(index_tx);
        drop(preview_tx);
        drop(action_tx);
        finish_worker(search.handle, search.done);
        finish_worker(preview.handle, preview.done);
        finish_worker(action.handle, action.done);
        finish_worker(index.handle, index.done);
        drop((index_freshness, action_freshness));
        drop(preset);
        retirement.shutdown();
    }
}

pub(super) fn process_index_request<C, S>(request: IndexRequest, should_cancel: &C, send: S)
where
    C: Fn() -> bool,
    S: FnMut(WorkerResponse),
{
    let config = current_runtime_config();
    process_index_request_with_config(request, &config, should_cancel, send);
}

pub(super) fn process_index_request_with_config<C, S>(
    request: IndexRequest,
    config: &RuntimeConfig,
    should_cancel: &C,
    mut send: S,
) where
    C: Fn() -> bool,
    S: FnMut(WorkerResponse),
{
    if should_cancel() {
        return;
    }
    match std::fs::metadata(&request.root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            send(WorkerResponse::IndexFailed {
                request_id: request.request_id,
                root: request.root,
                root_filelist: None,
                error: "selected root is not a directory".to_string(),
            });
            return;
        }
        Err(error) => {
            send(WorkerResponse::IndexFailed {
                request_id: request.request_id,
                root: request.root,
                root_filelist: None,
                error: format!("failed to read selected root: {error}"),
            });
            return;
        }
    }
    if let Some((source, previous)) = &request.reload_ignore {
        let rules = source.load_for_tui(&request.root, previous).map(Arc::new);
        if should_cancel() {
            return;
        }
        send(WorkerResponse::IgnoreLoaded {
            request_id: request.request_id,
            root: request.root.clone(),
            rules,
        });
    }
    request.filelist_root.observe(&request.root);
    let discovered_filelist = match request.source {
        TuiSource::Walker => None,
        TuiSource::Auto | TuiSource::FileList => match request.filelist_discovery {
            FileListDiscoveryOwnership::Completed(discovered) => discovered,
            FileListDiscoveryOwnership::WorkerOwned => {
                match find_filelist_in_first_level_cancellable(&request.root, should_cancel) {
                    Ok(discovered) => discovered,
                    Err(_) => return,
                }
            }
        },
    };
    if request.source != TuiSource::Walker && !should_cancel() {
        request.filelist_root.observe(&request.root);
    }
    let root_filelist = discovered_filelist.as_deref().map(RootFileList::from_path);
    let use_filelist = match request.source {
        TuiSource::Auto => root_filelist.is_some(),
        TuiSource::FileList => true,
        TuiSource::Walker => false,
    };
    if request.source == TuiSource::FileList && root_filelist.is_none() {
        if !should_cancel() {
            send(WorkerResponse::IndexFailed {
                request_id: request.request_id,
                root: request.root,
                root_filelist: None,
                error: "FileList source selected but no FileList was found".to_string(),
            });
        }
        return;
    }

    if use_filelist {
        match build_index_with_metadata_from_discovery_cancellable_and_options(
            &request.root,
            true,
            discovered_filelist,
            request.include_files,
            request.include_dirs,
            crate::indexer::WalkOptions {
                max_depth: request.max_depth,
                follow_links: request.follow_links,
            },
            should_cancel,
        ) {
            Ok(result) => {
                if !result.entries.is_empty() && !should_cancel() {
                    send(WorkerResponse::IndexedBatch {
                        request_id: request.request_id,
                        root: request.root.clone(),
                        entries: result.entries,
                    });
                }
            }
            Err(error) if is_index_build_cancelled(&error) => return,
            Err(error) => {
                if !should_cancel() {
                    send(WorkerResponse::IndexFailed {
                        request_id: request.request_id,
                        root: request.root,
                        root_filelist,
                        error: error.to_string(),
                    });
                }
                return;
            }
        }
    } else {
        let settings = walker_runtime_settings(config);
        let max_entries = settings.max_entries;
        let mut batch = Vec::with_capacity(256);
        let mut emitted_entries = 0usize;
        let mut truncated = false;
        walk_adaptive_with_options(
            &request.root,
            settings.adaptive_max_limit,
            settings.adaptive_initial_limit,
            request.include_files,
            request.include_dirs,
            crate::indexer::WalkOptions {
                max_depth: request.max_depth,
                follow_links: request.follow_links,
            },
            |entry: AdaptiveWalkerEntry| {
                if should_cancel() {
                    return false;
                }
                let Some((kind, _)) = classify_walker_entry(
                    &entry.path,
                    entry.file_type,
                    request.include_files,
                    request.include_dirs,
                ) else {
                    return true;
                };
                if emitted_entries >= max_entries {
                    truncated = true;
                    return false;
                }
                batch.push(Entry::new(entry.path, Some(kind)));
                emitted_entries = emitted_entries.saturating_add(1);
                if batch.len() >= 256 && !should_cancel() {
                    send(WorkerResponse::IndexedBatch {
                        request_id: request.request_id,
                        root: request.root.clone(),
                        entries: std::mem::take(&mut batch),
                    });
                }
                true
            },
            should_cancel,
        );
        if should_cancel() {
            return;
        }
        if !batch.is_empty() {
            send(WorkerResponse::IndexedBatch {
                request_id: request.request_id,
                root: request.root.clone(),
                entries: batch,
            });
        }
        if truncated {
            send(WorkerResponse::IndexTruncated {
                request_id: request.request_id,
                root: request.root.clone(),
                limit: max_entries,
            });
        }
    }

    if !should_cancel() {
        send(WorkerResponse::IndexedFinished {
            request_id: request.request_id,
            root: request.root,
            root_filelist,
        });
    }
}

// Observations exist only in test builds; the production shutdown path is unchanged.
#[cfg(test)]
pub(super) struct WorkerFinishObservation {
    pub(super) receive_result: Result<(), mpsc::RecvTimeoutError>,
    pub(super) receive_elapsed: std::time::Duration,
    pub(super) join_elapsed: Option<std::time::Duration>,
}

#[cfg(test)]
type WorkerFinishResult = WorkerFinishObservation;
#[cfg(not(test))]
type WorkerFinishResult = ();

pub(super) fn finish_worker(
    handle: thread::JoinHandle<()>,
    done: mpsc::Receiver<()>,
) -> WorkerFinishResult {
    #[cfg(test)]
    let receive_started = std::time::Instant::now();
    let receive_result = done.recv_timeout(WORKER_JOIN_TIMEOUT);
    #[cfg(test)]
    let receive_elapsed = receive_started.elapsed();
    #[cfg(test)]
    let mut join_elapsed = None;
    if receive_result.is_ok() {
        #[cfg(test)]
        let join_started = std::time::Instant::now();
        let _ = handle.join();
        #[cfg(test)]
        {
            join_elapsed = Some(join_started.elapsed());
        }
    }
    #[cfg(test)]
    {
        WorkerFinishObservation {
            receive_result,
            receive_elapsed,
            join_elapsed,
        }
    }
}

#[cfg(test)]
pub(super) fn search(
    request: &SearchRequest,
    prefix_cache: &mut SearchPrefixCache,
    snapshot_cache: &mut TuiSearchSnapshotCache,
) -> (Vec<(PathBuf, f64)>, Option<String>) {
    let (result_set, error) = search_with_stats(request, prefix_cache, snapshot_cache);
    (result_set.results, error)
}

#[derive(Default)]
pub(super) struct TuiSearchSnapshotCache {
    source: Weak<Vec<CandidateBatch>>,
    root: PathBuf,
    ignore_case: bool,
    ignore_enabled: bool,
    ignore_terms: Arc<crate::ignore_list::IgnoreRules>,
    projected_entries: Option<Arc<Vec<Entry>>>,
    #[cfg(test)]
    build_count: usize,
}

impl TuiSearchSnapshotCache {
    fn entries_for(
        &mut self,
        request: &SearchRequest,
        cancellation: &(dyn Fn() -> bool + Sync),
    ) -> Option<Arc<Vec<Entry>>> {
        let same_source = self
            .source
            .upgrade()
            .is_some_and(|source| Arc::ptr_eq(&source, &request.entries));
        let reusable = same_source
            && self.root == request.root
            && self.ignore_case == request.options.ignore_case
            && self.ignore_enabled == request.options.ignore_enabled
            && (!request.options.ignore_enabled
                || Arc::ptr_eq(&self.ignore_terms, &request.ignore_terms));
        if reusable {
            if let Some(entries) = &self.projected_entries {
                return Some(Arc::clone(entries));
            }
        }

        if cancellation() {
            return None;
        }

        let compiled_ignore = request.options.ignore_enabled.then(|| {
            CompiledIgnoreTerms::from_rules(&request.ignore_terms, request.options.ignore_case)
        });
        let mut projected = Vec::new();
        for (ordinal, entry) in request
            .entries
            .iter()
            .flat_map(|batch| batch.iter())
            .enumerate()
        {
            if ordinal.is_multiple_of(SEARCH_CANCELLATION_CHECK_INTERVAL) && cancellation() {
                return None;
            }
            let ignored = compiled_ignore.as_ref().is_some_and(|compiled| {
                compiled.matches_entry(
                    entry.path(),
                    QueryScope {
                        root: Some(&request.root),
                        prefer_relative: true,
                        ignore_case: request.options.ignore_case,
                    },
                    || {
                        entry
                            .kind
                            .and_then(|k| k.snapshot_is_dir())
                            .unwrap_or_else(|| entry.path().is_dir())
                    },
                )
            });
            if !ignored {
                projected.push(entry.clone());
            }
        }
        let projected_entries = Arc::new(projected);
        self.source = Arc::downgrade(&request.entries);
        self.root.clone_from(&request.root);
        self.ignore_case = request.options.ignore_case;
        self.ignore_enabled = request.options.ignore_enabled;
        self.ignore_terms = Arc::clone(&request.ignore_terms);
        self.projected_entries = Some(Arc::clone(&projected_entries));
        #[cfg(test)]
        {
            self.build_count = self.build_count.saturating_add(1);
        }
        Some(projected_entries)
    }

    #[cfg(test)]
    pub(super) fn build_count(&self) -> usize {
        self.build_count
    }
}

#[cfg(test)]
pub(super) fn search_with_stats(
    request: &SearchRequest,
    prefix_cache: &mut SearchPrefixCache,
    snapshot_cache: &mut TuiSearchSnapshotCache,
) -> (crate::search::SearchResultSet, Option<String>) {
    search_with_stats_cancellable(request, prefix_cache, snapshot_cache, &|| false, None)
        .expect("non-cancellable TUI search was canceled")
}

pub(super) fn search_with_stats_cancellable(
    request: &SearchRequest,
    prefix_cache: &mut SearchPrefixCache,
    snapshot_cache: &mut TuiSearchSnapshotCache,
    cancellation: &(dyn Fn() -> bool + Sync),
    row_directories: Option<&mut Vec<Option<bool>>>,
) -> Option<(crate::search::SearchResultSet, Option<String>)> {
    let entries = snapshot_cache.entries_for(request, cancellation)?;
    match rank_search_results_cancellable_with_cache(
        &entries,
        &request.query,
        &request.root,
        request.limit,
        request.options.regex,
        request.options.ignore_case,
        true,
        crate::search::SearchWork::Cached(prefix_cache),
        request.options.sort_mode,
        SearchSortScope::AllMatches,
        cancellation,
        row_directories,
    ) {
        SearchRunOutcome::Completed(result_set, error) => Some((result_set, error)),
        SearchRunOutcome::Canceled => None,
    }
}

pub(super) fn search_rows(
    request: &SearchRequest,
    prefix_cache: &mut SearchPrefixCache,
    snapshot_cache: &mut TuiSearchSnapshotCache,
    color_enabled: bool,
    cancellation_requested: &(dyn Fn() -> bool + Sync),
) -> Option<(Arc<super::protocol::SearchRows>, Option<String>)> {
    let mut row_directories = Vec::new();
    let (result_set, error) = search_with_stats_cancellable(
        request,
        prefix_cache,
        snapshot_cache,
        cancellation_requested,
        color_enabled.then_some(&mut row_directories),
    )?;
    // FileList rows can lack a kind. Resolve only returned dotted
    // rows for extension queries, never during terminal rendering.
    for ((path, _), kind) in result_set.results.iter().zip(&mut row_directories) {
        if cancellation_requested() {
            break;
        }
        if kind.is_none() && path.extension().is_some() {
            *kind = Some(path.is_dir());
        }
    }
    if cancellation_requested() {
        return None;
    }
    let results = super::protocol::SearchRows::build(
        result_set.results,
        row_directories,
        result_set.total_match_count,
        cancellation_requested,
    )?;
    Some((results, error))
}

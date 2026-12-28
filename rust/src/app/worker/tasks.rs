use super::bus::ActionFreshnessRegistry;
use super::channel::{
    bounded_request_channel, trace_worker_snapshot, BoundedSender, WorkerTraceContext,
};
use super::protocol::{
    ActionRequest, ActionResponse, CatalogRequest, CatalogRequestKind, CatalogResponse,
    FileListInput, FileListRequest, FileListRequestPhase, FileListResponse, KindResolveRequest,
    KindResolveResponse, PreviewRequest, PreviewResponse, RootValidationIntent,
    RootValidationRequest, RootValidationResponse, SearchRequest, SearchResponse,
    SortMetadataRequest, SortMetadataResponse, UpdateRequest, UpdateRequestKind, UpdateResponse,
    ValidatedRoot,
};
#[cfg(not(test))]
use crate::actions::execute_or_open;
use crate::actions::{
    execute_authorized_action_request, AuthorizedActionBackend, AuthorizedActionGuard,
    AuthorizedActionMode, AuthorizedActionOutcome, AuthorizedActionReport, AuthorizedActionRequest,
};
use crate::app::SortMetadata;
use crate::entry::EntryKind;
use crate::indexer::{
    execute_filelist_write_plan_with_cache, plan_walked_rows, FileListWriteOptions,
    FileListWritePlan, FileListWriteStatus, FileListWriteTargetKind,
};
use crate::path_utils::{normalize_windows_path_buf, path_key};
use crate::search::{
    rank_search_results_cancellable_with_cache, SearchPrefixCache, SearchRunOutcome, SearchWork,
};
use crate::search_catalog::{load_search_catalog, search_catalog_file_path, update_search_catalog};
use crate::ui_model::{
    build_preview_text_with_kind_cancellable, normalize_path_for_display, PagedTextPreview,
    PreviewHeader, PreviewPageError,
};
use crate::walker_runtime::resolve_entry_kind;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use tracing::{info, warn};

pub(crate) type SharedKindResolver = Arc<dyn Fn(&Path) -> Option<EntryKind> + Send + Sync>;
pub(crate) type SharedActionExecutor = Arc<dyn Fn(&Path) -> anyhow::Result<()> + Send + Sync>;

pub(crate) fn action_notice_for_targets(targets: &[PathBuf]) -> String {
    if targets.len() == 1 {
        format!("Action: {}", normalize_path_for_display(&targets[0]))
    } else {
        format!("Action: launched {} items", targets.len())
    }
}

fn resolve_named_root_path(root: &Path) -> anyhow::Result<PathBuf> {
    let root = root.canonicalize().map_err(|error| {
        anyhow::anyhow!(
            "failed to canonicalize named root {}: {error}",
            root.display()
        )
    })?;
    if !root.is_dir() {
        anyhow::bail!("named root is not a directory: {}", root.display());
    }
    Ok(root)
}

fn validate_root_request(req: &RootValidationRequest) -> anyhow::Result<ValidatedRoot> {
    let input = &req.input;
    if input.trim().is_empty() {
        anyhow::bail!("Enter a folder path.");
    }
    let path = normalize_windows_path_buf(PathBuf::from(input));
    if !path.is_dir() {
        anyhow::bail!("Folder not found: {}", path.display());
    }
    let canonical = normalize_windows_path_buf(path.canonicalize().map_err(|error| {
        anyhow::anyhow!("Failed to resolve folder {}: {error}", path.display())
    })?);
    let key = path_key(&canonical);
    let duplicate = req
        .draft_roots
        .iter()
        .enumerate()
        .filter(|(index, _)| !matches!(req.intent, RootValidationIntent::Edit { index: edit } if *index == edit))
        .any(|(_, candidate)| {
            candidate
                .canonicalize()
                .ok()
                .map(normalize_windows_path_buf)
                .is_some_and(|candidate| path_key(&candidate) == key)
        });
    if duplicate {
        anyhow::bail!("This folder is already in the list.");
    }
    Ok(ValidatedRoot {
        path: canonical,
        key,
    })
}

pub(in crate::app) fn spawn_root_validation_worker(
    shutdown: Arc<AtomicBool>,
) -> (
    Sender<RootValidationRequest>,
    Receiver<RootValidationResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<RootValidationRequest>();
    let (tx_res, rx_res) = mpsc::channel::<RootValidationResponse>();
    let handle = thread::Builder::new()
        .name("flistwalker-root-validation".to_string())
        .spawn(move || {
            while let Ok(req) = rx_req.recv() {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                let response = RootValidationResponse {
                    request_id: req.request_id,
                    dialog_generation: req.dialog_generation,
                    intent: req.intent,
                    result: validate_root_request(&req).map_err(|error| error.to_string()),
                };
                if tx_res.send(response).is_err() {
                    break;
                }
            }
        })
        .expect("spawn root validation worker");
    (tx_req, rx_res, handle)
}

fn trace_worker_started(flow: &'static str, request_id: u64) {
    info!(
        flow,
        event = "started",
        request_id,
        "worker request started"
    );
}

fn trace_worker_receiver_closed(flow: &'static str, request_id: u64) {
    warn!(
        flow,
        event = "receiver_closed",
        request_id,
        "worker response receiver closed"
    );
}

#[derive(Default)]
struct SearchMailbox {
    pending: std::collections::VecDeque<SearchRequest>,
    responses: Option<Sender<SearchResponse>>,
}

// Either lane failing closes the single response channel. The GUI drains
// completed replies, then runs its normal all-tab disconnect handling.
struct SearchLane<'a>(&'a Mutex<SearchMailbox>);
impl Drop for SearchLane<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            let mut mailbox = self.0.lock().unwrap_or_else(|e| e.into_inner());
            mailbox.responses.take();
            mailbox.pending.clear();
        }
    }
}

pub(in crate::app) fn spawn_search_worker(
    shutdown: Arc<AtomicBool>,
    repaint: std::sync::Weak<super::bus::ResultRepaint>,
) -> (
    Sender<SearchRequest>,
    Receiver<SearchResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<SearchRequest>();
    let (tx_res, rx_res) = mpsc::channel::<SearchResponse>();

    let handle = thread::spawn(move || {
        // Only the workers touch this queue. The GUI still posts to a single
        // ingress; dropping it closes the wake channel and joins both lanes.
        let pending = Mutex::new(SearchMailbox {
            responses: Some(tx_res),
            ..Default::default()
        });
        thread::scope(|scope| {
            let mut background = None;
            let foreground = rx_req.into_iter().filter_map(|req| {
                if !req.background || shutdown.load(Ordering::Acquire) {
                    return Some(req);
                }
                let wake = background.get_or_insert_with(|| {
                    let (tx, rx) = mpsc::sync_channel::<()>(1);
                    let queue = &pending;
                    let shutdown = &shutdown;
                    let repaint = &repaint;

                    thread::Builder::new()
                        .name("flistwalker-background-search".into())
                        .spawn_scoped(scope, move || {
                            let requests = std::iter::from_fn(|| loop {
                                if let Some(req) = queue
                                    .lock()
                                    .expect("background searches")
                                    .pending
                                    .pop_front()
                                {
                                    return Some(req);
                                }
                                rx.recv().ok()?;
                            });
                            run_search_requests(requests, shutdown, repaint, queue);
                        })
                        .ok()
                        .map(|_| tx)
                });
                // Thread creation failure retains the serial worker.
                let Some(wake) = wake else { return Some(req) };
                let mut queue = pending.lock().expect("background searches");
                // register_request cancels a tab's predecessor before send.
                if queue.responses.is_none() {
                    return Some(req);
                }
                queue
                    .pending
                    .retain(|queued| !queued.cancel.load(Ordering::Acquire));
                queue.pending.push_back(req);
                // Full means a wake is already pending. No request lives in it.
                if let Err(mpsc::TrySendError::Disconnected(())) = wake.try_send(()) {
                    queue.responses.take();
                    queue.pending.clear();
                }
                None
            });
            run_search_requests(foreground, &shutdown, &repaint, &pending);
        });
    });
    (tx_req, rx_res, handle)
}

fn run_search_requests(
    requests: impl Iterator<Item = SearchRequest>,
    shutdown: &AtomicBool,
    repaint: &std::sync::Weak<super::bus::ResultRepaint>,
    mailbox: &Mutex<SearchMailbox>,
) {
    let _lane = SearchLane(mailbox);
    let mut prefix_cache = SearchPrefixCache::default();
    for req in requests {
        if mailbox.lock().expect("search mailbox").responses.is_none() {
            break;
        }
        #[cfg(test)]
        let perf_observation = super::search_perf::take(&req.cancel);
        if shutdown.load(Ordering::Relaxed) {
            #[cfg(test)]
            if let Some(observation) = &perf_observation {
                observation
                    .lock()
                    .expect("search perf observation")
                    .begin(req.entries.len(), true);
            }
            break;
        }
        trace_worker_started("search", req.request_id);
        let cancellation_requested =
            || shutdown.load(Ordering::Relaxed) || req.cancel.load(Ordering::Acquire);
        #[cfg(test)]
        if let Some(observation) = &perf_observation {
            observation
                .lock()
                .expect("search perf observation")
                .begin(req.entries.len(), cancellation_requested());
        }
        use super::protocol::FileListPageWork;
        let mut live = crate::search::FileListScorePage::default();
        let work = match &req.filelist {
            _ if req.background => SearchWork::Background,
            Some(FileListPageWork::Capture(_)) => SearchWork::Capture(&mut prefix_cache, &mut live),
            Some(FileListPageWork::Resume(prefix)) => SearchWork::Resume(&mut prefix_cache, prefix),
            None => SearchWork::Cached(&mut prefix_cache),
        };
        let SearchRunOutcome::Completed(result_set, error) =
            rank_search_results_cancellable_with_cache(
                &req.entries,
                &req.query,
                &req.root,
                req.limit,
                req.use_regex,
                req.ignore_case,
                req.prefer_relative,
                work,
                req.sort_mode,
                req.sort_scope,
                &cancellation_requested,
                None,
            )
        else {
            #[cfg(test)]
            if let Some(observation) = &perf_observation {
                observation
                    .lock()
                    .expect("search perf observation")
                    .finish(true);
            }
            info!(
                flow = "search",
                event = "canceled",
                request_id = req.request_id,
                "worker request canceled"
            );
            continue;
        };
        #[cfg(test)]
        if let Some(observation) = &perf_observation {
            observation
                .lock()
                .expect("search perf observation")
                .evaluated(result_set.evaluated_candidate_count);
        }
        if cancellation_requested() {
            #[cfg(test)]
            if let Some(observation) = &perf_observation {
                observation
                    .lock()
                    .expect("search perf observation")
                    .finish(true);
            }
            info!(
                flow = "search",
                event = "canceled",
                request_id = req.request_id,
                "worker request canceled before response publication"
            );
            continue;
        }
        #[cfg(test)]
        if let Some(observation) = &perf_observation {
            observation
                .lock()
                .expect("search perf observation")
                .finish(false);
        }
        info!(
            flow = "search",
            event = "finished",
            request_id = req.request_id,
            result_count = result_set.results.len(),
            total_match_count = result_set.total_match_count,
            has_error = error.is_some(),
            "worker request finished"
        );

        let Some(tx_res) = mailbox.lock().expect("search mailbox").responses.clone() else {
            break;
        };
        if let Some(FileListPageWork::Capture(page)) = req.filelist {
            let _ = page.set(live);
        }
        if tx_res
            .send(SearchResponse {
                request_id: req.request_id,
                results: result_set.results,
                total_match_count: result_set.total_match_count,
                sort_mode: req.sort_mode,
                sort_scope: req.sort_scope,
                error,
            })
            .is_err()
        {
            trace_worker_receiver_closed("search", req.request_id);
            break;
        }
        if !shutdown.load(Ordering::Acquire) {
            if let Some(wake) = repaint.upgrade() {
                wake.published(req.request_id);
            }
        }
    }
}

pub(in crate::app) fn spawn_preview_worker(
    shutdown: Arc<AtomicBool>,
    freshness: Arc<AtomicU64>,
    repaint: std::sync::Weak<super::bus::ResultRepaint>,
) -> (
    Sender<PreviewRequest>,
    Receiver<PreviewResponse>,
    thread::JoinHandle<()>,
) {
    spawn_preview_worker_core(shutdown, Some(freshness), repaint, |request, canceled| {
        if canceled() {
            return None;
        }
        // A link's target may have become resolvable since kind discovery.
        let is_dir = if request.revalidate {
            // Index kind discovery may lag behind a replacement at the same path.
            std::fs::metadata(&request.path).is_ok_and(|metadata| metadata.is_dir())
        } else {
            request.is_dir
                || (request.document.is_none()
                    && std::fs::metadata(&request.path).is_ok_and(|metadata| metadata.is_dir()))
        };
        if canceled() {
            return None;
        }
        if is_dir {
            return build_preview_text_with_kind_cancellable(&request.path, true, canceled)
                .map(PreviewBuild::text);
        }
        if request.revalidate {
            if let Some(document) = request
                .document
                .as_ref()
                .filter(|document| document.unchanged(&request.path, canceled))
            {
                return Some(PreviewBuild {
                    preview: String::new(),
                    document: Some(Arc::clone(document)),
                    page_error: None,
                    is_more: false,
                });
            }
        }
        let is_more = request.document.is_some() && !request.revalidate;
        let result =
            if let Some(document) = request.document.as_ref().filter(|_| !request.revalidate) {
                document.read_more(&request.path, canceled)
            } else {
                PagedTextPreview::initial(&request.path, canceled)
            };
        match result {
            Ok(document) => Some(PreviewBuild {
                preview: String::new(),
                document: Some(Arc::new(document)),
                page_error: None,
                is_more,
            }),
            Err(PreviewPageError::Canceled) => None,
            Err(error) => Some(PreviewBuild {
                preview: if is_more {
                    String::new()
                } else {
                    PreviewHeader::read(&request.path, canceled)?
                        .lines()
                        .join("\n")
                },
                document: None,
                page_error: Some(error),
                is_more,
            }),
        }
    })
}

struct PreviewBuild {
    preview: String,
    document: Option<Arc<PagedTextPreview>>,
    page_error: Option<PreviewPageError>,
    is_more: bool,
}

impl PreviewBuild {
    fn text(preview: String) -> Self {
        Self {
            preview,
            document: None,
            page_error: None,
            is_more: false,
        }
    }
}

fn canceled_preview_response(request: PreviewRequest) -> PreviewResponse {
    PreviewResponse {
        request_id: request.request_id,
        path: request.path,
        preview: String::new(),
        canceled: true,
        document: None,
        page_error: None,
        is_more: request.document.is_some() && !request.revalidate,
    }
}

#[cfg(test)]
fn spawn_preview_worker_with(
    shutdown: Arc<AtomicBool>,
    build: impl Fn(&Path, bool, &dyn Fn() -> bool) -> Option<String> + Send + 'static,
) -> (
    Sender<PreviewRequest>,
    Receiver<PreviewResponse>,
    thread::JoinHandle<()>,
) {
    spawn_preview_worker_core(
        shutdown,
        None,
        std::sync::Weak::new(),
        move |request, canceled| {
            build(&request.path, request.is_dir, canceled).map(PreviewBuild::text)
        },
    )
}

fn spawn_preview_worker_core(
    shutdown: Arc<AtomicBool>,
    freshness: Option<Arc<AtomicU64>>,
    repaint: std::sync::Weak<super::bus::ResultRepaint>,
    build: impl Fn(&PreviewRequest, &dyn Fn() -> bool) -> Option<PreviewBuild> + Send + 'static,
) -> (
    Sender<PreviewRequest>,
    Receiver<PreviewResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<PreviewRequest>();
    let (tx_res, rx_res) = mpsc::channel::<PreviewResponse>();
    let handle = thread::spawn(move || {
        let publish = |response: PreviewResponse| {
            let id = response.request_id;
            tx_res.send(response)?;
            if !shutdown.load(Ordering::Acquire) {
                if let Some(wake) = repaint.upgrade() {
                    wake.published(id);
                }
            }
            Ok::<_, mpsc::SendError<PreviewResponse>>(())
        };
        let mut next = None;
        while let Some(mut req) = next.take().or_else(|| rx_req.recv().ok()) {
            if shutdown.load(Ordering::Acquire) {
                break;
            }
            // Bound each drain pass; the builder also notices new requests between I/O calls.
            for _ in 0..64 {
                match rx_req.try_recv() {
                    Ok(newer) => {
                        let old = std::mem::replace(&mut req, newer);
                        if publish(canceled_preview_response(old)).is_err() {
                            return;
                        }
                    }
                    Err(_) => break,
                }
            }
            let newer = std::cell::RefCell::new(None);
            let canceled = || {
                if shutdown.load(Ordering::Acquire) {
                    return true;
                }
                if freshness
                    .as_ref()
                    .is_some_and(|latest| latest.load(Ordering::Acquire) != req.request_id)
                {
                    return true;
                }
                if newer.borrow().is_some() {
                    return true;
                }
                if let Ok(request) = rx_req.try_recv() {
                    *newer.borrow_mut() = Some(request);
                    return true;
                }
                false
            };
            trace_worker_started("preview", req.request_id);
            let preview = build(&req, &canceled);
            let was_canceled = canceled();
            next = newer.into_inner();
            if was_canceled || preview.is_none() {
                info!(
                    flow = "preview",
                    event = "canceled",
                    request_id = req.request_id,
                    "worker request canceled"
                );
                if publish(canceled_preview_response(req)).is_err() {
                    break;
                }
                continue;
            }
            let preview = preview.expect("checked preview");
            info!(flow = "preview", event = "finished", request_id = req.request_id,
                path = %req.path.display(), preview_chars = preview.preview.chars().count(),
                "worker request finished");
            let request_id = req.request_id;
            let path = req.path;
            // Release the continuation input on the worker before its response
            // can be observed and the next request dispatched by the UI.
            drop(req.document);
            if publish(PreviewResponse {
                canceled: false,
                request_id,
                path,
                preview: preview.preview,
                document: preview.document,
                page_error: preview.page_error,
                is_more: preview.is_more,
            })
            .is_err()
            {
                trace_worker_receiver_closed("preview", request_id);
                break;
            }
        }
    });
    (tx_req, rx_res, handle)
}

pub(in crate::app) fn spawn_catalog_worker(
    shutdown: Arc<AtomicBool>,
) -> (
    Sender<CatalogRequest>,
    Receiver<CatalogResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<CatalogRequest>();
    let (tx_res, rx_res) = mpsc::channel::<CatalogResponse>();
    let handle = thread::Builder::new()
        .name("flistwalker-search-catalog".to_string())
        .spawn(move || {
            while let Ok(req) = rx_req.recv() {
                if shutdown.load(Ordering::Relaxed) {
                    break;
                }
                trace_worker_started("search_catalog", req.request_id);
                let result = match req.kind {
                    CatalogRequestKind::Load => load_search_catalog(),
                    CatalogRequestKind::AddNamedRoot { name, path } => {
                        resolve_named_root_path(&path)
                            .and_then(|path| {
                                search_catalog_file_path().map(|catalog_path| (path, catalog_path))
                            })
                            .and_then(|(path, catalog_path)| {
                                update_search_catalog(&catalog_path, |catalog| {
                                    catalog.add_named_root(&name, path)
                                })
                            })
                    }
                    CatalogRequestKind::ReplaceNamedRoot {
                        original_name,
                        name,
                        path,
                    } => resolve_named_root_path(&path)
                        .and_then(|path| {
                            search_catalog_file_path().map(|catalog_path| (path, catalog_path))
                        })
                        .and_then(|(path, catalog_path)| {
                            update_search_catalog(&catalog_path, |catalog| {
                                catalog.replace_named_root(&original_name, &name, path)
                            })
                        }),
                    CatalogRequestKind::RemoveNamedRoot { name } => search_catalog_file_path()
                        .and_then(|catalog_path| {
                            update_search_catalog(&catalog_path, |catalog| {
                                catalog.remove_named_root(&name)
                            })
                        }),
                    CatalogRequestKind::AddPreset {
                        preset,
                        observed_root,
                    } => search_catalog_file_path().and_then(|path| {
                        update_search_catalog(&path, |catalog| {
                            catalog.check_preset_root(&preset, observed_root.as_deref())?;
                            catalog.add_preset(preset)
                        })
                    }),
                    CatalogRequestKind::ReplacePreset {
                        original_name,
                        preset,
                        observed_root,
                    } => search_catalog_file_path().and_then(|path| {
                        update_search_catalog(&path, |catalog| {
                            catalog.check_preset_root(&preset, observed_root.as_deref())?;
                            catalog.replace_preset(&original_name, preset)
                        })
                    }),
                    CatalogRequestKind::RemovePreset { name } => search_catalog_file_path()
                        .and_then(|path| {
                            update_search_catalog(&path, |catalog| catalog.remove_preset(&name))
                        }),
                }
                .map_err(|error| error.to_string());
                if tx_res
                    .send(CatalogResponse {
                        request_id: req.request_id,
                        result,
                    })
                    .is_err()
                {
                    trace_worker_receiver_closed("search_catalog", req.request_id);
                    break;
                }
            }
        })
        .expect("spawn search catalog worker");
    (tx_req, rx_res, handle)
}

pub(in crate::app) fn spawn_kind_resolver_worker(
    offers: super::preview_handoff::Offers,
    shutdown: Arc<AtomicBool>,
    latest_epochs: Arc<Mutex<HashMap<u64, u64>>>,
) -> (
    BoundedSender<KindResolveRequest>,
    Receiver<KindResolveResponse>,
    thread::JoinHandle<()>,
) {
    spawn_kind_resolver_worker_core(
        shutdown,
        latest_epochs,
        Arc::new(resolve_entry_kind),
        offers,
    )
}

#[cfg(test)]
pub(crate) fn spawn_kind_resolver_worker_with(
    shutdown: Arc<AtomicBool>,
    latest_epochs: Arc<Mutex<HashMap<u64, u64>>>,
    resolve: SharedKindResolver,
) -> (
    BoundedSender<KindResolveRequest>,
    Receiver<KindResolveResponse>,
    thread::JoinHandle<()>,
) {
    spawn_kind_resolver_worker_core(shutdown, latest_epochs, resolve, Default::default())
}

fn spawn_kind_resolver_worker_core(
    shutdown: Arc<AtomicBool>,
    latest_epochs: Arc<Mutex<HashMap<u64, u64>>>,
    resolve: SharedKindResolver,
    offers: super::preview_handoff::Offers,
) -> (
    BoundedSender<KindResolveRequest>,
    Receiver<KindResolveResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = bounded_request_channel::<KindResolveRequest>(256);
    let (tx_res, rx_res) = mpsc::channel::<KindResolveResponse>();

    let handle = thread::Builder::new()
        .name("flistwalker-kind-resolver-0".to_string())
        .spawn(move || {
            while let Ok((req, inflight)) = rx_req.recv_tracked() {
                if shutdown.load(Ordering::Relaxed) {
                    trace_worker_snapshot(
                        inflight.load(),
                        "kind_resolver",
                        "terminal",
                        WorkerTraceContext {
                            worker_id: "flistwalker-kind-resolver-0",
                            request_id: None,
                            tab_id: Some(req.tab_id),
                            epoch: Some(req.epoch),
                            outcome: "canceled",
                        },
                    );
                    if tx_res
                        .send(KindResolveResponse {
                            tab_id: req.tab_id,
                            epoch: req.epoch,
                            path: req.path,
                            kind: None,
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                let is_current = latest_epochs
                    .lock()
                    .map(|epochs| epochs.get(&req.tab_id).copied() == Some(req.epoch))
                    .unwrap_or(false);
                let kind = if is_current { resolve(&req.path) } else { None };
                let preview = if kind == Some(EntryKind::file()) {
                    offers.matching_offer(&req, || {
                        !shutdown.load(Ordering::Acquire)
                            && latest_epochs
                                .lock()
                                .is_ok_and(|epochs| epochs.get(&req.tab_id) == Some(&req.epoch))
                    })
                } else {
                    None
                };
                trace_worker_snapshot(
                    inflight.load(),
                    "kind_resolver",
                    "terminal",
                    WorkerTraceContext {
                        worker_id: "flistwalker-kind-resolver-0",
                        request_id: None,
                        tab_id: Some(req.tab_id),
                        epoch: Some(req.epoch),
                        outcome: if is_current { "completed" } else { "stale" },
                    },
                );
                info!(
                    flow = "kind_resolver",
                    event = "finished",
                    tab_id = req.tab_id,
                    epoch = req.epoch,
                    path = %req.path.display(),
                    kind_known = kind.is_some(),
                    "worker request finished"
                );
                if tx_res
                    .send(KindResolveResponse {
                        tab_id: req.tab_id,
                        epoch: req.epoch,
                        path: req.path,
                        kind,
                    })
                    .is_err()
                {
                    warn!(
                        flow = "kind_resolver",
                        event = "receiver_closed",
                        tab_id = req.tab_id,
                        epoch = req.epoch,
                        "worker response receiver closed"
                    );
                    break;
                }
                if let Some(offer) = preview {
                    offer.dispatch();
                }
            }
        })
        .expect("spawn kind resolver worker");

    (tx_req, rx_res, handle)
}

impl FileListInput {
    fn paths<'a>(
        &'a self,
        root: &'a Path,
        canceled: &'a impl Fn() -> bool,
    ) -> Box<dyn Iterator<Item = (&'a Path, u8)> + 'a> {
        match self {
            Self::Paths { entries, .. } => Box::new(entries.rows()),
            Self::Dedicated { entries, .. } => Box::new(
                entries
                    .iter()
                    .map(|e| (e.path(), crate::indexer::kind_code(e.kind))),
            ),
            Self::Walker {
                entries,
                ignore_terms,
                ignore_case,
            } => {
                let paths = entries
                    .iter()
                    .map(|entry| (entry.path(), crate::indexer::kind_code(entry.kind)));
                let Some(terms) = ignore_terms.as_ref().filter(|t| !t.is_empty()) else {
                    return Box::new(paths);
                };
                let matcher = crate::query::CompiledIgnoreTerms::from_rules(terms, *ignore_case);
                let scope = crate::query::QueryScope {
                    root: Some(root),
                    prefer_relative: true,
                    ignore_case: *ignore_case,
                };
                // Return control to the cancellable serializer even if all
                // remaining rows match the ignore list.
                Box::new(paths.filter(move |(path, _)| {
                    canceled() || !matcher.matches_entry(path, scope, || path.is_dir())
                }))
            }
        }
    }
}

fn confirmed_filelist_plan(
    plan: FileListWritePlan,
    request: &FileListRequest,
) -> FileListWritePlan {
    // Switching formats retains existing references. It never grants permission
    // to append new ones, even if a propagation flag is supplied by mistake.
    if request.propagate_to_ancestors && request.phase != FileListRequestPhase::ReplaceTextWithCache
    {
        plan
    } else {
        plan.into_root_only()
    }
}

pub(in crate::app) fn spawn_filelist_worker(
    shutdown: Arc<AtomicBool>,
) -> (
    Sender<FileListRequest>,
    Receiver<FileListResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<FileListRequest>();
    let (tx_res, rx_res) = mpsc::channel::<FileListResponse>();

    #[cfg(test)]
    let setup_cache = crate::indexer::worker_test_cache();
    let handle = thread::spawn(move || {
        #[cfg(test)]
        setup_cache();
        struct PreparedFileListWrite {
            request_id: u64,
            tab_id: u64,
            root: PathBuf,
            plan: FileListWritePlan,
            warnings: crate::indexer::auto::Warnings,
            observed: Option<FileListInput>,
        }

        let mut prepared_write: Option<PreparedFileListWrite> = None;
        while let Ok(mut req) = rx_req.recv() {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            if matches!(req.phase, FileListRequestPhase::Discard) {
                if prepared_write
                    .as_ref()
                    .is_some_and(|prepared| Some(prepared.request_id) == req.prepared_request_id)
                {
                    prepared_write = None;
                }
                continue;
            }
            trace_worker_started("filelist", req.request_id);
            if req.cancel.load(Ordering::Relaxed) {
                if matches!(
                    req.phase,
                    FileListRequestPhase::Write
                        | FileListRequestPhase::WriteFull
                        | FileListRequestPhase::WriteCache
                        | FileListRequestPhase::ReplaceTextWithCache
                ) && prepared_write
                    .as_ref()
                    .is_some_and(|prepared| Some(prepared.request_id) == req.prepared_request_id)
                {
                    prepared_write = None;
                }
                info!(
                    flow = "filelist",
                    event = "canceled",
                    request_id = req.request_id,
                    root = %req.root.display(),
                    "worker request canceled before execution"
                );
                if tx_res
                    .send(FileListResponse::Canceled {
                        request_id: req.request_id,
                        root: req.root.clone(),
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            let cancellation_requested =
                || shutdown.load(Ordering::Relaxed) || req.cancel.load(Ordering::Relaxed);
            let canceled_response = || FileListResponse::Canceled {
                request_id: req.request_id,
                root: req.root.clone(),
            };
            let msg = match req.phase {
                FileListRequestPhase::Preflight => {
                    let Some(entries) = req.entries.take() else {
                        let msg = FileListResponse::Failed {
                            request_id: req.request_id,
                            root: req.root.clone(),
                            error: "FileList preflight snapshot is unavailable".to_string(),
                        };
                        if tx_res.send(msg).is_err() {
                            trace_worker_receiver_closed("filelist", req.request_id);
                            break;
                        }
                        continue;
                    };
                    // A dedicated walk can finish the very first rules load.
                    // Never interpret a failed load as an empty write plan.
                    let (rules, ignore_case) = match &entries {
                        FileListInput::Paths {
                            ignore_terms,
                            ignore_case,
                            ..
                        }
                        | FileListInput::Dedicated {
                            ignore_terms,
                            ignore_case,
                            ..
                        }
                        | FileListInput::Walker {
                            ignore_terms,
                            ignore_case,
                            ..
                        } => (ignore_terms.as_deref(), *ignore_case),
                    };
                    if rules.is_some_and(|rules| rules.unavailable) {
                        if tx_res
                            .send(FileListResponse::Failed {
                                request_id: req.request_id,
                                root: req.root.clone(),
                                error: "Refresh or disable Ignore List before creating FileList"
                                    .into(),
                            })
                            .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    let paths = entries.paths(&req.root, &cancellation_requested);
                    // The normal entries were filtered during finalization. Apply
                    // that same selection to rows recovered from the old list.
                    let partial = req
                        .walked_root
                        .as_ref()
                        .is_some_and(|w| !w.warnings.is_empty());
                    let retained_filter =
                        rules
                            .filter(|terms| partial && !terms.is_empty())
                            .map(|terms| {
                                crate::query::CompiledIgnoreTerms::from_rules(terms, ignore_case)
                            });
                    match plan_walked_rows(
                        &req.root,
                        paths,
                        FileListWriteOptions {
                            allow_root_overwrite: true,
                            propagate_to_ancestors: true,
                        },
                        req.walked_root.as_ref(),
                        &|path| {
                            retained_filter.as_ref().is_none_or(|matcher| {
                                !matcher.matches_entry(
                                    path,
                                    crate::query::QueryScope {
                                        root: Some(&req.root),
                                        prefer_relative: true,
                                        ignore_case,
                                    },
                                    || path.is_dir(),
                                )
                            })
                        },
                        &cancellation_requested,
                    ) {
                        Ok(mut plan) => 'preflight: {
                            if let Err(error) = crate::indexer::auto::set_creation_ignore(
                                &mut plan,
                                rules,
                                ignore_case,
                            ) {
                                break 'preflight FileListResponse::Failed {
                                    request_id: req.request_id,
                                    root: req.root.clone(),
                                    error: error.to_string(),
                                };
                            }
                            let existing_path = plan.existing_output();
                            if partial
                                && existing_path
                                    .as_deref()
                                    .is_some_and(crate::indexer::is_cache_list)
                            {
                                break 'preflight FileListResponse::Failed {
                                    request_id: req.request_id,
                                    root: req.root.clone(),
                                    error: "Incomplete scan. FileList.cache was preserved. Resolve the scan warnings and try again.".into(),
                                };
                            }
                            let ancestor_confirmation_needed = plan
                                .targets()
                                .iter()
                                .any(|target| target.kind == FileListWriteTargetKind::Ancestor);
                            let observed = (existing_path.is_some() && partial).then_some(entries);
                            let auto_update = crate::indexer::auto::creation_enabled(&plan);
                            prepared_write = Some(PreparedFileListWrite {
                                observed,
                                request_id: req.request_id,
                                tab_id: req.tab_id,
                                root: req.root.clone(),
                                plan,
                                warnings: req
                                    .walked_root
                                    .take()
                                    .map(|w| w.warnings)
                                    .unwrap_or_default(),
                            });
                            FileListResponse::PreflightFinished {
                                request_id: req.request_id,
                                root: req.root.clone(),
                                existing_path,
                                auto_update,
                                ancestor_confirmation_needed,
                            }
                        }
                        Err(report) if report.status == FileListWriteStatus::Canceled => {
                            canceled_response()
                        }
                        Err(report) => FileListResponse::Failed {
                            request_id: req.request_id,
                            root: req.root.clone(),
                            error: report.summary(),
                        },
                    }
                }
                FileListRequestPhase::Write
                | FileListRequestPhase::WriteFull
                | FileListRequestPhase::WriteCache
                | FileListRequestPhase::ReplaceTextWithCache => 'write: {
                    let prepared_matches = prepared_write.as_ref().is_some_and(|prepared| {
                        Some(prepared.request_id) == req.prepared_request_id
                            && prepared.tab_id == req.tab_id
                            && path_key(&prepared.root) == path_key(&req.root)
                    });
                    let Some(prepared) = prepared_matches.then(|| prepared_write.take()).flatten()
                    else {
                        let msg = FileListResponse::Failed {
                            request_id: req.request_id,
                            root: req.root.clone(),
                            error: "prepared FileList write plan is unavailable or stale"
                                .to_string(),
                        };
                        break 'write msg;
                    };
                    let replace_text = req.phase == FileListRequestPhase::ReplaceTextWithCache;
                    let cache_only = req.phase == FileListRequestPhase::WriteCache || replace_text;
                    let plan = confirmed_filelist_plan(prepared.plan, &req);
                    let full = req.phase == FileListRequestPhase::WriteFull;
                    let plan = {
                        let prepare = || -> anyhow::Result<_> {
                            let mut plan = plan;
                            anyhow::ensure!(
                                !replace_text || prepared.warnings.is_empty(),
                                "Incomplete scan. FileList.txt was preserved. Resolve the scan warnings and try again."
                            );
                            if full && !prepared.warnings.is_empty() {
                                let observed = prepared
                                    .observed
                                    .as_ref()
                                    .ok_or_else(|| anyhow::anyhow!("Missing preflight rows"))?;
                                plan.use_observed_rows(
                                    observed.paths(&req.root, &cancellation_requested),
                                    &cancellation_requested,
                                )?;
                            }
                            if replace_text {
                                plan.exclude_replaced_text(&cancellation_requested)?;
                            }
                            crate::indexer::auto::creation_plan_cancellable(
                                plan,
                                req.auto_update_change,
                                &cancellation_requested,
                            )
                        };
                        match prepare() {
                            Ok(plan) => plan,
                            Err(_) if cancellation_requested() => break 'write canceled_response(),
                            Err(error) => {
                                break 'write FileListResponse::Failed {
                                    request_id: req.request_id,
                                    root: req.root.clone(),
                                    error: error.to_string(),
                                }
                            }
                        }
                    };
                    drop(prepared.observed);
                    if cache_only {
                        let result = if replace_text {
                            plan.write_cache_replacing_text(&cancellation_requested)
                        } else {
                            plan.write_standalone(&cancellation_requested)
                        };
                        break 'write match result {
                            Ok(()) => FileListResponse::Finished {
                                request_id: req.request_id,
                                root: req.root.clone(),
                                path: plan.root_target().with_file_name("FileList.cache"),
                                cache_skip: None,
                                count: plan.created_entries,
                                warning: if prepared.warnings.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " · {} scan warnings. Only verified entries saved.",
                                        prepared.warnings.len()
                                    )
                                },
                            },
                            Err(report) if report.exit_code() == 130 => canceled_response(),
                            Err(error) => FileListResponse::Failed {
                                request_id: req.request_id,
                                root: req.root.clone(),
                                error: error.summary(),
                            },
                        };
                    }
                    let path = plan.root_target().to_path_buf();
                    let (report, cache_skip) =
                        execute_filelist_write_plan_with_cache(&plan, &cancellation_requested);
                    match report.status {
                        FileListWriteStatus::Completed => {
                            let mut warning = String::new();
                            if !prepared.warnings.is_empty() {
                                warning = format!(
                                    " · {} scan warnings. See File List...",
                                    prepared.warnings.len()
                                );
                                #[cfg(test)]
                                let profile = req.profile;
                                #[cfg(not(test))]
                                let profile = crate::runtime_config::settings_base_dir();
                                let saved = profile
                                    .as_deref()
                                    .ok_or_else(|| anyhow::anyhow!("Settings unavailable"))
                                    .and_then(|profile| {
                                        crate::indexer::auto::save_warnings(
                                            profile,
                                            &path,
                                            prepared.warnings,
                                            full,
                                        )
                                    });
                                if let Err(e) = saved {
                                    warning.push_str(&format!(
                                        " · Could not save warning details: {e}"
                                    ));
                                }
                            }
                            FileListResponse::Finished {
                                warning,
                                request_id: req.request_id,
                                root: req.root.clone(),
                                path,
                                cache_skip,
                                count: plan.created_entries,
                            }
                        }
                        FileListWriteStatus::Canceled if report.exit_code() == 130 => {
                            canceled_response()
                        }
                        FileListWriteStatus::Canceled | FileListWriteStatus::Failed => {
                            FileListResponse::Failed {
                                request_id: req.request_id,
                                root: req.root.clone(),
                                error: report.summary(),
                            }
                        }
                    }
                }
                FileListRequestPhase::Discard => unreachable!("discard handled before execution"),
            };
            match &msg {
                FileListResponse::PreflightFinished {
                    request_id,
                    root,
                    existing_path,
                    ancestor_confirmation_needed,
                    ..
                } => info!(
                    flow = "filelist",
                    event = "preflight_finished",
                    request_id = *request_id,
                    root = %root.display(),
                    existing_path = ?existing_path,
                    ancestor_confirmation_needed = *ancestor_confirmation_needed,
                    "worker preflight finished"
                ),
                FileListResponse::Finished {
                    request_id,
                    root,
                    path,
                    count,
                    cache_skip,
                    ..
                } => info!(
                    flow = "filelist",
                    cache_skip = ?cache_skip,
                    event = "finished",
                    request_id = *request_id,
                    root = %root.display(),
                    path = %path.display(),
                    count = *count,
                    "worker request finished"
                ),
                FileListResponse::Canceled { request_id, root } => info!(
                    flow = "filelist",
                    event = "canceled",
                    request_id = *request_id,
                    root = %root.display(),
                    "worker request canceled"
                ),
                FileListResponse::Failed {
                    request_id,
                    root,
                    error,
                } => warn!(
                    flow = "filelist",
                    event = "failed",
                    request_id = *request_id,
                    root = %root.display(),
                    error = %error,
                    "worker request failed"
                ),
            }
            if tx_res.send(msg).is_err() {
                trace_worker_receiver_closed("filelist", req.request_id);
                break;
            }
        }
    });

    (tx_req, rx_res, handle)
}

pub(in crate::app) fn spawn_action_worker(
    shutdown: Arc<AtomicBool>,
) -> (
    BoundedSender<ActionRequest>,
    Receiver<ActionResponse>,
    Vec<thread::JoinHandle<()>>,
    Arc<ActionFreshnessRegistry>,
) {
    spawn_action_worker_with_reveal(
        shutdown,
        Arc::new(run_action_target),
        Arc::new(run_reveal_target),
    )
}

#[cfg(test)]
pub(crate) fn spawn_action_worker_with(
    shutdown: Arc<AtomicBool>,
    execute: SharedActionExecutor,
) -> (
    BoundedSender<ActionRequest>,
    Receiver<ActionResponse>,
    Vec<thread::JoinHandle<()>>,
    Arc<ActionFreshnessRegistry>,
) {
    let reveal_execute = Arc::clone(&execute);
    spawn_action_worker_with_reveal(
        shutdown,
        execute,
        Arc::new(move |parent, _items| reveal_execute(parent)),
    )
}

type SharedRevealExecutor = Arc<dyn Fn(&Path, &[PathBuf]) -> anyhow::Result<()> + Send + Sync>;

fn spawn_action_worker_with_reveal(
    shutdown: Arc<AtomicBool>,
    execute: SharedActionExecutor,
    reveal: SharedRevealExecutor,
) -> (
    BoundedSender<ActionRequest>,
    Receiver<ActionResponse>,
    Vec<thread::JoinHandle<()>>,
    Arc<ActionFreshnessRegistry>,
) {
    const ACTION_WORKERS: usize = 2;
    const ACTION_QUEUE_CAPACITY: usize = 8;

    let (tx_req, rx_req) = bounded_request_channel::<ActionRequest>(ACTION_QUEUE_CAPACITY);
    let (tx_res, rx_res) = mpsc::channel::<ActionResponse>();
    let rx_req = Arc::new(Mutex::new(rx_req));
    let freshness = Arc::new(ActionFreshnessRegistry::default());
    let mut handles = Vec::with_capacity(ACTION_WORKERS);
    for worker_index in 0..ACTION_WORKERS {
        let shutdown = Arc::clone(&shutdown);
        let execute = Arc::clone(&execute);
        let reveal = Arc::clone(&reveal);
        let tx_res = tx_res.clone();
        let rx_req = Arc::clone(&rx_req);
        let freshness = Arc::clone(&freshness);
        let worker_id = format!("flistwalker-action-{worker_index}");
        let handle = thread::Builder::new()
            .name(worker_id.clone())
            .spawn(move || loop {
                let received = {
                    let receiver = rx_req.lock().expect("action request receiver poisoned");
                    receiver.recv_tracked()
                };
                let Ok((req, inflight)) = received else {
                    break;
                };
                let request_id = req.request_id;
                let _terminal_freshness = ActionFreshnessRevocation {
                    freshness: Arc::clone(&freshness),
                    request_id,
                };
                if shutdown.load(Ordering::Relaxed) {
                    trace_worker_snapshot(
                        inflight.load(),
                        "action",
                        "terminal",
                        WorkerTraceContext {
                            worker_id: &worker_id,
                            request_id: Some(req.request_id),
                            tab_id: None,
                            epoch: None,
                            outcome: "canceled",
                        },
                    );
                    if tx_res
                        .send(ActionResponse {
                            request_id: req.request_id,
                            notice: "Action canceled: application is shutting down".to_string(),
                        })
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                let outcome = run_action_request_with(
                    req,
                    &tx_res,
                    execute.as_ref(),
                    reveal.as_ref(),
                    &shutdown,
                    freshness.as_ref(),
                );
                trace_worker_snapshot(
                    inflight.load(),
                    "action",
                    "terminal",
                    WorkerTraceContext {
                        worker_id: &worker_id,
                        request_id: Some(request_id),
                        tab_id: None,
                        epoch: None,
                        outcome,
                    },
                );
            })
            .expect("spawn action worker");
        handles.push(handle);
    }
    drop(tx_res);

    (tx_req, rx_res, handles, freshness)
}

struct ActionFreshnessRevocation {
    freshness: Arc<ActionFreshnessRegistry>,
    request_id: u64,
}

impl Drop for ActionFreshnessRevocation {
    fn drop(&mut self) {
        self.freshness.invalidate(self.request_id);
    }
}

fn run_action_request_with(
    req: ActionRequest,
    tx_res: &Sender<ActionResponse>,
    execute: &(dyn Fn(&Path) -> anyhow::Result<()> + Send + Sync),
    reveal: &RevealExecutor,
    shutdown: &Arc<AtomicBool>,
    freshness: &ActionFreshnessRegistry,
) -> &'static str {
    trace_worker_started("action", req.request_id);
    let (response, outcome) = process_action_request_with_outcome_and_cancellation(
        req,
        |path| execute(path),
        Some(reveal),
        Arc::clone(shutdown),
        &WorkerActionGuard { freshness },
    );
    info!(
        flow = "action",
        event = "finished",
        request_id = response.request_id,
        "worker request finished"
    );

    let request_id = response.request_id;
    if tx_res.send(response).is_err() {
        trace_worker_receiver_closed("action", request_id);
        "disconnected"
    } else {
        outcome.as_str()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ActionTerminalOutcome {
    Completed,
    Failed,
}

impl ActionTerminalOutcome {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

#[cfg(test)]
pub(crate) fn process_action_request_with(
    req: ActionRequest,
    execute: impl FnMut(&Path) -> anyhow::Result<()>,
) -> ActionResponse {
    process_action_request_with_outcome(req, execute).0
}

#[cfg(test)]
pub(crate) fn process_action_request_with_outcome(
    req: ActionRequest,
    execute: impl FnMut(&Path) -> anyhow::Result<()>,
) -> (ActionResponse, ActionTerminalOutcome) {
    process_action_request_with_outcome_and_cancellation(
        req,
        execute,
        None,
        Arc::new(AtomicBool::new(false)),
        &AlwaysCurrentActionGuard,
    )
}

fn process_action_request_with_outcome_and_cancellation(
    req: ActionRequest,
    execute: impl FnMut(&Path) -> anyhow::Result<()>,
    reveal: Option<&RevealExecutor>,
    cancellation: Arc<AtomicBool>,
    guard: &dyn AuthorizedActionGuard,
) -> (ActionResponse, ActionTerminalOutcome) {
    let request_id = req.request_id;
    let mode = if req.open_parent_for_files {
        AuthorizedActionMode::Reveal
    } else {
        AuthorizedActionMode::ExecuteOrOpen
    };
    let request = AuthorizedActionRequest::new_with_cancellation(
        req.request_id,
        req.root,
        req.paths,
        mode,
        cancellation,
    );
    let backend = WorkerActionBackend {
        execute: Mutex::new(execute),
        reveal,
    };
    let report = execute_authorized_action_request(&request, guard, &backend);
    let outcome = if report.outcome == AuthorizedActionOutcome::Completed {
        ActionTerminalOutcome::Completed
    } else {
        ActionTerminalOutcome::Failed
    };
    (
        ActionResponse {
            request_id,
            notice: action_notice_for_report(&report),
        },
        outcome,
    )
}

struct WorkerActionGuard<'a> {
    freshness: &'a ActionFreshnessRegistry,
}

impl AuthorizedActionGuard for WorkerActionGuard<'_> {
    fn is_current(&self, request_id: u64, trusted_root: &Path) -> bool {
        self.freshness.is_current(request_id, trusted_root)
    }
}

#[cfg(test)]
struct AlwaysCurrentActionGuard;

#[cfg(test)]
impl AuthorizedActionGuard for AlwaysCurrentActionGuard {
    fn is_current(&self, _request_id: u64, _trusted_root: &Path) -> bool {
        true
    }
}

type RevealExecutor = dyn Fn(&Path, &[PathBuf]) -> anyhow::Result<()> + Send + Sync;
struct WorkerActionBackend<'a, F> {
    execute: Mutex<F>,
    reveal: Option<&'a RevealExecutor>,
}

impl<F> WorkerActionBackend<'_, F> {
    fn dispatch(&self, path: &Path) -> anyhow::Result<()>
    where
        F: FnMut(&Path) -> anyhow::Result<()>,
    {
        (self.execute.lock().expect("action executor mutex poisoned"))(path)
    }
}

impl<F> AuthorizedActionBackend for WorkerActionBackend<'_, F>
where
    F: FnMut(&Path) -> anyhow::Result<()>,
{
    fn execute_or_open(&self, path: &Path) -> anyhow::Result<()> {
        self.dispatch(path)
    }

    fn reveal(&self, path: &Path) -> anyhow::Result<()> {
        self.dispatch(path)
    }
    fn reveal_items(&self, parent: &Path, items: &[PathBuf]) -> anyhow::Result<()> {
        match self.reveal {
            Some(reveal) => reveal(parent, items),
            None => self.dispatch(parent),
        }
    }
}

fn action_notice_for_report(report: &AuthorizedActionReport) -> String {
    match report.outcome {
        AuthorizedActionOutcome::Completed => action_notice_for_targets(&report.display_targets),
        AuthorizedActionOutcome::Blocked => {
            action_blocked_notice(report.display_path.as_deref(), report.diagnostic.as_deref())
        }
        AuthorizedActionOutcome::Canceled => "Action canceled".to_string(),
        AuthorizedActionOutcome::Superseded => "Action canceled: request superseded".to_string(),
        AuthorizedActionOutcome::Failed => format!(
            "Action failed: {}",
            report
                .display_path
                .as_deref()
                .map(normalize_path_for_display)
                .unwrap_or_else(|| "selected target".to_string())
        ),
        AuthorizedActionOutcome::PartialFailure => format!(
            "Action failed after launching {} of {} items while opening {}",
            report.completed,
            report.total,
            report
                .display_path
                .as_deref()
                .map(normalize_path_for_display)
                .unwrap_or_else(|| "selected target".to_string())
        ),
    }
}

fn action_blocked_notice(display_path: Option<&Path>, diagnostic: Option<&str>) -> String {
    match (display_path, diagnostic) {
        (Some(path), Some(diagnostic)) => format!(
            "Action blocked: {}: {diagnostic}",
            normalize_path_for_display(path)
        ),
        (Some(path), None) => format!("Action blocked: {}", normalize_path_for_display(path)),
        (None, Some(diagnostic)) => format!("Action blocked: {diagnostic}"),
        (None, None) => "Action blocked".to_string(),
    }
}

#[cfg(not(test))]
fn run_action_target(path: &Path) -> anyhow::Result<()> {
    execute_or_open(path)
}

#[cfg(test)]
fn run_action_target(_path: &Path) -> anyhow::Result<()> {
    // GUI shortcut / action worker tests only need request/notice behavior.
    // Avoid spawning xdg-open/open during test runs so stderr stays clean.
    Ok(())
}

pub(in crate::app) fn spawn_sort_metadata_worker(
    shutdown: Arc<AtomicBool>,
    repaint: std::sync::Weak<super::bus::ResultRepaint>,
) -> (
    Sender<SortMetadataRequest>,
    Receiver<SortMetadataResponse>,
    thread::JoinHandle<()>,
) {
    spawn_sort_metadata_worker_with(shutdown, repaint, || {})
}

pub(in crate::app) fn spawn_sort_metadata_worker_with(
    shutdown: Arc<AtomicBool>,
    repaint: std::sync::Weak<super::bus::ResultRepaint>,
    before_receive: impl FnOnce() + Send + 'static,
) -> (
    Sender<SortMetadataRequest>,
    Receiver<SortMetadataResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<SortMetadataRequest>();
    let (tx_res, rx_res) = mpsc::channel::<SortMetadataResponse>();

    let handle = thread::spawn(move || {
        before_receive();
        // FIFO across tabs. Only a replacement for the same owner may
        // invalidate a request, including while its metadata is being read.
        'requests: while let Ok(req) = rx_req.recv() {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            if req.route.strong_count() == 0 {
                continue;
            }
            trace_worker_started("sort_metadata", req.request_id);

            let mut entries = Vec::with_capacity(req.paths.len());
            for path in req.paths {
                if shutdown.load(Ordering::Relaxed) {
                    return;
                }
                if req.route.strong_count() == 0 {
                    continue 'requests;
                }
                let metadata = std::fs::metadata(&path)
                    .ok()
                    .map(|meta| {
                        let size_bytes = meta.is_file().then_some(meta.len());
                        SortMetadata {
                            modified: meta.modified().ok(),
                            created: meta.created().ok(),
                            size_bytes,
                        }
                    })
                    .unwrap_or_default();
                entries.push((path, metadata));
            }
            if req.route.strong_count() == 0 || shutdown.load(Ordering::Acquire) {
                continue;
            }
            info!(
                flow = "sort_metadata",
                event = "finished",
                request_id = req.request_id,
                entry_count = entries.len(),
                mode = ?req.mode,
                "worker request finished"
            );

            if tx_res
                .send(SortMetadataResponse {
                    request_id: req.request_id,
                    entries,
                    mode: req.mode,
                })
                .is_err()
            {
                trace_worker_receiver_closed("sort_metadata", req.request_id);
                break;
            }
            if !shutdown.load(Ordering::Acquire) {
                if let Some(wake) = repaint.upgrade() {
                    wake.sort_published(&req.route);
                }
            }
        }
    });

    (tx_req, rx_res, handle)
}

pub(in crate::app) fn spawn_update_worker(
    shutdown: Arc<AtomicBool>,
) -> (
    Sender<UpdateRequest>,
    Receiver<UpdateResponse>,
    thread::JoinHandle<()>,
) {
    let (tx_req, rx_req) = mpsc::channel::<UpdateRequest>();
    let (tx_res, rx_res) = mpsc::channel::<UpdateResponse>();

    let handle = thread::spawn(move || {
        while let Ok(req) = rx_req.recv() {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }

            match &req.kind {
                UpdateRequestKind::Check => {
                    info!(
                        flow = "update",
                        event = "check_started",
                        request_id = req.request_id,
                        "worker request started"
                    );
                }
                UpdateRequestKind::DownloadAndApply { candidate, .. } => {
                    info!(
                        flow = "update",
                        event = "install_started",
                        request_id = req.request_id,
                        target_version = %candidate.target_version,
                        "worker request started"
                    );
                }
            }

            let response = match req.kind {
                UpdateRequestKind::Check => {
                    match crate::updater::check_for_update_with_control(req.control.as_ref()) {
                        Ok(Some(candidate)) => UpdateResponse::Available {
                            request_id: req.request_id,
                            candidate: Box::new(candidate),
                        },
                        Ok(None) => UpdateResponse::UpToDate {
                            request_id: req.request_id,
                        },
                        Err(_) if req.control.cancel_requested() => UpdateResponse::Canceled {
                            request_id: req.request_id,
                        },
                        Err(err) => UpdateResponse::CheckFailed {
                            request_id: req.request_id,
                            error: format!("Update check failed: {err}"),
                        },
                    }
                }
                UpdateRequestKind::DownloadAndApply {
                    ref current_exe, ..
                } if crate::updater::check_install_idle(current_exe).is_err() => {
                    UpdateResponse::RecoveryRequired {
                        request_id: req.request_id,
                        error: "Cannot verify that the installation is idle.".into(),
                    }
                }
                UpdateRequestKind::DownloadAndApply {
                    candidate,
                    current_exe,
                } => match crate::updater::prepare_and_start_update_with_control(
                    candidate.as_ref(),
                    &current_exe,
                    crate::updater::UpdateRestartMode::Gui,
                    req.control.as_ref(),
                ) {
                    Ok(()) => UpdateResponse::ApplyStarted {
                        request_id: req.request_id,
                        target_version: candidate.target_version.clone(),
                    },
                    Err(_) if req.control.cancel_requested() => UpdateResponse::Canceled {
                        request_id: req.request_id,
                    },
                    Err(err)
                        if err.is::<crate::updater::TransactionBlocked>()
                            || crate::updater::check_install_idle(&current_exe).is_err() =>
                    {
                        UpdateResponse::RecoveryRequired {
                            request_id: req.request_id,
                            error: err.to_string(),
                        }
                    }
                    Err(err) => UpdateResponse::Failed {
                        request_id: req.request_id,
                        error: format!("Update failed: {err}"),
                    },
                },
            };

            match &response {
                UpdateResponse::UpToDate { request_id } => {
                    info!(
                        flow = "update",
                        event = "check_finished_up_to_date",
                        request_id = *request_id,
                        "worker request finished"
                    );
                }
                UpdateResponse::Available {
                    request_id,
                    candidate,
                } => {
                    info!(
                        flow = "update",
                        event = "check_finished_available",
                        request_id = *request_id,
                        target_version = %candidate.target_version,
                        "worker request finished"
                    );
                }
                UpdateResponse::ApplyStarted {
                    request_id,
                    target_version,
                } => {
                    info!(
                        flow = "update",
                        event = "install_finished_apply_started",
                        request_id = *request_id,
                        target_version = %target_version,
                        "worker request finished"
                    );
                }
                UpdateResponse::CheckFailed { request_id, error } => {
                    warn!(
                        flow = "update",
                        event = "check_failed",
                        request_id = *request_id,
                        error = %error,
                        "worker request failed"
                    );
                }
                UpdateResponse::RecoveryRequired { request_id, error }
                | UpdateResponse::Failed { request_id, error } => {
                    warn!(
                        flow = "update",
                        event = "install_failed",
                        request_id = *request_id,
                        error = %error,
                        "worker request failed"
                    );
                }
                UpdateResponse::Canceled { request_id } => {
                    info!(
                        flow = "update",
                        event = "canceled",
                        request_id = *request_id,
                        "worker request finished"
                    );
                }
            }

            if tx_res.send(response).is_err() {
                trace_worker_receiver_closed("update", req.request_id);
                break;
            }
        }
    });

    (tx_req, rx_res, handle)
}

#[cfg(test)]
mod filelist_worker_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    static ROOT_SEQUENCE: AtomicUsize = AtomicUsize::new(0);

    fn test_root(label: &str) -> PathBuf {
        let sequence = ROOT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "flistwalker-{label}-{}-{sequence}",
            std::process::id()
        ))
    }

    fn request(
        request_id: u64,
        tab_id: u64,
        root: PathBuf,
        phase: FileListRequestPhase,
        entries: Option<Vec<PathBuf>>,
        prepared_request_id: Option<u64>,
        canceled: bool,
    ) -> FileListRequest {
        FileListRequest {
            profile: None,
            walked_root: root
                .canonicalize()
                .ok()
                .and_then(|p| crate::indexer::WalkedRoot::capture(&p).ok()),
            request_id,
            tab_id,
            root,
            entries: entries.map(FileListInput::from),
            prepared_request_id,
            phase,
            auto_update_change: None,
            propagate_to_ancestors: false,
            cancel: Arc::new(AtomicBool::new(canceled)),
        }
    }

    fn stop_worker(
        shutdown: &Arc<AtomicBool>,
        tx: Sender<FileListRequest>,
        handle: thread::JoinHandle<()>,
    ) {
        shutdown.store(true, Ordering::Release);
        drop(tx);
        handle.join().expect("join FileList worker");
    }

    #[test]
    fn filelist_worker_rejects_root_retargeted_between_walk_and_preflight() {
        let top = test_root("walker-link-race");
        let root = top.join("chosen");
        let old = top.join("a");
        let new = top.join("b");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        let link = |target: &Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &root).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&root)
                .arg(target)
                .status()
                .unwrap()
                .success());
        };
        link(&old);
        let preflight = request(
            1,
            9,
            root.clone(),
            FileListRequestPhase::Preflight,
            Some(vec![root.join("private.txt")]),
            None,
            false,
        );
        #[cfg(unix)]
        std::fs::remove_file(&root).unwrap();
        #[cfg(windows)]
        std::fs::remove_dir(&root).unwrap();
        link(&new);
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));
        tx.send(preflight).unwrap();
        let response = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        stop_worker(&shutdown, tx, handle);
        assert!(!new.join("FileList.txt").exists());
        #[cfg(windows)]
        std::fs::remove_dir(&root).unwrap();
        std::fs::remove_dir_all(top).unwrap();
        assert!(
            matches!(response, FileListResponse::Failed { error, .. } if error.contains("Walker root changed") && error.contains("Refresh Index"))
        );
    }

    #[test]
    fn tc_165_worker_cache_only_honors_parent_choice_when_enabling_auto_update() {
        use FileListRequestPhase::{ReplaceTextWithCache, WriteCache};
        let top = test_root("cache-parent-choice");
        let parent = top.join("parent");
        let child = parent.join("child");
        std::fs::create_dir_all(&child).unwrap();
        let top = top.canonicalize().unwrap();
        let child = child.canonicalize().unwrap();
        let text = parent.join("FileList.txt");
        std::fs::write(&text, "original\n").unwrap();
        let entry = child.join("one");
        std::fs::write(&entry, []).unwrap();
        for (phase, propagate, append) in [
            (WriteCache, false, false),
            (ReplaceTextWithCache, true, false),
            (WriteCache, true, true),
        ] {
            let plan = crate::indexer::plan_filelist_write_cancellable_with_ancestor_boundary(
                &child,
                std::slice::from_ref(&entry),
                FileListWriteOptions {
                    allow_root_overwrite: true,
                    propagate_to_ancestors: true,
                },
                &top,
                &|| false,
            )
            .unwrap();
            let mut write = request(2, 9, child.clone(), phase, None, Some(1), false);
            write.propagate_to_ancestors = propagate;
            write.auto_update_change = Some(true);
            let plan = confirmed_filelist_plan(plan, &write);
            assert_eq!(
                plan.targets()
                    .iter()
                    .any(|target| target.kind == FileListWriteTargetKind::Ancestor),
                append
            );
            if append {
                let plan = crate::indexer::auto::creation_plan_cancellable(
                    plan,
                    write.auto_update_change,
                    &|| false,
                )
                .unwrap();
                plan.write_standalone(&|| false).unwrap();
            }
        }
        assert_eq!(
            std::fs::read_to_string(text).unwrap().replace('\\', "/"),
            "original\nchild/FileList.cache\n"
        );
        assert!(!child.join("FileList.txt").exists());
        let saved = crate::indexer::auto::run(
            &child.join("FileList.cache"),
            &top.join("profile"),
            crate::indexer::auto::Action::Inspect,
            &|| false,
        )
        .unwrap();
        assert!(saved.info.enabled && !saved.info.paused);
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn tc_165_worker_cache_only_checks_consent_and_never_writes_text() {
        let root = test_root("worker-cache-only");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let cache = root.join("FileList.cache");
        let text = root.join("FileList.txt");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));
        let run = |id, phase, previous: Option<u64>| {
            tx.send(request(
                id,
                9,
                root.clone(),
                phase,
                previous.is_none().then(|| vec![root.join("entry.txt")]),
                previous,
                false,
            ))
            .unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        use FileListRequestPhase::{Preflight, WriteCache};
        use FileListResponse::{Failed, Finished, PreflightFinished};
        assert!(matches!(
            run(1, Preflight, None),
            PreflightFinished {
                existing_path: None,
                ..
            }
        ));
        assert!(
            matches!(run(2, WriteCache, Some(1)), Finished { path, count: 1, .. } if path == cache)
        );
        assert!(cache.is_file() && !text.exists());
        assert!(
            matches!(run(3, Preflight, None), PreflightFinished { existing_path: Some(path), .. } if path == cache)
        );
        std::fs::write(&cache, b"unrelated").unwrap();
        assert!(matches!(run(4, WriteCache, Some(3)), Failed { .. }));
        assert_eq!(std::fs::read(&cache).unwrap(), b"unrelated");
        assert!(!text.exists());
        std::fs::remove_file(&cache).unwrap();
        assert!(matches!(
            run(5, Preflight, None),
            PreflightFinished {
                existing_path: None,
                ..
            }
        ));
        std::fs::write(&text, b"keep").unwrap();
        assert!(matches!(run(6, WriteCache, Some(5)), Failed { .. }));
        assert_eq!(std::fs::read(&text).unwrap(), b"keep");
        assert!(!cache.exists());
        stop_worker(&shutdown, tx, handle);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tc_165_worker_replaces_text_only_after_confirmation_and_complete_scan() {
        use FileListRequestPhase::{Preflight, ReplaceTextWithCache, WriteCache};
        use FileListResponse::{Failed, Finished, PreflightFinished};
        let root = test_root("worker-cache-replaces-text");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let list = root.join("FileList.txt");
        let cache = root.join("FileList.cache");
        std::fs::write(&list, "old\n").unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(shutdown.clone());
        for (id, phase, partial) in [
            (1, WriteCache, false),
            (3, ReplaceTextWithCache, true),
            (5, ReplaceTextWithCache, false),
        ] {
            let mut pre = request(
                id,
                9,
                root.clone(),
                Preflight,
                Some(vec![root.join("new")]),
                None,
                false,
            );
            if partial {
                pre.walked_root
                    .as_mut()
                    .unwrap()
                    .warnings
                    .push(crate::indexer::auto::Warning {
                        path: "blocked".into(),
                        reason: "denied".into(),
                    });
            }
            tx.send(pre).unwrap();
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                PreflightFinished { existing_path: Some(path), .. } if path == list));
            tx.send(request(
                id + 1,
                9,
                root.clone(),
                phase,
                None,
                Some(id),
                false,
            ))
            .unwrap();
            let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if partial || phase == WriteCache {
                assert!(matches!(result, Failed { .. }));
                assert_eq!(std::fs::read_to_string(&list).unwrap(), "old\n");
                assert!(!cache.exists());
            } else {
                assert!(matches!(result, Finished { path, .. } if path == cache));
                assert!(!list.exists());
                assert_eq!(
                    crate::indexer::build_index(&root, true, true, true).unwrap(),
                    [root.join("new")]
                );
            }
        }
        stop_worker(&shutdown, tx, handle);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn filelist_worker_preflight_then_write_owns_snapshot_until_normal_completion() {
        let root = test_root("worker-owned-normal");
        std::fs::create_dir_all(&root).expect("create root");
        let entry = root.join("entry.txt");
        std::fs::write(&entry, "entry").expect("write entry");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));

        tx.send(request(
            1,
            9,
            root.clone(),
            FileListRequestPhase::Preflight,
            Some(vec![entry]),
            None,
            false,
        ))
        .expect("send preflight");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("preflight response"),
            FileListResponse::PreflightFinished { request_id: 1, .. }
        ));
        tx.send(request(
            2,
            9,
            root.clone(),
            FileListRequestPhase::Write,
            None,
            Some(1),
            false,
        ))
        .expect("send write");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("write response"),
            FileListResponse::Finished {
                cache_skip: None,
                request_id: 2,
                count: 1,
                ..
            }
        ));

        stop_worker(&shutdown, tx, handle);
        assert!(root.join("FileList.cache").is_file());
        std::fs::write(root.join("late.txt"), "").unwrap();
        std::fs::remove_file(root.join("FileList.txt")).unwrap();
        assert_eq!(
            crate::indexer::build_index(&root, true, true, true).unwrap(),
            [root.canonicalize().unwrap().join("entry.txt")]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tc_165_full_rebuild_omits_old_entries_and_rechecks_the_prepared_target() {
        for (full, edited) in [(false, false), (true, false), (true, true)] {
            let root = test_root("full-rebuild");
            std::fs::create_dir_all(&root).unwrap();
            let list = root.join("FileList.txt");
            std::fs::write(&list, "blocked/secret\n").unwrap();
            let shutdown = Arc::new(AtomicBool::new(false));
            let (tx, rx, handle) = spawn_filelist_worker(shutdown.clone());
            let mut pre = request(
                1,
                9,
                root.clone(),
                FileListRequestPhase::Preflight,
                Some(vec![root.join("visible")]),
                None,
                false,
            );
            pre.walked_root
                .as_mut()
                .unwrap()
                .warnings
                .push(crate::indexer::auto::Warning {
                    path: "blocked".into(),
                    reason: "denied".into(),
                });
            tx.send(pre).unwrap();
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(3)).unwrap(),
                FileListResponse::PreflightFinished {
                    existing_path: Some(_),
                    ..
                }
            ));
            if edited {
                std::fs::write(&list, "other\n").unwrap();
            }
            let mut write = request(
                2,
                9,
                root.clone(),
                if full {
                    FileListRequestPhase::WriteFull
                } else {
                    FileListRequestPhase::Write
                },
                None,
                Some(1),
                false,
            );
            write.profile = Some(root.join("settings"));
            tx.send(write).unwrap();
            let response = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            stop_worker(&shutdown, tx, handle);
            let text = std::fs::read_to_string(list).unwrap().replace('\\', "/");
            if edited {
                assert!(matches!(response, FileListResponse::Failed { .. }));
                assert_eq!(text, "other\n");
            } else {
                assert!(matches!(response, FileListResponse::Finished { .. }));
                assert!(text.contains("visible"));
                assert_eq!(text.contains("blocked/secret"), !full);
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn filelist_worker_reports_saved_count_on_overwrite() {
        let root = test_root("worker-overwrite-count");
        std::fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        std::fs::write(&list, "old.txt\n").unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));

        let overwrite = |id, managed: bool, names: &[&str], expected: &[&str]| {
            let paths = names.iter().map(|name| root.join(name)).collect();
            tx.send(request(
                id,
                9,
                root.clone(),
                FileListRequestPhase::Preflight,
                Some(paths),
                None,
                false,
            ))
            .unwrap();
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                FileListResponse::PreflightFinished {
                    existing_path: Some(_),
                    ..
                }
            ));
            let mut write = request(
                id + 1,
                9,
                root.clone(),
                FileListRequestPhase::Write,
                None,
                Some(id),
                false,
            );
            write.auto_update_change = managed.then_some(true);
            tx.send(write).unwrap();
            let FileListResponse::Finished { count, .. } =
                rx.recv_timeout(Duration::from_secs(5)).unwrap()
            else {
                panic!("overwrite failed for request {id}");
            };
            let text = std::fs::read_to_string(&list).unwrap();
            let saved: Vec<_> = text
                .lines()
                .filter(|line| !line.starts_with("#@FlistWalker "))
                .collect();
            assert_eq!(saved, expected);
            assert_eq!(count, saved.len(), "overwrite of {names:?}");
        };

        let list_and_entry = &["one", "FileList.txt"];
        overwrite(1, false, list_and_entry, list_and_entry);
        overwrite(3, false, &["one", "one"], &["one"]);
        // Enable at write time, then inherit the stored policy on later writes.
        overwrite(5, true, list_and_entry, &["one"]);
        overwrite(
            7,
            false,
            &[
                "one",
                "two",
                "FileList.txt",
                ".filelist-auto.guard",
                ".filelist-auto.checked",
            ],
            &["one", "two"],
        );
        overwrite(9, false, &["FileList.txt", ".filelist-auto.guard"], &[]);

        stop_worker(&shutdown, tx, handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tc_237_filelist_worker_creates_and_replaces_cache_from_walker() {
        let top = test_root("worker-walker-cache");
        let root = top.join("selected");
        let physical = top.join("physical");
        std::fs::create_dir_all(&physical).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&physical, &root).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&root)
            .arg(&physical)
            .status()
            .unwrap()
            .success());
        let store = top.join("private");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = crate::indexer::with_test_filelist_cache(&store, || {
            spawn_filelist_worker(Arc::clone(&shutdown))
        });
        let mut previous = Vec::new();
        for id in [1, 3] {
            let mut entries = (0..10000)
                .map(|i| {
                    crate::app::Entry::file(
                        root.join("files")
                            .join(format!("sample_{id}_{i:06}_photo.jpg")),
                    )
                })
                .collect::<Vec<_>>();
            entries.push(crate::app::Entry::file(root.join("#notes")));
            let mut preflight = request(
                id,
                9,
                root.clone(),
                FileListRequestPhase::Preflight,
                None,
                None,
                false,
            );
            preflight.entries = Some(FileListInput::Walker {
                entries: Arc::new(entries),
                ignore_terms: None,
                ignore_case: false,
            });
            tx.send(preflight).unwrap();
            assert!(
                matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(),FileListResponse::PreflightFinished{existing_path,..} if existing_path.is_some()==(id==3))
            );
            tx.send(request(
                id + 1,
                9,
                root.clone(),
                FileListRequestPhase::Write,
                None,
                Some(id),
                false,
            ))
            .unwrap();
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(10)).unwrap(),
                FileListResponse::Finished {
                    cache_skip: None,
                    count: 10001,
                    ..
                }
            ));
            let slots = std::fs::read_dir(&store)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect::<Vec<_>>();
            assert_eq!(slots.len(), 1);
            let cache = std::fs::read(&slots[0]).unwrap();
            assert_ne!(cache, previous);
            previous = cache;
            let list = root.join("FileList.txt");
            assert!(previous.len() < list.metadata().unwrap().len() as usize);
            let paths = crate::indexer::with_test_filelist_cache(&store, || {
                crate::indexer::test_cached_paths(&list, &root)
            });
            assert_eq!(paths.len(), 10001);
            assert_eq!(paths[10000], root.join("#notes"));
            crate::indexer::with_test_filelist_cache(&store, || {
                let mut hints = Vec::new();
                let mut capacity = None;
                crate::indexer::FileListSelection::stream_hierarchy_level(
                    &list,
                    &root,
                    (true, true),
                    crate::indexer::MaxDepth::unlimited(),
                    || false,
                    |row| match row {
                        crate::indexer::FileListRow::CacheCapacity { rows, projected } => {
                            assert!(!projected);
                            assert!(hints.is_empty());
                            assert!(capacity.replace(rows).is_none());
                        }
                        crate::indexer::FileListRow::Entry(_, kind) => hints.push(kind),
                        crate::indexer::FileListRow::NestedReference => unreachable!(),
                    },
                )
                .unwrap();
                assert_eq!(capacity, Some(paths.len()));
                assert_eq!(hints.len(), paths.len());
                assert!(hints.iter().all(Option::is_some), "Walker kinds were lost");
            });
            assert_eq!(
                paths[0],
                root.join("files")
                    .join(format!("sample_{id}_000000_photo.jpg"))
            );
        }
        stop_worker(&shutdown, tx, handle);
        #[cfg(windows)]
        std::fs::remove_dir(&root).unwrap();
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn tc_238_worker_preserves_creation_ignore_rules_for_updates() -> anyhow::Result<()> {
        use crate::indexer::auto::{run, Action};
        use FileListRequestPhase::{Preflight, Write, WriteCache};
        use FileListResponse::{Finished, PreflightFinished};
        for walker in [false, true] {
            let top = test_root("worker-ignore");
            let root = top.join("root");
            std::fs::create_dir_all(&root)?;
            let root = root.canonicalize()?;
            let keep = root.join("keep");
            std::fs::write(&keep, "")?;
            let shutdown = Arc::new(AtomicBool::new(false));
            let (tx, rx, handle) = spawn_filelist_worker(shutdown.clone());
            let mut pre = request(1, 9, root.clone(), Preflight, None, None, false);
            let entries = vec![crate::app::Entry::file(keep.clone())];
            let ignore_terms = Some(Arc::new(crate::ignore_list::IgnoreRules::from(vec![
                "skip".into(),
            ])));
            pre.entries = Some(if walker {
                FileListInput::Walker {
                    entries: Arc::new(entries),
                    ignore_terms,
                    ignore_case: true,
                }
            } else {
                FileListInput::Dedicated {
                    entries,
                    ignore_terms,
                    ignore_case: false,
                }
            });
            tx.send(pre).unwrap();
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(5))?,
                PreflightFinished { .. }
            ));
            let phase = if walker { WriteCache } else { Write };
            let mut write = request(2, 9, root.clone(), phase, None, Some(1), false);
            write.auto_update_change = Some(true);
            tx.send(write).unwrap();
            let Finished { path, .. } = rx.recv_timeout(Duration::from_secs(5))? else {
                panic!("Could not create FileList");
            };
            stop_worker(&shutdown, tx, handle);

            // A different PC has no access to the original GUI's active rules.
            let peer = top.join("peer");
            let expected = run(&path, &peer, Action::Inspect, &|| false)?.info;
            for name in ["new", "skip", "SKIP-other"] {
                std::fs::write(root.join(name), "")?;
            }
            run(
                &path,
                &peer,
                Action::Update {
                    now: true,
                    expected,
                },
                &|| false,
            )?;
            let rows = crate::indexer::build_index(&root, true, true, true)?;
            assert!(rows.contains(&keep) && rows.contains(&root.join("new")));
            assert!(!rows.contains(&root.join("skip")));
            assert_eq!(rows.contains(&root.join("SKIP-other")), !walker);
            std::fs::remove_dir_all(top)?;
        }
        Ok(())
    }

    #[test]
    fn tc_238_overwrite_publishes_shared_settings_with_list() {
        check_shared_settings(FileListRequestPhase::Write);
    }

    #[test]
    fn tc_238_cache_only_preserves_shared_settings_through_recreation_and_text_conversion() {
        check_shared_settings(FileListRequestPhase::WriteCache);
    }

    fn check_shared_settings(write: FileListRequestPhase) {
        use crate::indexer::auto::{run, Action};
        use FileListRequestPhase::{Preflight, Write, WriteCache};
        use FileListResponse::{Failed, Finished, PreflightFinished};
        let cache = write == WriteCache;
        let top = test_root(if cache {
            "create-shared-cache"
        } else {
            "create-shared-settings"
        });
        let root = top.join("root");
        let profile = top.join("settings");
        let peer = top.join("peer");
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let text = root.join("FileList.txt");
        let list = if cache {
            root.join("FileList.cache")
        } else {
            text.clone()
        };
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));
        let send = |id, phase, change| {
            let mut req = request(
                id,
                1,
                root.clone(),
                phase,
                (phase == Preflight).then(|| vec![root.join(format!("entry-{id}"))]),
                (phase != Preflight).then_some(id - 1),
                false,
            );
            req.profile = Some(profile.clone());
            req.auto_update_change = change;
            tx.send(req).unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        let prepare = |id, enabled| {
            assert!(matches!(send(id, Preflight, None),
                PreflightFinished { auto_update: Some(actual), .. } if actual == enabled));
        };
        let inspect = |pc: &Path| run(&list, pc, Action::Inspect, &|| false).unwrap().info;
        prepare(1, false);
        assert!(matches!(send(2, write, Some(true)), Finished { path, .. } if path == list));
        assert_eq!(text.exists(), !cache);
        let expected = inspect(&peer);
        assert!(expected.enabled && !expected.paused);
        prepare(3, true);
        // A peer's edit after preflight must not be undone by the pending overwrite.
        run(
            &list,
            &peer,
            Action::SetInterval { hours: 7, expected },
            &|| false,
        )
        .unwrap();
        let changed = std::fs::read(&list).unwrap();
        assert!(matches!(send(4, write, Some(false)), Failed { .. }));
        assert_eq!(std::fs::read(&list).unwrap(), changed);

        let assert_text = |enabled: bool, id| {
            let body = std::fs::read_to_string(&text).unwrap();
            assert!(body.contains(&format!("#@FlistWalker AutoUpdate={enabled}\n")));
            assert!(body.contains("#@FlistWalker UpdateInterval=7h\n"));
            assert!(body.ends_with(&format!("entry-{id}\n")));
        };
        for (id, change, initial, enabled) in [
            (5, Some(false), true, false),
            (7, None, false, false),
            (11, Some(true), false, true),
            (13, None, true, true),
        ] {
            prepare(id, initial);
            assert!(matches!(
                send(id + 1, write, change),
                Finished { count: 1, .. }
            ));
            if cache {
                assert!(!text.exists());
            } else {
                assert_text(enabled, id);
            }
            for pc in [&profile, &peer] {
                let info = inspect(pc);
                assert_eq!((info.enabled, info.hours, info.paused), (enabled, 7, false));
            }
            if cache && change.is_none() {
                // Both formats must reflect the new walk, even after the text is removed.
                prepare(id + 2, enabled);
                assert!(
                    matches!(send(id + 3, Write, None), Finished { path, cache_skip: None, .. } if path == text)
                );
                assert_text(enabled, id + 2);
                std::fs::remove_file(&text).unwrap();
                let info = inspect(&peer);
                assert_eq!((info.enabled, info.hours), (enabled, 7));
                assert_eq!(
                    crate::indexer::build_index(&root, true, true, true).unwrap(),
                    [root.join(format!("entry-{}", id + 2))]
                );
            }
        }
        assert!(!profile.join("filelist-writers").exists());
        stop_worker(&shutdown, tx, handle);
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn filelist_worker_write_rejects_target_created_after_preflight() {
        let root = test_root("worker-preflight-target-race");
        std::fs::create_dir_all(&root).expect("create root");
        let entry = root.join("entry.txt");
        std::fs::write(&entry, "entry").expect("write entry");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));

        tx.send(request(
            31,
            6,
            root.clone(),
            FileListRequestPhase::Preflight,
            Some(vec![entry]),
            None,
            false,
        ))
        .expect("send preflight");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("preflight response"),
            FileListResponse::PreflightFinished {
                request_id: 31,
                existing_path: None,
                ..
            }
        ));

        let raced_target = root.join("FileList.txt");
        std::fs::write(&raced_target, "external-content\n").expect("create raced target");
        tx.send(request(
            32,
            6,
            root.clone(),
            FileListRequestPhase::Write,
            None,
            Some(31),
            false,
        ))
        .expect("send write");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("write response"),
            FileListResponse::Failed { request_id: 32, .. }
        ));
        assert_eq!(
            std::fs::read_to_string(&raced_target).expect("read raced target"),
            "external-content\n"
        );

        stop_worker(&shutdown, tx, handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn filelist_worker_discard_releases_prepared_snapshot_before_write() {
        let root = test_root("worker-owned-discard");
        std::fs::create_dir_all(&root).expect("create root");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));

        tx.send(request(
            11,
            4,
            root.clone(),
            FileListRequestPhase::Preflight,
            Some(vec![root.join("entry.txt")]),
            None,
            false,
        ))
        .expect("send preflight");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("preflight response"),
            FileListResponse::PreflightFinished { request_id: 11, .. }
        ));
        tx.send(request(
            11,
            0,
            PathBuf::new(),
            FileListRequestPhase::Discard,
            None,
            Some(11),
            false,
        ))
        .expect("discard prepared snapshot");
        tx.send(request(
            12,
            4,
            root.clone(),
            FileListRequestPhase::Write,
            None,
            Some(11),
            false,
        ))
        .expect("send stale write");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("stale response"),
            FileListResponse::Failed { request_id: 12, .. }
        ));

        stop_worker(&shutdown, tx, handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn filelist_worker_canceled_write_releases_prepared_snapshot() {
        let root = test_root("worker-owned-cancel");
        std::fs::create_dir_all(&root).expect("create root");
        let shutdown = Arc::new(AtomicBool::new(false));
        let (tx, rx, handle) = spawn_filelist_worker(Arc::clone(&shutdown));

        tx.send(request(
            21,
            5,
            root.clone(),
            FileListRequestPhase::Preflight,
            Some(vec![root.join("entry.txt")]),
            None,
            false,
        ))
        .expect("send preflight");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("preflight response"),
            FileListResponse::PreflightFinished { request_id: 21, .. }
        ));
        tx.send(request(
            22,
            5,
            root.clone(),
            FileListRequestPhase::Write,
            None,
            Some(21),
            true,
        ))
        .expect("send canceled write");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("canceled response"),
            FileListResponse::Canceled { request_id: 22, .. }
        ));
        tx.send(request(
            23,
            5,
            root.clone(),
            FileListRequestPhase::Write,
            None,
            Some(21),
            false,
        ))
        .expect("send repeated write");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("missing snapshot response"),
            FileListResponse::Failed { request_id: 23, .. }
        ));

        stop_worker(&shutdown, tx, handle);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod preview_cancellation_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn preview_worker_replaces_inflight_directory_without_publishing_stale_text() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (tx, rx, handle) =
            spawn_preview_worker_with(Arc::clone(&shutdown), move |path, _, canceled| {
                if path == Path::new("slow") {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    while !canceled() {
                        thread::yield_now();
                    }
                    return None;
                }
                Some("latest preview".into())
            });
        tx.send(PreviewRequest {
            revalidate: false,
            request_id: 1,
            path: "slow".into(),
            is_dir: true,
            document: None,
        })
        .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        tx.send(PreviewRequest {
            revalidate: false,
            request_id: 2,
            path: "latest".into(),
            is_dir: true,
            document: None,
        })
        .unwrap();
        tx.send(PreviewRequest {
            revalidate: false,
            request_id: 3,
            path: "latest".into(),
            is_dir: true,
            document: None,
        })
        .unwrap();
        release_tx.send(()).unwrap();
        let canceled = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(canceled.request_id, 1);
        assert!(canceled.canceled);
        let drained = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(drained.request_id, 2);
        assert!(drained.canceled);
        let response = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(response.request_id, 3);
        assert!(!response.canceled);
        assert_eq!(response.preview, "latest preview");
        assert!(rx.try_recv().is_err());
        shutdown.store(true, Ordering::Release);
        drop(tx);
        handle.join().unwrap();
    }
}

#[cfg(not(test))]
fn run_reveal_target(parent: &Path, items: &[PathBuf]) -> anyhow::Result<()> {
    crate::actions::reveal_items(parent, items)
}
#[cfg(test)]
fn run_reveal_target(_parent: &Path, _items: &[PathBuf]) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod reveal_dispatch_tests {
    use super::*;
    #[test]
    fn tc_050_worker_dispatches_reveal_with_all_items_and_keeps_open_separate() {
        let root = std::env::temp_dir().join("flistwalker-worker-reveal-dispatch");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        let files = vec![root.join("a 日本語 &.txt"), root.join("b,%.txt")];
        for file in &files {
            std::fs::write(file, "x").unwrap();
        }
        let selections = Arc::new(Mutex::new(Vec::new()));
        let recorded_selections = Arc::clone(&selections);
        let reveal = move |parent: &Path, items: &[PathBuf]| {
            recorded_selections
                .lock()
                .unwrap()
                .push((parent.to_path_buf(), items.to_vec()));
            Ok(())
        };
        let mut opens = Vec::new();
        let mut paths = files.clone();
        paths.push(root.join("folder"));
        let (response, outcome) = process_action_request_with_outcome_and_cancellation(
            ActionRequest {
                request_id: 850,
                root: root.clone(),
                paths,
                open_parent_for_files: true,
            },
            |path| {
                opens.push(path.to_path_buf());
                Ok(())
            },
            Some(&reveal),
            Arc::new(AtomicBool::new(false)),
            &AlwaysCurrentActionGuard,
        );
        assert_eq!(
            outcome,
            ActionTerminalOutcome::Completed,
            "{}",
            response.notice
        );
        let canonical = root.canonicalize().unwrap();
        assert_eq!(
            *selections.lock().unwrap(),
            vec![(
                canonical.clone(),
                files
                    .iter()
                    .map(|p| canonical.join(p.file_name().unwrap()))
                    .collect()
            )]
        );
        assert_eq!(opens, vec![canonical.join("folder")]);
        std::fs::remove_dir_all(root).unwrap();
    }
}

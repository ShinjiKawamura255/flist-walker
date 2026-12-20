use super::channel::BoundedSender;
use super::protocol::{
    ActionRequest, ActionResponse, CatalogRequest, CatalogResponse, FileListRequest,
    FileListResponse, KindResolveRequest, KindResolveResponse, PreviewRequest, PreviewResponse,
    RootValidationRequest, RootValidationResponse, SortMetadataRequest, SortMetadataResponse,
    UpdateRequest, UpdateResponse,
};
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, OnceLock, RwLock};

/// Search watches the visible request and preview the occupied worker slot.
/// Shown sorts already have a live route
/// per tab. Repaints carry no payload; the GUI still validates each reply.
#[derive(Default)]
pub(in crate::app) struct ResultRepaint {
    context: OnceLock<egui::Context>,
    visible: AtomicU64,
}

impl ResultRepaint {
    pub(in crate::app) fn attach(&self, ctx: &egui::Context) {
        self.context.get_or_init(|| ctx.clone());
    }

    pub(in crate::app) fn watch(&self, request: Option<u64>) {
        // Both request counters start at one. Tab changes can restore an older ID.
        self.visible.store(request.unwrap_or(0), Ordering::Release);
    }

    pub(in crate::app) fn published(&self, id: u64) {
        if self.visible.load(Ordering::Acquire) == id {
            self.request_frame();
        }
    }

    pub(in crate::app) fn sort_published(&self, route: &std::sync::Weak<()>) {
        // Recheck after send: a tab can be closed, superseded or already settled.
        if route.strong_count() != 0 {
            self.request_frame();
        }
    }

    pub(in crate::app) fn request_frame(&self) {
        if let Some(ctx) = self.context.get() {
            // egui coalesces immediate requests for the same viewport.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }
}

#[derive(Default)]
pub(in crate::app) struct ActionFreshnessRegistry {
    active: RwLock<HashMap<u64, PathBuf>>,
}

impl ActionFreshnessRegistry {
    pub(in crate::app) fn activate(&self, request_id: u64, trusted_root: &Path) -> bool {
        let Ok(mut active) = self.active.write() else {
            return false;
        };
        active.insert(request_id, trusted_root.to_path_buf());
        true
    }

    pub(in crate::app) fn is_current(&self, request_id: u64, trusted_root: &Path) -> bool {
        self.active.read().ok().is_some_and(|active| {
            active
                .get(&request_id)
                .is_some_and(|root| root == trusted_root)
        })
    }

    pub(in crate::app) fn invalidate(&self, request_id: u64) {
        if let Ok(mut active) = self.active.write() {
            active.remove(&request_id);
        }
    }

    pub(in crate::app) fn invalidate_all(&self) {
        if let Ok(mut active) = self.active.write() {
            active.clear();
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn active_count(&self) -> usize {
        self.active.read().map_or(0, |active| active.len())
    }
}

pub(super) fn allocate_request_id(next_request_id: &mut u64) -> u64 {
    let request_id = *next_request_id;
    *next_request_id = next_request_id.saturating_add(1);
    request_id
}

fn begin_request(
    next_request_id: &mut u64,
    pending_request_id: &mut Option<u64>,
    in_progress: &mut bool,
) -> u64 {
    let request_id = allocate_request_id(next_request_id);
    *pending_request_id = Some(request_id);
    *in_progress = true;
    request_id
}

fn clear_request(pending_request_id: &mut Option<u64>, in_progress: &mut bool) {
    *pending_request_id = None;
    *in_progress = false;
}

pub(in crate::app) struct PreviewWorkerBus {
    pub(in crate::app) repaint: Arc<ResultRepaint>,
    pub(in crate::app) offers: super::preview_handoff::Offers,
    pub(in crate::app) offer: Option<Arc<super::preview_handoff::Offer>>,
    pub(in crate::app) tx: Sender<PreviewRequest>,
    pub(in crate::app) rx: Receiver<PreviewResponse>,
    pub(in crate::app) next_request_id: u64,
    pub(in crate::app) pending_request_id: Option<u64>,
    pub(in crate::app) in_progress: bool,
    pub(in crate::app) freshness: Arc<AtomicU64>,
    pub(in crate::app) worker_inflight_request_id: Option<u64>,
    pub(in crate::app) worker_input_document_bytes: usize,
    pub(in crate::app) latest_request: Option<PreviewRequest>,
}

impl PreviewWorkerBus {
    pub(in crate::app) fn begin_request(&mut self) -> u64 {
        self.finish_offer(false);
        begin_request(
            &mut self.next_request_id,
            &mut self.pending_request_id,
            &mut self.in_progress,
        )
    }

    pub(in crate::app) fn clear_request(&mut self) {
        self.finish_offer(false);
        clear_request(&mut self.pending_request_id, &mut self.in_progress);
    }

    pub(in crate::app) fn queue_request(
        &mut self,
        request: PreviewRequest,
    ) -> Result<Option<PreviewRequest>, PreviewRequest> {
        self.freshness.store(request.request_id, Ordering::Release);
        if self.worker_inflight_request_id.is_some() {
            return Ok(self.latest_request.replace(request));
        }
        self.send_to_worker(request)?;
        Ok(None)
    }

    fn send_to_worker(&mut self, request: PreviewRequest) -> Result<(), PreviewRequest> {
        let request_id = request.request_id;
        let input_bytes = request
            .document
            .as_ref()
            .map_or(0, |document| document.capacity_bytes());
        // A canceled response still frees the single slot for the next page.
        // Watch it before send, even if the builder finishes immediately.
        self.repaint.watch(Some(request_id));
        if let Err(error) = self.tx.send(request) {
            self.repaint.watch(None);
            return Err(error.0);
        }
        self.worker_inflight_request_id = Some(request_id);
        self.worker_input_document_bytes = input_bytes;
        Ok(())
    }

    pub(in crate::app) fn settle_response(
        &mut self,
        request_id: u64,
    ) -> Result<(), PreviewRequest> {
        if self.worker_inflight_request_id != Some(request_id) {
            return Ok(());
        }
        self.repaint.watch(None);
        self.worker_inflight_request_id = None;
        self.worker_input_document_bytes = 0;
        if let Some(request) = self.latest_request.take() {
            self.send_to_worker(request)?;
        }
        Ok(())
    }
}

pub(in crate::app) struct ActionWorkerBus {
    pub(in crate::app) tx: BoundedSender<ActionRequest>,
    pub(in crate::app) rx: Receiver<ActionResponse>,
    pub(in crate::app) next_request_id: u64,
    pub(in crate::app) pending_request_id: Option<u64>,
    pub(in crate::app) in_progress: bool,
    pub(in crate::app) freshness: Arc<ActionFreshnessRegistry>,
}

impl ActionWorkerBus {
    pub(in crate::app) fn allocate_request_id(&mut self) -> u64 {
        allocate_request_id(&mut self.next_request_id)
    }

    pub(in crate::app) fn prepare_request(&self, request_id: u64, trusted_root: &Path) -> bool {
        self.freshness.activate(request_id, trusted_root)
    }

    pub(in crate::app) fn accept_request(&mut self, request_id: u64) {
        if let Some(previous) = self
            .pending_request_id
            .filter(|previous| *previous != request_id)
        {
            self.freshness.invalidate(previous);
        }
        self.pending_request_id = Some(request_id);
        self.in_progress = true;
    }

    pub(in crate::app) fn invalidate_request(&self, request_id: u64) {
        self.freshness.invalidate(request_id);
    }

    pub(in crate::app) fn finish_request(&self, request_id: u64) {
        self.freshness.invalidate(request_id);
    }

    pub(in crate::app) fn clear_request(&mut self) {
        if let Some(request_id) = self.pending_request_id {
            self.freshness.invalidate(request_id);
        }
        clear_request(&mut self.pending_request_id, &mut self.in_progress);
    }

    pub(in crate::app) fn invalidate_all(&self) {
        self.freshness.invalidate_all();
    }
}

pub(in crate::app) struct SortWorkerBus {
    pub(in crate::app) repaint: Arc<ResultRepaint>,
    pub(in crate::app) tx: Sender<SortMetadataRequest>,
    pub(in crate::app) rx: Receiver<SortMetadataResponse>,
    pub(in crate::app) next_request_id: u64,
    pub(in crate::app) pending_request_id: Option<u64>,
    pub(in crate::app) in_progress: bool,
    pub(in crate::app) pending_total_match_count: Option<usize>,
}

impl SortWorkerBus {
    pub(in crate::app) fn begin_request(&mut self) -> u64 {
        self.pending_total_match_count = None;
        begin_request(
            &mut self.next_request_id,
            &mut self.pending_request_id,
            &mut self.in_progress,
        )
    }

    pub(in crate::app) fn clear_request(&mut self) {
        clear_request(&mut self.pending_request_id, &mut self.in_progress);
        self.pending_total_match_count = None;
    }
}

pub(in crate::app) struct KindWorkerBus {
    pub(in crate::app) tx: BoundedSender<KindResolveRequest>,
    pub(in crate::app) rx: Receiver<KindResolveResponse>,
}

pub(in crate::app) struct FileListWorkerBus {
    pub(in crate::app) tx: Sender<FileListRequest>,
    pub(in crate::app) rx: Receiver<FileListResponse>,
}

pub(in crate::app) struct UpdateWorkerBus {
    pub(in crate::app) tx: Sender<UpdateRequest>,
    pub(in crate::app) rx: Receiver<UpdateResponse>,
}

pub(in crate::app) struct CatalogWorkerBus {
    pub(in crate::app) tx: Sender<CatalogRequest>,
    pub(in crate::app) rx: Receiver<CatalogResponse>,
    pub(in crate::app) next_request_id: u64,
    pub(in crate::app) pending_request_id: Option<u64>,
    pub(in crate::app) in_progress: bool,
}

pub(in crate::app) struct RootValidationWorkerBus {
    pub(in crate::app) tx: Sender<RootValidationRequest>,
    pub(in crate::app) rx: Receiver<RootValidationResponse>,
    pub(in crate::app) next_request_id: u64,
    pub(in crate::app) pending_request_id: Option<u64>,
    pub(in crate::app) in_progress: bool,
}

impl RootValidationWorkerBus {
    pub(in crate::app) fn begin_request(&mut self) -> u64 {
        begin_request(
            &mut self.next_request_id,
            &mut self.pending_request_id,
            &mut self.in_progress,
        )
    }

    pub(in crate::app) fn clear_request(&mut self) {
        clear_request(&mut self.pending_request_id, &mut self.in_progress);
    }
}

impl CatalogWorkerBus {
    pub(in crate::app) fn begin_request(&mut self) -> u64 {
        begin_request(
            &mut self.next_request_id,
            &mut self.pending_request_id,
            &mut self.in_progress,
        )
    }

    pub(in crate::app) fn clear_request(&mut self) {
        clear_request(&mut self.pending_request_id, &mut self.in_progress);
    }
}

pub(in crate::app) struct WorkerBus {
    pub(in crate::app) config_open: super::config_open::ConfigOpenService,
    pub(in crate::app) config_settings: super::config_settings::ConfigSettingsService,
    pub(in crate::app) preview: PreviewWorkerBus,
    pub(in crate::app) action: ActionWorkerBus,
    pub(in crate::app) sort: SortWorkerBus,
    pub(in crate::app) kind: KindWorkerBus,
    pub(in crate::app) filelist: FileListWorkerBus,
    pub(in crate::app) update: UpdateWorkerBus,
    pub(in crate::app) catalog: CatalogWorkerBus,
    pub(in crate::app) root_validation: RootValidationWorkerBus,
}

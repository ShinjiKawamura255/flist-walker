//! Reserve the idle preview lane for one selected row. The kind worker only
//! forwards a regular file, and never reads the body or waits for the UI.
use super::bus::PreviewWorkerBus;
use super::protocol::{KindResolveRequest, PreviewRequest};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc::Sender, Arc, Mutex, Weak};

#[derive(Clone, Default)]
pub(in crate::app) struct Offers(Arc<Mutex<Weak<Offer>>>);

pub(in crate::app) struct Offer {
    tab_id: u64,
    epoch: u64,
    path: PathBuf,
    pub(in crate::app) id: u64,
    tx: Sender<PreviewRequest>,
    taken: AtomicBool,
}

impl Offer {
    pub(in crate::app) fn matches(&self, tab_id: u64, epoch: u64, path: &Path) -> bool {
        self.tab_id == tab_id && self.epoch == epoch && self.path == path
    }

    pub(super) fn dispatch(&self) {
        // Only commit the slot after the kind reply has been sent and the
        // request is built. If the UI gets there first it dispatches normally.
        let request = PreviewRequest {
            request_id: self.id,
            revalidate: true,
            path: self.path.clone(),
            is_dir: false,
            document: None,
        };
        if !self.taken.swap(true, Ordering::AcqRel) {
            // A closed receiver is settled by the normal preview disconnect path.
            let _ = self.tx.send(request);
        }
    }
}

impl Offers {
    pub(super) fn matching_offer(
        &self,
        req: &KindResolveRequest,
        current: impl FnOnce() -> bool,
    ) -> Option<Arc<Offer>> {
        let offer = self.0.lock().ok()?.upgrade()?;
        if offer.matches(req.tab_id, req.epoch, &req.path) && current() {
            Some(offer)
        } else {
            None
        }
    }
}

impl PreviewWorkerBus {
    pub(in crate::app) fn offer_preview(&mut self, tab_id: u64, epoch: u64, path: &Path) {
        if self.worker_inflight_request_id.is_some()
            || self.latest_request.is_some()
            || self.offer.is_some()
        {
            return;
        }
        // Never wait on the worker. A missed handoff uses the ordinary kind reply.
        let Ok(mut slot) = self.offers.0.try_lock() else {
            return;
        };
        let id = super::bus::allocate_request_id(&mut self.next_request_id);
        let offer = Arc::new(Offer {
            tab_id,
            epoch,
            path: path.to_owned(),
            id,
            tx: self.tx.clone(),
            taken: AtomicBool::new(false),
        });
        self.freshness.store(id, Ordering::Release);
        self.repaint.watch(Some(id));
        *slot = Arc::downgrade(&offer);
        self.worker_inflight_request_id = Some(id);
        self.offer = Some(offer);
    }

    // Only one side can take an offer. Even a canceled request that was
    // claimed must settle before the next request may enter the worker.
    pub(in crate::app) fn finish_offer(&mut self, accept: bool) -> Option<u64> {
        let offer = self.offer.take()?;
        let sent = offer.taken.swap(true, Ordering::AcqRel);
        if self.worker_inflight_request_id != Some(offer.id) {
            return None;
        }
        if !sent {
            self.repaint.watch(None);
            self.worker_inflight_request_id = None;
            return None;
        }
        if !accept {
            self.freshness.store(u64::MAX, Ordering::Release);
            return None;
        }
        self.pending_request_id = Some(offer.id);
        self.in_progress = true;
        Some(offer.id)
    }
}

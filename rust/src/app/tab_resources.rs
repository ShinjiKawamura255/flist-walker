use super::tab_state::{
    TabBuildPayload, TabCommittedPayload, TabResourceState, TabResourceTransition,
};
use super::{
    AppTabState, BackgroundIndexFilterScratch, BackgroundIndexFinalizeScratch,
    BackgroundIndexState, FlistWalkerApp, IndexEntry, PendingBackgroundIndexFinalize,
};
use crate::ui_model::PagedTextPreview;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, TryLockError, Weak};
use std::thread;
use std::time::Duration;

#[cfg(test)]
static RECLAIM_DROP_OBSERVER: std::sync::OnceLock<std::sync::Mutex<Option<ReclaimDropObserver>>> =
    std::sync::OnceLock::new();
#[cfg(test)]
static RECLAIM_DROP_OBSERVER_TEST_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();

#[cfg(test)]
#[derive(Debug)]
struct ReclaimDropProbe(Option<mpsc::Sender<String>>);

#[cfg(test)]
struct ReclaimDropObserver {
    sender: mpsc::Sender<String>,
    capture_thread: thread::ThreadId,
}

#[cfg(test)]
impl ReclaimDropProbe {
    fn capture() -> Self {
        let capture_thread = thread::current().id();
        let sender = RECLAIM_DROP_OBSERVER
            .get_or_init(|| std::sync::Mutex::new(None))
            .lock()
            .ok()
            .and_then(|observer| {
                observer.as_ref().and_then(|observer| {
                    (observer.capture_thread == capture_thread).then(|| observer.sender.clone())
                })
            });
        Self(sender)
    }
}

#[cfg(test)]
impl Drop for ReclaimDropProbe {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let name = thread::current().name().unwrap_or("unnamed").to_string();
            let _ = sender.send(name);
        }
    }
}

#[cfg(test)]
pub(super) fn set_reclaim_drop_observer(sender: Option<mpsc::Sender<String>>) {
    if let Ok(mut observer) = RECLAIM_DROP_OBSERVER
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
    {
        *observer = sender.map(|sender| ReclaimDropObserver {
            sender,
            capture_thread: thread::current().id(),
        });
    }
}

#[cfg(test)]
pub(super) fn lock_reclaim_drop_observer_for_test() -> std::sync::MutexGuard<'static, ()> {
    RECLAIM_DROP_OBSERVER_TEST_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) const TAB_RESOURCE_CACHE_MAX_COUNT: usize = 2;
pub(super) const TAB_RESOURCE_CACHE_MAX_WEIGHT: usize = 1_000_000;
pub(super) const TAB_RESOURCE_CACHE_HARD_MAX_COUNT: usize = 3;
pub(super) const TAB_RESOURCE_CACHE_HARD_MAX_WEIGHT: usize = 4_000_000;
pub(super) const TAB_RECENT_INACTIVE_ENGAGEMENT_THRESHOLD: Duration = Duration::from_secs(2);
pub(super) const TAB_RECENT_INACTIVE_GRACE: Duration = Duration::from_secs(30);
pub(super) const TAB_RESOURCE_RECLAIMER_CAPACITY: usize = 4;
pub(super) const PREVIEW_DOCUMENT_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(super) const PREVIEW_RETIREMENT_MAX_BYTES: usize = 40 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct RetiredTabResources {
    #[cfg(test)]
    _drop_probe: ReclaimDropProbe,
    control: TabHeavyControlPayload,
    build: TabBuildPayload,
    committed: TabCommittedPayload,
    // A deferred root change discards both the old tab and a new result.
    // Either can own a full kind index. Retire them in one slot.
    pub(super) finalization: Option<Box<PendingBackgroundIndexFinalize>>,
}

#[derive(Debug)]
struct TabHeavyControlPayload {
    resource_state: TabResourceState,
    build_reclaim_pending: bool,
    build_reclaim_request_id: Option<u64>,
    pending_index_entries_request_id: Option<u64>,
    kind_resolution_epoch: u64,
    kind_resolution_in_progress: bool,
    results_compacted: bool,
}

impl RetiredTabResources {
    pub(super) fn is_empty(&self) -> bool {
        self.finalization.is_none() && self.build.is_empty() && self.committed.is_empty()
    }
}

pub(super) struct RetiredActiveResources {
    // During an automatic reload the old hints index the old rows. Admit
    // both to the same retirement slot, or restore both on backpressure.
    previous_build: Option<Box<TabBuildPayload>>,
    committed: TabCommittedPayload,
}

pub(super) struct RetainedActiveResultSnapshot {
    results: Option<Vec<(PathBuf, f64)>>,
    preview: String,
    preview_document: Option<Arc<PagedTextPreview>>,
    preview_display_id: u64,
    preview_page_error: Option<crate::ui_model::PreviewPageError>,
    preview_stale: bool,
    total_match_count: usize,
    current_row: Option<usize>,
}

pub(super) struct RetiredIndexBuildResources {
    #[cfg(test)]
    _drop_probe: ReclaimDropProbe,
    build: TabBuildPayload,
    routing: RetiredRoutingPayload,
}

#[derive(Default)]
struct RetiredRoutingPayload {
    background_states: Vec<(u64, BackgroundIndexState)>,
    background_finalizations: Vec<(u64, PendingBackgroundIndexFinalize)>,
    background_finalize_scratch: Vec<BackgroundIndexFinalizeScratch>,
    background_filter_scratch: Vec<BackgroundIndexFilterScratch>,
    mailboxes: Vec<(u64, Arc<super::index_mailbox::IndexResponseMailbox>)>,
    stale_index_entries: Vec<IndexEntry>,
    filelist_snapshots: Vec<super::FileListInput>,
}

impl RetiredIndexBuildResources {
    fn swap_filelist_scratch(&mut self, build: &mut TabBuildPayload) {
        std::mem::swap(
            &mut self.build.incremental_filtered_entries,
            &mut build.incremental_filtered_entries,
        );
        std::mem::swap(
            &mut self.build.entry_kind_cache.hints,
            &mut build.entry_kind_cache.hints,
        );
    }

    pub(super) fn from_incremental_filter(entries: Vec<crate::app::Entry>) -> Self {
        let mut resources = Self::empty();
        resources.build.incremental_filtered_entries = entries;
        resources
    }

    pub(super) fn take_incremental_filter(&mut self) -> Vec<crate::app::Entry> {
        std::mem::take(&mut self.build.incremental_filtered_entries)
    }

    pub(super) fn from_active_filter(
        state: super::active_filter::ActiveFilterContinuation,
    ) -> Self {
        let mut resources = Self::empty();
        resources.build.active_filter = Some(state);
        resources
    }

    pub(super) fn take_active_filter(&mut self) -> super::active_filter::ActiveFilterContinuation {
        self.build
            .active_filter
            .take()
            .expect("active filter retirement")
    }

    pub(super) fn empty() -> Self {
        Self {
            #[cfg(test)]
            _drop_probe: ReclaimDropProbe::capture(),
            build: TabBuildPayload::default(),
            routing: RetiredRoutingPayload::default(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.build.is_empty() && self.routing.is_empty()
    }

    pub(super) fn set_background_states(&mut self, states: Vec<(u64, BackgroundIndexState)>) {
        self.routing.background_states = states;
    }

    pub(super) fn take_background_states(&mut self) -> Vec<(u64, BackgroundIndexState)> {
        std::mem::take(&mut self.routing.background_states)
    }

    pub(super) fn set_background_finalizations(
        &mut self,
        states: Vec<(u64, PendingBackgroundIndexFinalize)>,
    ) {
        self.routing.background_finalizations = states;
    }

    pub(super) fn take_background_finalizations(
        &mut self,
    ) -> Vec<(u64, PendingBackgroundIndexFinalize)> {
        std::mem::take(&mut self.routing.background_finalizations)
    }

    pub(super) fn set_background_finalize_scratch(
        &mut self,
        scratch: Vec<BackgroundIndexFinalizeScratch>,
    ) {
        self.routing.background_finalize_scratch = scratch;
    }

    pub(super) fn take_background_finalize_scratch(
        &mut self,
    ) -> Vec<BackgroundIndexFinalizeScratch> {
        std::mem::take(&mut self.routing.background_finalize_scratch)
    }

    pub(super) fn set_background_filter_scratch(
        &mut self,
        scratch: Vec<BackgroundIndexFilterScratch>,
    ) {
        self.routing.background_filter_scratch = scratch;
    }

    pub(super) fn take_background_filter_scratch(&mut self) -> Vec<BackgroundIndexFilterScratch> {
        std::mem::take(&mut self.routing.background_filter_scratch)
    }

    pub(super) fn set_mailboxes(
        &mut self,
        mailboxes: Vec<(u64, Arc<super::index_mailbox::IndexResponseMailbox>)>,
    ) {
        self.routing.mailboxes = mailboxes;
    }

    pub(super) fn take_mailboxes(
        &mut self,
    ) -> Vec<(u64, Arc<super::index_mailbox::IndexResponseMailbox>)> {
        std::mem::take(&mut self.routing.mailboxes)
    }

    pub(super) fn mailbox_handles(&self) -> Vec<Arc<super::index_mailbox::IndexResponseMailbox>> {
        self.routing
            .mailboxes
            .iter()
            .map(|(_, mailbox)| Arc::clone(mailbox))
            .collect()
    }

    #[cfg(test)]
    pub(super) fn rejected_rows_for_test(&self) -> (&[IndexEntry], &[crate::app::Entry]) {
        (
            &self.routing.stale_index_entries,
            &self.build.incremental_filtered_entries,
        )
    }
    pub(super) fn set_stale_index_entries(&mut self, entries: Vec<IndexEntry>) {
        self.routing.stale_index_entries = entries;
    }

    pub(super) fn push_filelist_snapshot(&mut self, paths: super::FileListInput) {
        self.routing.filelist_snapshots.push(paths);
    }
}

impl RetiredActiveResources {
    pub(super) fn is_empty(&self) -> bool {
        self.previous_build.is_none() && self.committed.is_empty()
    }

    pub(super) fn take_visible_result_snapshot(
        &mut self,
        preserve_results: bool,
    ) -> RetainedActiveResultSnapshot {
        // Preview belongs to the selected tab/path, not the replaced index allocation.
        // Move it out before retirement so revalidation can keep all loaded pages.
        RetainedActiveResultSnapshot {
            results: preserve_results.then(|| std::mem::take(&mut self.committed.results)),
            preview: std::mem::take(&mut self.committed.preview),
            preview_document: self.committed.preview_document.take(),
            preview_display_id: self.committed.preview_display_id,
            preview_page_error: self.committed.preview_page_error.take(),
            preview_stale: std::mem::take(&mut self.committed.preview_stale),
            total_match_count: self.committed.total_match_count,
            current_row: preserve_results
                .then(|| self.committed.current_row.take())
                .flatten(),
        }
    }

    pub(super) fn restore_visible_result_snapshot(
        &mut self,
        snapshot: RetainedActiveResultSnapshot,
    ) {
        snapshot.restore_into(&mut self.committed);
    }
}

impl RetainedActiveResultSnapshot {
    pub(super) fn restore_into(self, committed: &mut TabCommittedPayload) {
        debug_assert!(committed.preview_document.is_none());
        committed.preview = self.preview;
        committed.preview_document = self.preview_document;
        committed.preview_display_id = self.preview_display_id;
        committed.preview_page_error = self.preview_page_error;
        committed.preview_stale = self.preview_stale;
        if let Some(results) = self.results {
            committed.results = results;
            committed.total_match_count = self.total_match_count;
            committed.current_row = self.current_row;
        }
    }
}

impl RetiredRoutingPayload {
    fn is_empty(&self) -> bool {
        self.background_states.capacity() == 0
            && self
                .background_states
                .iter()
                .all(|(_, state)| state.entries.capacity() == 0)
            && self.background_finalizations.capacity() == 0
            && self
                .background_finalizations
                .iter()
                .all(|(_, state)| state.heavy_resource_weight() == 0)
            && self.background_finalize_scratch.capacity() == 0
            && self
                .background_finalize_scratch
                .iter()
                .all(|scratch| scratch.heavy_resource_weight() == 0)
            && self.background_filter_scratch.capacity() == 0
            && self
                .background_filter_scratch
                .iter()
                .all(|scratch| scratch.heavy_resource_weight() == 0)
            && self
                .mailboxes
                .iter()
                .all(|(_, mailbox)| !mailbox.has_payload())
            && self.stale_index_entries.capacity() == 0
            && self.filelist_snapshots.capacity() == 0
    }
}

enum ReclaimPayload {
    Tab(Box<RetiredTabResources>),
    TabBatch(Vec<RetiredTabResources>),
    Active(Box<RetiredActiveResources>),
    IndexBuild(Box<RetiredIndexBuildResources>),
    Preview(Arc<PagedTextPreview>),
}

impl ReclaimPayload {
    fn preview_allocations(&self) -> Vec<(usize, usize)> {
        let mut allocations = Vec::new();
        let mut count = |document: Option<&Arc<PagedTextPreview>>| {
            if let Some(document) = document {
                let identity = Arc::as_ptr(document) as usize;
                if !allocations.iter().any(|(known, _)| *known == identity) {
                    allocations.push((identity, document.capacity_bytes()));
                }
            }
        };
        match self {
            Self::Tab(resources) => count(resources.committed.preview_document.as_ref()),
            Self::TabBatch(resources) => {
                for tab in resources {
                    count(tab.committed.preview_document.as_ref());
                }
            }
            Self::Active(resources) => count(resources.committed.preview_document.as_ref()),
            Self::IndexBuild(_) => {}
            Self::Preview(document) => count(Some(document)),
        }
        allocations
    }
}

#[derive(Default)]
struct PreviewRetirementLedger {
    allocations: Mutex<HashMap<usize, (usize, usize)>>,
    bytes: AtomicUsize,
}

impl PreviewRetirementLedger {
    fn try_reserve(&self, resources: &ReclaimPayload) -> bool {
        // Index retirement and the following tab retirement can overlap.
        // Empty payloads consume a queue slot but no preview budget.
        let payload_allocations = resources.preview_allocations();
        if payload_allocations.is_empty() {
            return true;
        }
        let mut allocations = match self.allocations.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        let addition = payload_allocations
            .iter()
            .filter(|(identity, _)| !allocations.contains_key(identity))
            .try_fold(0usize, |sum, (_, size)| sum.checked_add(*size));
        let Some(next) =
            addition.and_then(|addition| self.bytes.load(Ordering::Relaxed).checked_add(addition))
        else {
            return false;
        };
        if next > PREVIEW_RETIREMENT_MAX_BYTES {
            return false;
        }
        for (identity, size) in payload_allocations {
            let entry = allocations.entry(identity).or_insert((size, 0));
            debug_assert_eq!(entry.0, size);
            entry.1 += 1;
        }
        self.bytes.store(next, Ordering::Release);
        true
    }

    fn release(&self, payload_allocations: &[(usize, usize)]) {
        if payload_allocations.is_empty() {
            return;
        }
        let mut allocations = self
            .allocations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut released = 0usize;
        for &(identity, size) in payload_allocations {
            let Some((known_size, count)) = allocations.get_mut(&identity) else {
                unreachable!("preview retirement allocation missing");
            };
            debug_assert_eq!(*known_size, size);
            *count -= 1;
            if *count == 0 {
                allocations.remove(&identity);
                released += size;
            }
        }
        let remaining = self.bytes.load(Ordering::Relaxed) - released;
        self.bytes.store(remaining, Ordering::Release);
    }

    fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Acquire)
    }
}

fn try_acquire_reclaimer_slot(available_slots: &AtomicUsize) -> bool {
    let mut available = available_slots.load(Ordering::Acquire);
    loop {
        if available == 0 {
            return false;
        }
        match available_slots.compare_exchange_weak(
            available,
            available - 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(current) => available = current,
        }
    }
}

fn release_reclaimer_slot(available_slots: &AtomicUsize) {
    let previous = available_slots.fetch_add(1, Ordering::AcqRel);
    debug_assert!(previous < TAB_RESOURCE_RECLAIMER_CAPACITY);
}

fn reclaim_received(
    resources: ReclaimPayload,
    available_slots: &AtomicUsize,
    preview_ledger: &PreviewRetirementLedger,
    pending: &AtomicUsize,
) {
    release_reclaimer_slot(available_slots);
    let preview_allocations = resources.preview_allocations();
    match resources {
        ReclaimPayload::Tab(resources) => drop(resources),
        ReclaimPayload::TabBatch(resources) => drop(resources),
        ReclaimPayload::Active(resources) => drop(resources),
        ReclaimPayload::IndexBuild(mut resources) => {
            for (_, state) in &mut resources.routing.background_finalizations {
                state.reclaim_on_background_thread();
            }
            drop(resources);
        }
        ReclaimPayload::Preview(document) => drop(document),
    }
    preview_ledger.release(&preview_allocations);
    pending.fetch_sub(1, Ordering::AcqRel);
}

impl FlistWalkerApp {
    fn finish_index_build_retirement(
        &mut self,
        request_ids: Vec<u64>,
        mailboxes: Vec<Arc<super::index_mailbox::IndexResponseMailbox>>,
    ) {
        // Only after reclaim admission: a producer observing a closed mailbox
        // must no longer see its retired request as the tab's latest generation.
        for request_id in request_ids {
            self.shell.indexing.cleanup_request(request_id);
        }
        for mailbox in mailboxes {
            mailbox.close();
        }
    }

    // A failed refresh or unchanged-rule check retires the index request,
    // not a user edit on the still-visible snapshot. Keep that continuation
    // with its tab, including when a full reclaimer forces a retry after a
    // tab switch. Its normal poll validates the generation before publishing.
    fn retire_build_preserving_filter(
        &self,
        mut resources: RetiredIndexBuildResources,
        keep_committed: bool,
    ) -> Result<
        Option<super::active_filter::ActiveFilterContinuation>,
        Box<RetiredIndexBuildResources>,
    > {
        let filter = resources
            .build
            .active_filter
            .take_if(|pending| keep_committed && pending.reads_committed_entries());
        match self.shell.tabs.try_retire_index_build_resources(resources) {
            Ok(()) => Ok(filter),
            Err(mut returned) => {
                if filter.is_some() {
                    returned.build.active_filter = filter;
                }
                Err(returned)
            }
        }
    }

    // A background pass rebuilds both candidates and hints. Admit the old
    // buffers before staging its input, so a full reclaimer leaves the tab intact.
    pub(super) fn try_retire_filelist_scratch(&mut self, slot: usize) -> bool {
        let build = &mut self
            .shell
            .tabs
            .get_mut(slot)
            .expect("validated tab")
            .index_state
            .build;
        if build.filelist_reload || build.accepted_filelist.is_none() {
            return true;
        }
        let mut resources = RetiredIndexBuildResources::empty();
        resources.swap_filelist_scratch(build);
        if let Err(mut resources) = self.shell.tabs.try_retire_index_build_resources(resources) {
            resources.swap_filelist_scratch(
                &mut self
                    .shell
                    .tabs
                    .get_mut(slot)
                    .expect("validated tab")
                    .index_state
                    .build,
            );
            return false;
        }
        true
    }

    pub(super) fn try_retire_active_index_build_resources(&mut self) -> bool {
        self.try_retire_active_index_build_resources_with_scope(false)
    }

    pub(super) fn try_retire_active_index_build_resources_for_boundary(&mut self) -> bool {
        self.try_retire_active_index_build_resources_with_scope(true)
    }

    fn try_retire_active_index_build_resources_with_scope(
        &mut self,
        include_all_tab_requests: bool,
    ) -> bool {
        let active_tab_id = self.current_tab_id();
        let mut request_ids = Vec::new();
        if include_all_tab_requests {
            if let Some(tab_id) = active_tab_id {
                request_ids.extend(self.shell.indexing.request_ids_for_tab(tab_id));
            }
        }
        request_ids.extend(self.shell.indexing.pending_request_id);
        request_ids.extend(self.shell.indexing.build_reclaim_request_id);
        request_ids.sort_unstable();
        request_ids.dedup();
        let background_states = self
            .shell
            .indexing
            .take_background_states_for_requests(&request_ids);
        let background_finalizations = self
            .shell
            .indexing
            .take_background_finalizations_for_requests(&request_ids);
        let mailboxes = self
            .shell
            .indexing
            .take_mailboxes_for_requests(&request_ids);
        let mailboxes_to_close = mailboxes
            .iter()
            .map(|(_, mailbox)| Arc::clone(mailbox))
            .collect::<Vec<_>>();
        // Admission may fail and be retried. Only settle a live creation
        // request once its exact build is retired, including explicit cancel.
        let retiring_creation =
            self.collecting_filelist_only() && self.shell.indexing.pending_request_id.is_some();
        let mut resources = self.take_active_index_build_resources();
        resources.set_background_states(background_states);
        resources.set_background_finalizations(background_finalizations);
        resources.set_mailboxes(mailboxes);
        let keep_committed =
            !include_all_tab_requests && self.shell.indexing.build_reclaim_request_id.is_some();
        match self.retire_build_preserving_filter(resources, keep_committed) {
            Ok(filter) => {
                self.shell.indexing.build.active_filter = filter;
                if !request_ids.is_empty() {
                    self.shell.indexing.settle_active_terminal_state();
                }
                if retiring_creation {
                    self.shell
                        .indexing
                        .apply_resource_transition(TabResourceTransition::Cancel);
                }
                self.shell.indexing.build_reclaim_pending = false;
                self.shell.indexing.build_reclaim_request_id = None;
                self.finish_index_build_retirement(request_ids, mailboxes_to_close);
                true
            }
            Err(resources) => {
                let mut resources = *resources;
                self.shell
                    .indexing
                    .restore_background_states(resources.take_background_states());
                self.shell
                    .indexing
                    .restore_background_finalizations(resources.take_background_finalizations());
                self.shell
                    .indexing
                    .restore_mailboxes(resources.take_mailboxes());
                self.restore_active_index_build_resources(resources);
                self.shell.indexing.build_reclaim_pending = true;
                self.shell.indexing.build_reclaim_request_id = self
                    .shell
                    .indexing
                    .build_reclaim_request_id
                    .or(self.shell.indexing.pending_request_id)
                    .or_else(|| request_ids.first().copied());
                self.set_notice("Waiting for background tab resource reclamation");
                false
            }
        }
    }

    pub(super) fn try_retire_tab_index_build_resources(&mut self, tab_index: usize) -> bool {
        self.try_retire_tab_index_build_resources_with_scope(tab_index, false)
    }

    pub(super) fn try_retire_tab_index_build_resources_for_boundary(
        &mut self,
        tab_index: usize,
    ) -> bool {
        self.try_retire_tab_index_build_resources_with_scope(tab_index, true)
    }

    fn try_retire_tab_index_build_resources_with_scope(
        &mut self,
        tab_index: usize,
        include_all_tab_requests: bool,
    ) -> bool {
        let tab_id = self.shell.tabs.get(tab_index).expect("validated tab").id;
        let pending_request_id = self
            .shell
            .tabs
            .get(tab_index)
            .and_then(|tab| tab.index_state.pending_index_request_id);
        let build_reclaim_request_id = self
            .shell
            .tabs
            .get(tab_index)
            .and_then(|tab| tab.index_state.build_reclaim_request_id);
        let mut request_ids = Vec::new();
        if include_all_tab_requests {
            request_ids.extend(self.shell.indexing.request_ids_for_tab(tab_id));
        }
        request_ids.extend(pending_request_id);
        request_ids.extend(build_reclaim_request_id);
        request_ids.sort_unstable();
        request_ids.dedup();
        let retires_superseded_generation = request_ids
            .iter()
            .any(|request_id| self.shell.indexing.is_superseded_request(*request_id));
        let background_states = self
            .shell
            .indexing
            .take_background_states_for_requests(&request_ids);
        let background_finalizations = self
            .shell
            .indexing
            .take_background_finalizations_for_requests(&request_ids);
        let mailboxes = self
            .shell
            .indexing
            .take_mailboxes_for_requests(&request_ids);
        let mailboxes_to_close = mailboxes
            .iter()
            .map(|(_, mailbox)| Arc::clone(mailbox))
            .collect::<Vec<_>>();
        let tab = self.shell.tabs.get_mut(tab_index).expect("validated tab");
        if pending_request_id.is_some_and(|id| self.shell.indexing.is_superseded_request(id)) {
            tab.preserve_displaced_search(self.shell.indexing.next_request_id);
        }
        let mut resources = tab.take_index_build_resources();
        resources.set_background_states(background_states);
        resources.set_background_finalizations(background_finalizations);
        resources.set_mailboxes(mailboxes);
        let keep_committed = !include_all_tab_requests && build_reclaim_request_id.is_some();
        match self.retire_build_preserving_filter(resources, keep_committed) {
            Ok(filter) => {
                let tab = self.shell.tabs.get_mut(tab_index).expect("validated tab");
                tab.index_state.build.active_filter = filter;
                tab.index_state.build_reclaim_pending = false;
                tab.index_state.build_reclaim_request_id = None;
                if !request_ids.is_empty() {
                    tab.index_state.clear_index_request_state();
                }
                if retires_superseded_generation {
                    tab.index_state
                        .apply_resource_transition(TabResourceTransition::Cancel);
                }
                self.finish_index_build_retirement(request_ids, mailboxes_to_close);
                true
            }
            Err(resources) => {
                let mut resources = *resources;
                self.shell
                    .indexing
                    .restore_background_states(resources.take_background_states());
                self.shell
                    .indexing
                    .restore_background_finalizations(resources.take_background_finalizations());
                self.shell
                    .indexing
                    .restore_mailboxes(resources.take_mailboxes());
                let tab = self.shell.tabs.get_mut(tab_index).expect("validated tab");
                tab.restore_index_build_resources(resources);
                tab.index_state.build_reclaim_pending = true;
                tab.index_state.build_reclaim_request_id = tab
                    .index_state
                    .build_reclaim_request_id
                    .or(tab.index_state.pending_index_request_id)
                    .or_else(|| request_ids.first().copied());
                tab.notice = "Waiting for background tab resource reclamation".to_string();
                false
            }
        }
    }

    pub(super) fn take_active_index_build_resources(&mut self) -> RetiredIndexBuildResources {
        RetiredIndexBuildResources {
            #[cfg(test)]
            _drop_probe: ReclaimDropProbe::capture(),
            build: self.shell.indexing.build.take_reclaimable(),
            routing: RetiredRoutingPayload::default(),
        }
    }

    pub(super) fn restore_active_index_build_resources(
        &mut self,
        resources: RetiredIndexBuildResources,
    ) {
        self.shell
            .indexing
            .build
            .restore_reclaimable(resources.build);
    }

    pub(super) fn take_active_committed_resources(&mut self) -> RetiredActiveResources {
        if self.shell.runtime.evicted_selected_path.is_none()
            && self.shell.runtime.query_state.pending_query_row.is_none()
        {
            self.shell.runtime.evicted_selected_path = self.shell.runtime.selected_result_path();
        }
        RetiredActiveResources {
            previous_build: self
                .shell
                .indexing
                .build
                .filelist_reload
                .then(|| Box::new(self.shell.indexing.build.take_reclaimable())),
            committed: self.shell.runtime.take_committed_payload(),
        }
    }

    pub(super) fn restore_active_committed_resources(&mut self, resources: RetiredActiveResources) {
        if let Some(build) = resources.previous_build {
            self.shell.indexing.build.restore_reclaimable(*build);
        }
        self.shell
            .runtime
            .restore_committed_payload(resources.committed);
    }
}

impl TabCommittedPayload {
    // A partial page can have a provisional cursor while the saved
    // path is still missing. Only explicit navigation supersedes it.
    fn selected_result_path(&self) -> Option<PathBuf> {
        self.current_row
            .and_then(|row| self.results.get(row))
            .map(|(path, _)| path.clone())
    }
}

impl AppTabState {
    pub(super) fn take_index_build_resources(&mut self) -> RetiredIndexBuildResources {
        RetiredIndexBuildResources {
            #[cfg(test)]
            _drop_probe: ReclaimDropProbe::capture(),
            build: self.index_state.build.take_reclaimable(),
            routing: RetiredRoutingPayload::default(),
        }
    }

    pub(super) fn restore_index_build_resources(&mut self, resources: RetiredIndexBuildResources) {
        self.index_state.build.restore_reclaimable(resources.build);
    }

    pub(super) fn take_committed_resources(&mut self) -> RetiredActiveResources {
        if self.result_state.evicted_selected_path.is_none()
            && self.query_state.pending_query_row.is_none()
        {
            self.result_state.evicted_selected_path =
                self.result_state.committed.selected_result_path();
        }
        self.index_state
            .apply_resource_transition(TabResourceTransition::SnapshotRemoved);
        RetiredActiveResources {
            previous_build: self
                .index_state
                .build
                .filelist_reload
                .then(|| Box::new(self.index_state.build.take_reclaimable())),
            committed: std::mem::take(&mut self.result_state.committed),
        }
    }

    pub(super) fn restore_committed_resources(&mut self, resources: RetiredActiveResources) {
        self.index_state
            .apply_resource_transition(TabResourceTransition::SnapshotRestored);
        if let Some(build) = resources.previous_build {
            self.index_state.build.restore_reclaimable(*build);
        }
        self.result_state.committed = resources.committed;
    }
}

impl AppTabState {
    pub(super) fn heavy_resource_weight(&self) -> usize {
        self.index_state
            .build
            .heavy_resource_weight()
            .saturating_add(self.result_state.committed.heavy_resource_weight())
    }

    pub(super) fn take_heavy_resources(&mut self) -> RetiredTabResources {
        if self.result_state.evicted_selected_path.is_none()
            && self.query_state.pending_query_row.is_none()
        {
            self.result_state.evicted_selected_path =
                self.result_state.committed.selected_result_path();
        }
        let resources = RetiredTabResources {
            #[cfg(test)]
            _drop_probe: ReclaimDropProbe::capture(),
            control: TabHeavyControlPayload {
                resource_state: self.index_state.resource_state(),
                build_reclaim_pending: self.index_state.build_reclaim_pending,
                build_reclaim_request_id: self.index_state.build_reclaim_request_id,
                pending_index_entries_request_id: self
                    .index_state
                    .pending_index_entries_request_id
                    .take(),
                kind_resolution_epoch: self.index_state.kind_resolution_epoch,
                kind_resolution_in_progress: self.index_state.kind_resolution_in_progress,
                results_compacted: self.result_state.results_compacted,
            },
            build: self.index_state.build.take_reclaimable(),
            committed: std::mem::take(&mut self.result_state.committed),
            finalization: None,
        };
        self.index_state
            .apply_resource_transition(TabResourceTransition::Evict);
        self.index_state.build_reclaim_pending = false;
        self.index_state.build_reclaim_request_id = None;
        self.index_state.clear_kind_resolution_state();
        self.result_state.committed.total_match_count = 0;
        self.result_state.committed.current_row = None;
        self.result_state.results_compacted = false;
        resources
    }

    pub(super) fn restore_heavy_resources(&mut self, resources: RetiredTabResources) {
        debug_assert!(resources.finalization.is_none());
        let RetiredTabResources {
            control,
            build,
            committed,
            ..
        } = resources;
        self.index_state
            .apply_resource_transition(TabResourceTransition::ReclaimFullRollback(
                control.resource_state,
            ));
        self.index_state.build_reclaim_pending = control.build_reclaim_pending;
        self.index_state.build_reclaim_request_id = control.build_reclaim_request_id;
        self.index_state.pending_index_entries_request_id =
            control.pending_index_entries_request_id;
        self.index_state.kind_resolution_epoch = control.kind_resolution_epoch;
        self.index_state.kind_resolution_in_progress = control.kind_resolution_in_progress;
        self.result_state.results_compacted = control.results_compacted;
        self.index_state.build.restore_reclaimable(build);
        self.result_state.committed = committed;
    }
}

#[derive(Clone)]
pub(super) struct PreviewRetirementHandle {
    tx: Weak<SyncSender<ReclaimPayload>>,
    pending: Arc<AtomicUsize>,
    available_slots: Arc<AtomicUsize>,
    preview_ledger: Arc<PreviewRetirementLedger>,
}

impl PreviewRetirementHandle {
    pub(super) fn try_retire_preview(
        &self,
        document: Arc<PagedTextPreview>,
    ) -> Result<(), Arc<PagedTextPreview>> {
        if document.capacity_bytes() > PREVIEW_DOCUMENT_MAX_BYTES {
            return Err(document);
        }
        let Some(tx) = self.tx.upgrade() else {
            return Err(document);
        };
        if !try_acquire_reclaimer_slot(&self.available_slots) {
            return Err(document);
        }
        match TabResourceReclaimer::try_send_with_acquired_slot_shared(
            Some(tx.as_ref()),
            &self.pending,
            &self.available_slots,
            &self.preview_ledger,
            ReclaimPayload::Preview(document),
        ) {
            Ok(()) => Ok(()),
            Err(ReclaimPayload::Preview(document)) => Err(document),
            Err(_) => unreachable!("preview payload changed variant"),
        }
    }

    pub(super) fn preview_retirement_bytes(&self) -> usize {
        self.preview_ledger.bytes()
    }
}

pub(super) struct TabResourceReclaimer {
    tx: Option<Arc<SyncSender<ReclaimPayload>>>,
    pending: Arc<AtomicUsize>,
    available_slots: Arc<AtomicUsize>,
    preview_ledger: Arc<PreviewRetirementLedger>,
    handle: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    _paused_rx: Option<mpsc::Receiver<ReclaimPayload>>,
}

impl Default for TabResourceReclaimer {
    fn default() -> Self {
        let (mut reclaimer, handle) = Self::spawn_managed();
        reclaimer.handle = Some(handle);
        reclaimer
    }
}

impl TabResourceReclaimer {
    pub(super) fn spawn_managed() -> (Self, thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::sync_channel::<ReclaimPayload>(TAB_RESOURCE_RECLAIMER_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let worker_pending = Arc::clone(&pending);
        let available_slots = Arc::new(AtomicUsize::new(TAB_RESOURCE_RECLAIMER_CAPACITY));
        let worker_available_slots = Arc::clone(&available_slots);
        let preview_ledger = Arc::new(PreviewRetirementLedger::default());
        let worker_preview_ledger = Arc::clone(&preview_ledger);
        let handle = thread::Builder::new()
            .name("flistwalker-tab-reclaimer".to_string())
            .spawn(move || {
                while let Ok(resources) = rx.recv() {
                    reclaim_received(
                        resources,
                        &worker_available_slots,
                        &worker_preview_ledger,
                        &worker_pending,
                    );
                }
            })
            .expect("spawn tab resource reclaimer");
        (
            Self {
                tx: Some(Arc::new(tx)),
                pending,
                available_slots,
                preview_ledger,
                handle: None,
                #[cfg(test)]
                _paused_rx: None,
            },
            handle,
        )
    }

    pub(super) fn disconnect(&mut self) {
        self.tx.take();
    }

    #[cfg(test)]
    pub(super) fn paused_for_test() -> Self {
        let (tx, rx) = mpsc::sync_channel(TAB_RESOURCE_RECLAIMER_CAPACITY);
        Self {
            tx: Some(Arc::new(tx)),
            pending: Arc::new(AtomicUsize::new(0)),
            available_slots: Arc::new(AtomicUsize::new(TAB_RESOURCE_RECLAIMER_CAPACITY)),
            preview_ledger: Arc::new(PreviewRetirementLedger::default()),
            handle: None,
            _paused_rx: Some(rx),
        }
    }

    #[cfg(test)]
    pub(super) fn drain_one_paused_for_test(&mut self) -> bool {
        let Some(rx) = self._paused_rx.as_ref() else {
            return false;
        };
        let Ok(resources) = rx.try_recv() else {
            return false;
        };
        reclaim_received(
            resources,
            &self.available_slots,
            &self.preview_ledger,
            &self.pending,
        );
        true
    }

    pub(super) fn preview_handle(&self) -> PreviewRetirementHandle {
        PreviewRetirementHandle {
            tx: self.tx.as_ref().map_or_else(Weak::new, Arc::downgrade),
            pending: Arc::clone(&self.pending),
            available_slots: Arc::clone(&self.available_slots),
            preview_ledger: Arc::clone(&self.preview_ledger),
        }
    }

    #[cfg(test)]
    pub(super) fn preview_retirement_bytes(&self) -> usize {
        self.preview_ledger.bytes()
    }

    pub(super) fn try_retire(
        &self,
        resources: RetiredTabResources,
    ) -> Result<(), Box<RetiredTabResources>> {
        if resources.is_empty() {
            return Ok(());
        }
        match self.try_send(ReclaimPayload::Tab(Box::new(resources))) {
            Ok(()) => Ok(()),
            Err(ReclaimPayload::Tab(resources)) => Err(resources),
            Err(ReclaimPayload::TabBatch(_))
            | Err(ReclaimPayload::Active(_))
            | Err(ReclaimPayload::IndexBuild(_))
            | Err(ReclaimPayload::Preview(_)) => unreachable!("tab payload changed variant"),
        }
    }

    pub(super) fn try_reserve_slot(&self) -> bool {
        self.try_acquire_slot()
    }

    pub(super) fn release_reserved_slot(&self) {
        release_reclaimer_slot(&self.available_slots);
    }

    pub(super) fn try_retire_reserved_tabs(
        &self,
        resources: Vec<RetiredTabResources>,
    ) -> Result<(), Vec<RetiredTabResources>> {
        if resources.is_empty() {
            self.release_reserved_slot();
            return Ok(());
        }
        match self.try_send_with_acquired_slot(ReclaimPayload::TabBatch(resources)) {
            Ok(()) => Ok(()),
            Err(ReclaimPayload::TabBatch(resources)) => Err(resources),
            Err(ReclaimPayload::Tab(_))
            | Err(ReclaimPayload::Active(_))
            | Err(ReclaimPayload::IndexBuild(_))
            | Err(ReclaimPayload::Preview(_)) => {
                unreachable!("tab batch payload changed variant")
            }
        }
    }

    pub(super) fn try_retire_active(
        &self,
        resources: RetiredActiveResources,
    ) -> Result<(), Box<RetiredActiveResources>> {
        match self.try_send(ReclaimPayload::Active(Box::new(resources))) {
            Ok(()) => Ok(()),
            Err(ReclaimPayload::Active(resources)) => Err(resources),
            Err(ReclaimPayload::Tab(_) | ReclaimPayload::TabBatch(_)) => {
                unreachable!("active payload changed variant")
            }
            Err(ReclaimPayload::IndexBuild(_) | ReclaimPayload::Preview(_)) => {
                unreachable!("active payload changed variant")
            }
        }
    }

    pub(super) fn try_retire_index_build(
        &self,
        resources: RetiredIndexBuildResources,
    ) -> Result<(), Box<RetiredIndexBuildResources>> {
        if resources.is_empty() {
            return Ok(());
        }
        match self.try_send(ReclaimPayload::IndexBuild(Box::new(resources))) {
            Ok(()) => Ok(()),
            Err(ReclaimPayload::IndexBuild(resources)) => Err(resources),
            Err(
                ReclaimPayload::Tab(_)
                | ReclaimPayload::TabBatch(_)
                | ReclaimPayload::Active(_)
                | ReclaimPayload::Preview(_),
            ) => {
                unreachable!("index build payload changed variant")
            }
        }
    }

    fn try_send(&self, resources: ReclaimPayload) -> Result<(), ReclaimPayload> {
        if !self.try_acquire_slot() {
            return Err(resources);
        }
        self.try_send_with_acquired_slot(resources)
    }

    fn try_acquire_slot(&self) -> bool {
        try_acquire_reclaimer_slot(&self.available_slots)
    }

    fn try_send_with_acquired_slot(&self, resources: ReclaimPayload) -> Result<(), ReclaimPayload> {
        Self::try_send_with_acquired_slot_shared(
            self.tx.as_deref(),
            &self.pending,
            &self.available_slots,
            &self.preview_ledger,
            resources,
        )
    }

    fn try_send_with_acquired_slot_shared(
        tx: Option<&SyncSender<ReclaimPayload>>,
        pending: &AtomicUsize,
        available_slots: &AtomicUsize,
        preview_ledger: &PreviewRetirementLedger,
        resources: ReclaimPayload,
    ) -> Result<(), ReclaimPayload> {
        let Some(tx) = tx else {
            release_reclaimer_slot(available_slots);
            return Err(resources);
        };
        if !preview_ledger.try_reserve(&resources) {
            release_reclaimer_slot(available_slots);
            return Err(resources);
        }
        pending.fetch_add(1, Ordering::AcqRel);
        match tx.try_send(resources) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(resources) | TrySendError::Disconnected(resources)) => {
                pending.fetch_sub(1, Ordering::AcqRel);
                preview_ledger.release(&resources.preview_allocations());
                release_reclaimer_slot(available_slots);
                Err(resources)
            }
        }
    }

    #[cfg(test)]
    pub(super) fn pending(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn close_probe_counts_for_test(&self) -> (usize, usize) {
        // Separate worker-atomic observations, not a transactional reservation
        // snapshot or evidence of physical payload destruction.
        (
            self.pending.load(Ordering::Acquire),
            self.available_slots.load(Ordering::Acquire),
        )
    }
}

impl Drop for TabResourceReclaimer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_220_index_retirement_without_preview_does_not_contend_for_preview_bytes() {
        let ledger = PreviewRetirementLedger::default();
        let payload = ReclaimPayload::IndexBuild(Box::new(RetiredIndexBuildResources::empty()));
        let held = ledger.allocations.lock().unwrap();
        assert!(ledger.try_reserve(&payload));
        assert!(held.is_empty());
        assert_eq!(ledger.bytes(), 0);
    }

    #[test]
    fn tc_220_preview_retirement_handle_is_bounded_and_returns_ownership_on_backpressure() {
        let root = std::env::temp_dir().join(format!(
            "flistwalker-preview-retirement-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        std::fs::create_dir_all(&root).expect("create fixture directory");
        let path = root.join("preview.txt");
        std::fs::write(&path, "preview\n").expect("write fixture");
        let document = Arc::new(
            crate::ui_model::PagedTextPreview::initial(&path, &|| false).expect("build preview"),
        );
        let bytes = document.capacity_bytes();
        let reclaimer = TabResourceReclaimer::paused_for_test();
        let handle = reclaimer.preview_handle();
        for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
            handle
                .try_retire_preview(Arc::clone(&document))
                .expect("slot available");
        }
        assert_eq!(reclaimer.preview_retirement_bytes(), bytes);
        assert_eq!(reclaimer.pending(), TAB_RESOURCE_RECLAIMER_CAPACITY);
        let returned = handle
            .try_retire_preview(Arc::clone(&document))
            .expect_err("queue full returns ownership");
        assert!(Arc::ptr_eq(&returned, &document));
        assert_eq!(reclaimer.preview_retirement_bytes(), bytes);
        drop(returned);
        let receiver = reclaimer._paused_rx.as_ref().expect("paused receiver");
        for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
            let payload = receiver.try_recv().expect("queued preview");
            reclaim_received(
                payload,
                &reclaimer.available_slots,
                &reclaimer.preview_ledger,
                &reclaimer.pending,
            );
        }
        assert_eq!(handle.preview_retirement_bytes(), 0);
        assert_eq!(reclaimer.pending(), 0);
        drop(handle);
        drop(reclaimer);
        std::fs::remove_dir_all(root).expect("cleanup fixture");
    }

    #[test]
    fn tc_220_preview_embedded_in_tab_payload_uses_same_retirement_ledger() {
        let root = std::env::temp_dir().join(format!(
            "flistwalker-preview-tab-retirement-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        std::fs::create_dir_all(&root).expect("create fixture directory");
        let path = root.join("preview.txt");
        std::fs::write(&path, "preview\n").expect("write fixture");
        let document =
            Arc::new(PagedTextPreview::initial(&path, &|| false).expect("build preview"));
        let bytes = document.capacity_bytes();
        let weak = Arc::downgrade(&document);
        let reclaimer = TabResourceReclaimer::paused_for_test();
        let committed = TabCommittedPayload {
            preview_document: Some(document),
            ..Default::default()
        };
        assert!(
            reclaimer
                .try_retire_active(RetiredActiveResources {
                    committed,
                    previous_build: None
                })
                .is_ok(),
            "retire tab payload"
        );
        assert_eq!(reclaimer.preview_retirement_bytes(), bytes);
        let payload = reclaimer
            ._paused_rx
            .as_ref()
            .expect("paused receiver")
            .try_recv()
            .expect("queued tab payload");
        reclaim_received(
            payload,
            &reclaimer.available_slots,
            &reclaimer.preview_ledger,
            &reclaimer.pending,
        );
        assert_eq!(reclaimer.preview_retirement_bytes(), 0);
        assert_eq!(reclaimer.pending(), 0);
        assert!(weak.upgrade().is_none());
        drop(reclaimer);
        std::fs::remove_dir_all(root).expect("cleanup fixture");
    }

    #[test]
    fn tc_207_drop_observer_ignores_payloads_captured_by_parallel_test_threads() {
        let _observer_guard = lock_reclaim_drop_observer_for_test();
        let (drop_tx, drop_rx) = mpsc::channel();
        set_reclaim_drop_observer(Some(drop_tx));

        let foreign_probe = thread::spawn(ReclaimDropProbe::capture)
            .join()
            .expect("capture foreign probe");
        drop(foreign_probe);
        assert!(drop_rx.try_recv().is_err());

        let local_probe = ReclaimDropProbe::capture();
        thread::Builder::new()
            .name("flistwalker-tab-reclaimer".to_string())
            .spawn(move || drop(local_probe))
            .expect("spawn probe drop")
            .join()
            .expect("join probe drop");
        assert_eq!(
            drop_rx.recv_timeout(Duration::from_millis(250)).as_deref(),
            Ok("flistwalker-tab-reclaimer")
        );

        set_reclaim_drop_observer(None);
    }
}

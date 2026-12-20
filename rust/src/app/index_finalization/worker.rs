//! One consumer for the two request-owned finalization slots. The UI never
//! locks worker data. A slot keeps the only other Arc until retirement.
use super::PendingBackgroundIndexFinalize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

#[derive(Debug)]
pub(super) struct Job {
    pub(super) weight_at_submission: usize,
    state: Mutex<PendingBackgroundIndexFinalize>,
    interrupt: AtomicBool,
}

pub(in crate::app) struct Finalizer(mpsc::SyncSender<Arc<Job>>);

impl Finalizer {
    pub(in crate::app) fn spawn(shutdown: Arc<AtomicBool>) -> (Self, std::thread::JoinHandle<()>) {
        let (tx, rx) = mpsc::sync_channel::<Arc<Job>>(1);
        let handle = std::thread::Builder::new()
            .name("flistwalker-index-finalizer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let mut state = job.state.lock().expect("exclusive finalization job");
                    while !state.is_complete()
                        && !shutdown.load(Ordering::Relaxed)
                        && !job.interrupt.load(Ordering::Relaxed)
                        && Arc::strong_count(&job) > 1
                    {
                        state.advance(2_048, Duration::from_millis(4));
                    }
                }
            })
            .expect("spawn index finalizer");
        (Self(tx), handle)
    }

    pub(in crate::app) fn submit(&self, state: &mut PendingBackgroundIndexFinalize) {
        if state.active_filelist_only || state.job.is_some() || state.is_complete() {
            return;
        }
        // Move the buffers once. Keep identity and policy in the slot so a
        // changed policy can stop a long filter before its next chunk.
        let job = Arc::new(Job {
            weight_at_submission: state.heavy_resource_weight(),
            state: Mutex::new(state.take_work()),
            interrupt: AtomicBool::new(false),
        });
        if self.0.try_send(Arc::clone(&job)).is_err() {
            // Full or disconnected: retain the existing bounded GUI path.
            *state = Arc::try_unwrap(job).unwrap().state.into_inner().unwrap();
        } else {
            state.job = Some(job);
        }
    }
}

impl PendingBackgroundIndexFinalize {
    fn take_work(&mut self) -> Self {
        use std::mem::take;
        Self {
            tab_id: self.tab_id,
            request_id: self.request_id,
            source: self.source.clone(),
            include_files: self.include_files,
            include_dirs: self.include_dirs,
            root: self.root.clone(),
            prefer_relative: self.prefer_relative,
            ignore_case: self.ignore_case,
            ignore_list_enabled: self.ignore_list_enabled,
            ignore_terms_source: Arc::clone(&self.ignore_terms_source),
            ignore_terms: self.ignore_terms.take(),
            initial_entries: take(&mut self.initial_entries),
            pending_entries: take(&mut self.pending_entries),
            continuation_entries: take(&mut self.continuation_entries),
            discarded_entries: take(&mut self.discarded_entries),
            discarded_pending_entries: take(&mut self.discarded_pending_entries),
            hints: take(&mut self.hints),
            completed_entries: take(&mut self.completed_entries),
            filtered_entries: self.filtered_entries.take(),
            filter_cursor: self.filter_cursor,
            unresolved_kind_paths: take(&mut self.unresolved_kind_paths),
            unresolved_kind_paths_set: take(&mut self.unresolved_kind_paths_set),
            kind_cursor: self.kind_cursor,
            capture_filelist_paths: self.capture_filelist_paths,
            filelist_paths: self.filelist_paths.take(),
            scratch_reclaimed: self.scratch_reclaimed,
            active_filelist_only: self.active_filelist_only,
            job: None,
        }
    }

    // Only the reclaimer and shutdown drain may wait for the current chunk.
    // A queued worker will see the interrupt and an empty slot. The large
    // buffers always drop here, even if the worker still owns an Arc.
    pub(in crate::app) fn reclaim_on_background_thread(&mut self) {
        if let Some(job) = self.job.take() {
            job.interrupt.store(true, Ordering::Relaxed);
            let mut state = job.state.lock().unwrap_or_else(|err| err.into_inner());
            std::mem::swap(self, &mut *state);
        }
    }

    // The worker releases its Arc after dropping its guard. Unwrapping also
    // recovers an untouched queued job if the consumer disconnected.
    pub(in crate::app) fn resume_work(&mut self, policy_changed: bool) -> Result<bool, ()> {
        let Some(job) = self.job.take() else {
            return Ok(true);
        };
        if policy_changed {
            job.interrupt.store(true, Ordering::Relaxed);
        }
        match Arc::try_unwrap(job) {
            Ok(job) if job.state.is_poisoned() => {
                // Keep the failed build sealed until retirement, even if the
                // reclaimer is full and the slot survives another frame.
                self.job = Some(Arc::new(job));
                Err(())
            }
            Ok(job) => {
                *self = job.state.into_inner().expect("exclusive unpoisoned job");
                Ok(true)
            }
            Err(job) => {
                self.job = Some(job);
                Ok(false)
            }
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn poison_worker_result(&self) {
        let job = self.job.as_ref().unwrap();
        assert!(std::panic::catch_unwind(|| {
            let _guard = job.state.lock().unwrap();
            panic!("simulated worker panic");
        })
        .is_err());
    }

    #[cfg(test)]
    pub(in crate::app) fn worker_result_ready(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|job| Arc::strong_count(job) == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        BackgroundIndexFinalizeIdentity, BackgroundIndexFinalizeInputs,
        BackgroundIndexFinalizePolicy,
    };
    use crate::entry::Entry;
    use crate::indexer::IndexSource;

    fn pending(id: u64) -> PendingBackgroundIndexFinalize {
        PendingBackgroundIndexFinalize::new(
            BackgroundIndexFinalizeIdentity {
                tab_id: id,
                request_id: id,
                source: IndexSource::Walker,
            },
            BackgroundIndexFinalizePolicy {
                include_files: true,
                include_dirs: true,
                root: "root".into(),
                prefer_relative: false,
                ignore_case: false,
                ignore_list_enabled: false,
                ignore_terms_source: Arc::default(),
            },
            BackgroundIndexFinalizeInputs {
                initial_entries: [
                    Entry::new("root/a".into(), None),
                    Entry::new("root/b".into(), None),
                ]
                .into(),
                pending_entries: Default::default(),
                continuation_entries: Default::default(),
                discarded_entries: Default::default(),
                discarded_pending_entries: Default::default(),
                capture_filelist_paths: false,
            },
        )
    }

    #[test]
    fn tc_207_retirement_takes_queued_buffers_and_poison_returns_failure() {
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = Finalizer(tx);
        let mut a = pending(1);
        worker.submit(&mut a);
        a.reclaim_on_background_thread();
        let job = rx.try_recv().unwrap();
        assert!(job.interrupt.load(Ordering::Relaxed));
        assert_eq!(job.state.lock().unwrap().heavy_resource_weight(), 0);
        assert_eq!(a.initial_entries.len(), 2);

        worker.submit(&mut a);
        let job = rx.try_recv().unwrap();
        let panic = std::panic::catch_unwind(move || {
            let _guard = job.state.lock().unwrap();
            panic!("simulated finalization panic");
        });
        assert!(panic.is_err());
        assert_eq!(a.resume_work(false), Err(()));
        assert_eq!(a.resume_work(false), Err(()));
        a.reclaim_on_background_thread();
        assert_eq!(a.initial_entries.len(), 2);
    }

    #[test]
    fn tc_207_backpressure_and_interrupt_preserve_the_original_buffers() {
        let (tx, rx) = mpsc::sync_channel(1);
        let worker = Finalizer(tx);
        let mut a = pending(1);
        let mut b = pending(2);
        let weight = a.heavy_resource_weight();
        let original = a.initial_entries.front().unwrap() as *const Entry;
        worker.submit(&mut a);
        assert_eq!(a.heavy_resource_weight(), weight);
        assert_eq!(a.resume_work(true), Ok(false));
        worker.submit(&mut b);
        assert!(b.job.is_none());
        b.advance(1, Duration::from_secs(1));
        let job = rx.try_recv().unwrap();
        assert!(job.interrupt.load(Ordering::Relaxed));
        drop(job);
        drop(rx);
        assert_eq!(a.resume_work(false), Ok(true));
        assert_eq!(a.initial_entries.front().unwrap() as *const Entry, original);
        worker.submit(&mut b);
        assert!(b.job.is_none());
        b.advance(1, Duration::from_secs(1));
        assert!(b.is_complete());
        assert_eq!(
            b.completed_entries[0].path(),
            std::path::Path::new("root/a")
        );
        assert_eq!(
            b.completed_entries[1].path(),
            std::path::Path::new("root/b")
        );
    }
}

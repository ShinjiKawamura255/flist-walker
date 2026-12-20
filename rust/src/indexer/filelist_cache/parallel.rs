//! Only bounded CPU work enters this shared pool. Callers own all file
//! handles, cancellation checks, hashes over ordered sections and commits.
use rayon::prelude::*;
use std::sync::OnceLock;

pub(super) const BATCH: usize = 16;

pub(super) fn pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    #[cfg(test)]
    if SERIAL.get() {
        return None;
    }
    POOL.get_or_init(|| {
        let cpus = std::thread::available_parallelism().ok()?.get();
        if cpus < 2 {
            return None;
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(cpus.min(4))
            .thread_name(|i| format!("filelist-cache-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

// Indexed collection keeps input order, including the first failing block.
// Pool creation failure must never make a usable FileList unreadable.
pub(super) fn ordered<T: Sync, R: Send>(batch: &[T], f: impl Fn(&T) -> R + Sync + Send) -> Vec<R> {
    debug_assert!(batch.len() <= BATCH);
    if batch.len() >= 4 {
        if let Some(pool) = pool() {
            return pool.install(|| batch.par_iter().map(f).collect());
        }
    }
    batch.iter().map(f).collect()
}

#[cfg(test)]
thread_local! {
    static SERIAL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(super) fn serial_for_test<R>(run: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            SERIAL.set(self.0);
        }
    }
    let _reset = Reset(SERIAL.replace(true));
    run()
}

use rayon::{ThreadPool, ThreadPoolBuilder};
use std::sync::OnceLock;
use std::{env, thread};

const SEARCH_PARALLEL_THRESHOLD_DEFAULT: usize = 25_000;
const SEARCH_PARALLEL_CHUNK_MIN: usize = 1_024;
const SEARCH_PARALLEL_CHUNK_MAX: usize = 16_384;
const SEARCH_THREADS_MAX: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchExecutionMode {
    Auto,
    Sequential,
    Parallel,
}

pub(super) fn search_parallel_threshold() -> usize {
    env::var("FLISTWALKER_SEARCH_PARALLEL_THRESHOLD")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(SEARCH_PARALLEL_THRESHOLD_DEFAULT)
}

pub(super) fn search_threads() -> usize {
    env::var("FLISTWALKER_SEARCH_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or_else(|| {
            thread::available_parallelism()
                .map(|value| value.get())
                .unwrap_or(1)
        })
        .min(SEARCH_THREADS_MAX)
}

pub(super) fn search_parallel_chunk_size(candidate_count: usize) -> usize {
    let threads = search_threads().max(1);
    let target = candidate_count / threads.saturating_mul(8).max(1);
    target.clamp(SEARCH_PARALLEL_CHUNK_MIN, SEARCH_PARALLEL_CHUNK_MAX)
}

static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();

// Creating the first parallel workers with an active Windows GL context
// can stall the next context switch even after ranking has completed.
#[cfg(any(windows, test))]
#[doc(hidden)]
pub fn prepare_windows_gui_search_pool() {
    let _ = search_thread_pool();
}

fn search_thread_pool() -> &'static Option<ThreadPool> {
    POOL.get_or_init(|| {
        let threads = search_threads();
        if threads <= 1 {
            None
        } else {
            ThreadPoolBuilder::new().num_threads(threads).build().ok()
        }
    })
}

pub(super) fn with_search_thread_pool<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    match search_thread_pool() {
        Some(pool) => pool.install(f),
        None => f(),
    }
}

pub(super) fn resolve_execution_mode(
    mode: SearchExecutionMode,
    candidate_count: usize,
) -> SearchExecutionMode {
    match mode {
        SearchExecutionMode::Auto => {
            if candidate_count >= search_parallel_threshold() && search_threads() > 1 {
                SearchExecutionMode::Parallel
            } else {
                SearchExecutionMode::Sequential
            }
        }
        other => other,
    }
}

#[test]
fn tc_155_windows_gui_prepares_the_same_pool_used_by_parallel_search() {
    // Exercise cold process-wide state regardless of parallel test order.
    const CHILD: &str = "FLISTWALKER_TEST_SEARCH_POOL";
    if std::env::var_os(CHILD).is_none() {
        for threads in [1, 2, 32] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("search::config::tc_155_windows_gui_prepares_the_same_pool_used_by_parallel_search")
                .env(CHILD, "1")
                .env("FLISTWALKER_SEARCH_THREADS", threads.to_string())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "threads={threads}: {stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    }
    let threads = search_threads();
    assert!(POOL.get().is_none());
    prepare_windows_gui_search_pool();
    let prepared = POOL
        .get()
        .expect("pool policy resolved before creating the graphics context");
    prepare_windows_gui_search_pool();
    assert!(std::ptr::eq(prepared, search_thread_pool()));
    if threads == 1 {
        assert!(prepared.is_none());
    } else {
        let pool = prepared.as_ref().expect("missing parallel search pool");
        assert_eq!(pool.current_num_threads(), threads);
        assert!(with_search_thread_pool(|| pool
            .current_thread_index()
            .is_some()));
    }
}

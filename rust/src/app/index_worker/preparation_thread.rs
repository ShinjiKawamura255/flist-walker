//! On Windows, creating an OS thread after OpenGL starts can stall the next
//! context switch. Start one helper before run_native and hand its lifetime
//! to the existing index worker group. Other platforms start it on demand.
use std::thread::{self, JoinHandle};

#[cfg(any(windows, test))]
use std::sync::mpsc::{self, Receiver, SyncSender};

#[cfg(any(windows, test))]
type Task = Box<dyn FnOnce() + Send>;

#[cfg(any(windows, test))]
thread_local! {
    // The app creator runs on the launching thread. A failed native launch
    // releases the sender when the thread exits, without a global worker.
    static STARTUP: std::cell::Cell<(PreparationThread, Option<JoinHandle<()>>)> =
        const { std::cell::Cell::new((PreparationThread::OnDemand, None)) };
}

fn builder() -> thread::Builder {
    thread::Builder::new().name("flistwalker-cache-prepare".into())
}

#[derive(Clone, Default)]
pub(super) enum PreparationThread {
    #[default]
    OnDemand,
    #[cfg(any(windows, test))]
    Ready(SyncSender<Task>),
    #[cfg(any(windows, test))]
    Serial,
}

impl PreparationThread {
    #[cfg(any(windows, test))]
    pub(super) fn before_graphics() {
        Self::record_startup(Self::start());
    }

    #[cfg(any(windows, test))]
    fn start() -> Option<(SyncSender<Task>, JoinHandle<()>)> {
        let (send, recv) = mpsc::sync_channel::<Task>(1);
        let (started, ready) = mpsc::sync_channel(0);
        let handle = builder()
            .spawn(move || {
                if started.send(()).is_ok() {
                    while let Ok(task) = recv.recv() {
                        task();
                    }
                }
            })
            .ok()?;
        // Only before window creation. Never wait for work on a GUI frame.
        ready
            .recv_timeout(std::time::Duration::from_millis(100))
            .ok()?;
        Some((send, handle))
    }

    #[cfg(any(windows, test))]
    fn record_startup(result: Option<(SyncSender<Task>, JoinHandle<()>)>) {
        STARTUP.set(match result {
            Some((send, handle)) => (Self::Ready(send), Some(handle)),
            None => (Self::Serial, None),
        });
    }

    pub(super) fn for_pool(_handles: &mut Vec<JoinHandle<()>>) -> Self {
        #[cfg(any(windows, test))]
        {
            let (runner, handle) = STARTUP.take();
            _handles.extend(handle);
            runner
        }
        #[cfg(not(any(windows, test)))]
        Self::OnDemand
    }

    pub(super) fn run(&self, task: impl FnOnce() + Send + 'static) -> Option<Completion> {
        match self {
            Self::OnDemand => builder().spawn(task).ok().map(Completion::Once),
            #[cfg(any(windows, test))]
            Self::Serial => None,
            #[cfg(any(windows, test))]
            Self::Ready(send) => {
                let (finished, exit) = mpsc::sync_channel(0);
                // The active lease admits only one request. If the helper
                // has stopped, let the index worker prepare frames itself.
                send.try_send(Box::new(move || {
                    task();
                    drop(finished);
                }))
                .ok()?;
                Some(Completion::Shared(exit))
            }
        }
    }
}

pub(super) enum Completion {
    Once(JoinHandle<()>),
    #[cfg(any(windows, test))]
    Shared(Receiver<()>),
}

impl Completion {
    // Only the supervisor waits, after closing both frame channels.
    pub(super) fn join(self) {
        match self {
            Self::Once(handle) => {
                let _ = handle.join();
            }
            #[cfg(any(windows, test))]
            Self::Shared(exit) => {
                let _ = exit.recv();
            }
        }
    }
}

#[test]
fn tc_235_cached_preparation_reuses_one_worker_until_index_shutdown() {
    use std::sync::mpsc;
    use std::time::Duration;
    PreparationThread::before_graphics();
    let mut handles = vec![];
    let runner = PreparationThread::for_pool(&mut handles);
    assert!(matches!(
        PreparationThread::for_pool(&mut handles),
        PreparationThread::OnDemand
    ));
    let (tx, rx) = mpsc::channel();
    for request in 1..=2 {
        let tx = tx.clone();
        let done = runner
            .run(move || {
                tx.send((request, thread::current().id())).unwrap();
            })
            .unwrap();
        done.join();
    }
    drop(runner);
    let (first, a) = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let (second, b) = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!((first, second), (1, 2));
    assert_eq!(a, b, "no new OS thread during display");
    assert_eq!(handles.len(), 1);
    let handle = handles.pop().unwrap();
    assert_eq!(handle.thread().id(), a);
    handle.join().unwrap();
}

#[test]
fn tc_235_cached_preparation_stopped_helper_declines_more_work() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(rx);
    let runner = PreparationThread::Ready(tx);
    let hold = std::sync::Arc::new(());
    let job = hold.clone();
    assert!(runner.run(move || drop(job)).is_none());
    assert_eq!(std::sync::Arc::strong_count(&hold), 1);
}

#[test]
fn tc_235_cached_preparation_unwind_notifies_waiter_and_runtime() {
    PreparationThread::before_graphics();
    let mut handles = vec![];
    let runner = PreparationThread::for_pool(&mut handles);
    let done = runner.run(|| panic!("fault inside the preparer")).unwrap();
    done.join();
    assert!(handles.pop().unwrap().join().is_err());
    assert!(runner.run(|| unreachable!()).is_none());
}

#[test]
fn tc_235_cached_preparation_failed_startup_keeps_gui_serial() {
    PreparationThread::record_startup(None);
    let mut handles = vec![];
    let runner = PreparationThread::for_pool(&mut handles);
    assert!(handles.is_empty());
    assert!(
        runner.run(|| {}).is_none(),
        "do not retry after GL initialization"
    );
}

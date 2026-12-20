//! Refilter one immutable, committed snapshot. A tab owns its result slot, so
//! queued work cannot accidentally publish into a newer request or another tab.
use super::{Entry, FlistWalkerApp};
use crate::query::{CompiledIgnoreTerms, QueryScope};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock, Weak};

#[derive(Debug, Clone)]
pub(super) struct Snapshot {
    tab: Option<u64>,
    request: Option<u64>,
    root: PathBuf,
    relative: bool,
    filelist: bool,
    files: bool,
    dirs: bool,
    ignore_case: bool,
    use_ignore: bool,
    source: Weak<Vec<Entry>>,
    terms: Weak<crate::ignore_list::IgnoreRules>,
}

impl Snapshot {
    pub(super) fn capture(app: &FlistWalkerApp) -> Option<Self> {
        let runtime = &app.shell.runtime;
        // A mutable kind override or pending discovery must still be consulted
        // by the GUI's budgeted continuation, never copied into a worker.
        let filelist = app.uses_filelist_snapshot();
        let use_ignore =
            app.shell.ui.ignore_list_enabled && !runtime.rules_for_entries(true).is_empty();
        let cached_kind_only = app.cached_filelist_filters_available()
            && (!runtime.include_files || !runtime.include_dirs);
        if !(use_ignore || cached_kind_only)
            || (!filelist
                && (app.kind_resolution_needed_for_filters()
                    || !app.shell.indexing.build.entry_kind_cache.entries.is_empty()))
        {
            return None;
        }
        Some(Self {
            tab: app.current_tab_id(),
            request: app.shell.indexing.pending_request_id,
            root: runtime.root.clone(),
            relative: app.prefer_relative_display(),
            filelist,
            files: runtime.include_files,
            dirs: runtime.include_dirs,
            ignore_case: runtime.ignore_case,
            use_ignore,
            source: Arc::downgrade(&runtime.all_entries),
            terms: Arc::downgrade(runtime.rules_for_entries(true)),
        })
    }

    pub(super) fn matches(&self, app: &FlistWalkerApp) -> bool {
        let runtime = &app.shell.runtime;
        self.tab == app.current_tab_id()
            && self.request == app.shell.indexing.pending_request_id
            && self.root == runtime.root
            && self.relative == app.prefer_relative_display()
            && self.filelist == app.uses_filelist_snapshot()
            && (self.filelist || app.shell.indexing.build.entry_kind_cache.entries.is_empty())
            && self.files == runtime.include_files
            && self.dirs == runtime.include_dirs
            && self.ignore_case == runtime.ignore_case
            && self.use_ignore
                == (app.shell.ui.ignore_list_enabled && !runtime.rules_for_entries(true).is_empty())
            && (self.use_ignore || app.cached_filelist_filters_available())
            && self.source.as_ptr() == Arc::as_ptr(&runtime.all_entries)
            && self.terms.as_ptr() == Arc::as_ptr(runtime.rules_for_entries(true))
    }
}

// Retain no candidate buffers beyond their normal tab lifetime.
pub(in crate::app) struct Published {
    snapshot: Arc<Snapshot>,
    visible: Weak<Vec<Entry>>,
}

impl Published {
    pub(super) fn new(snapshot: Arc<Snapshot>, entries: &Arc<Vec<Entry>>) -> Self {
        Self {
            snapshot,
            visible: Arc::downgrade(entries),
        }
    }

    pub(super) fn matches(&self, app: &FlistWalkerApp) -> bool {
        self.visible.as_ptr() == Arc::as_ptr(&app.shell.runtime.entries)
            && self.snapshot.matches(app)
    }
}

pub(super) type Output = Arc<OnceLock<Vec<Entry>>>;

pub(in crate::app) struct Task {
    snapshot: Arc<Snapshot>,
    entries: Arc<Vec<Entry>>,
    terms: Option<Arc<crate::ignore_list::IgnoreRules>>,
    output: Output,
}

impl Task {
    pub(super) fn submit(app: &mut FlistWalkerApp, snapshot: &Arc<Snapshot>) -> Option<Output> {
        let output = Arc::new(OnceLock::new());
        let task = Self {
            snapshot: Arc::clone(snapshot),
            entries: Arc::clone(&app.shell.runtime.all_entries),
            terms: snapshot
                .use_ignore
                .then(|| Arc::clone(app.shell.runtime.rules_for_entries(true))),
            output: Arc::clone(&output),
        };
        let runtime = app.shell.worker_runtime.as_mut()?;
        if runtime.ignore_filter.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Self>(1);
            let shutdown = runtime.shutdown_token();
            let handle = std::thread::Builder::new()
                .name("flistwalker-ignore-filter".into())
                .spawn(move || {
                    while let Ok(task) = rx.recv() {
                        if shutdown.load(Ordering::Relaxed) {
                            break;
                        }
                        task.run(&shutdown);
                    }
                })
                .ok()?;
            runtime.push("ignore-filter", handle);
            runtime.ignore_filter = Some(tx);
        }
        // Backpressure or disconnection leaves the original GUI continuation intact.
        runtime.ignore_filter.as_ref()?.try_send(task).ok()?;
        Some(output)
    }

    fn run(self, shutdown: &AtomicBool) {
        let policy = &self.snapshot;
        let scope = QueryScope {
            root: Some(&policy.root),
            prefer_relative: policy.relative,
            ignore_case: policy.ignore_case,
        };
        if Arc::strong_count(&self.output) == 1 {
            return;
        }
        let compiled = self
            .terms
            .as_ref()
            .map(|terms| CompiledIgnoreTerms::from_rules(terms, policy.ignore_case));
        // Keep the allocation within the weight charged to this continuation.
        let mut rows = Vec::with_capacity(self.entries.len());
        for chunk in self.entries.chunks(512) {
            if shutdown.load(Ordering::Relaxed) || Arc::strong_count(&self.output) == 1 {
                return;
            }
            for entry in chunk {
                let visible = if policy.filelist {
                    entry.matches_filelist_filter(policy.files, policy.dirs)
                } else {
                    entry.is_visible_for_flags(policy.files, policy.dirs)
                };
                if visible
                    && !compiled.as_ref().zip(self.terms.as_ref()).is_some_and(
                        |(matcher, rules)| {
                            matcher.matches_entry(entry.path(), scope, || rules.is_directory(entry))
                        },
                    )
                {
                    rows.push(entry.clone());
                }
            }
        }
        let _ = self.output.set(rows);
    }
}

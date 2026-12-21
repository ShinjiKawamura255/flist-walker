//! The index worker prepares the expensive part of each FileList batch before
//! publication. The original rows remain authoritative across policy changes,
//! stale routing and Active/Warm handoffs. Both travel in one mailbox slot.
use super::IndexResponseMailbox;
use crate::app::cache::KindHints;
use crate::app::{FlistWalkerApp, IndexEntry, IndexSource};
use crate::entry::Entry;
use crate::ignore_list::IgnoreRules;
use crate::query::{CompiledIgnoreTerms, QueryScope};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct FileListPlan {
    root: PathBuf,
    rules: std::sync::Weak<IgnoreRules>,
    filter: super::FileListFilter,
    uses_ignore: bool,
}

pub(in crate::app) struct FileListBuilder {
    plan: Arc<FileListPlan>,
    rules: Arc<IgnoreRules>,
    ignore: Option<CompiledIgnoreTerms>,
}

pub(in crate::app) struct PreparedBatch {
    plan: Arc<FileListPlan>,
    pub(in crate::app) visible: Vec<Entry>,
    hints: Vec<(u64, usize)>,
    filterable: bool,
}

impl FileListBuilder {
    pub(in crate::app) fn new(mailbox: &IndexResponseMailbox, root: &Path) -> Option<Self> {
        let input = mailbox.ignore_plan.get()?;
        let filter = input.filelist_filter?;
        let rules = mailbox
            .loaded_rules
            .get()
            .unwrap_or(&input.previous)
            .clone();
        let uses_ignore = filter.enabled && !rules.is_empty();
        Some(Self {
            plan: Arc::new(FileListPlan {
                root: root.to_owned(),
                rules: Arc::downgrade(&rules),
                filter,
                uses_ignore,
            }),
            ignore: uses_ignore
                .then(|| CompiledIgnoreTerms::from_rules(&rules, filter.ignore_case)),
            rules,
        })
    }

    pub(in crate::app) fn prepare(
        &self,
        entries: &[IndexEntry],
        current: impl Fn() -> bool,
    ) -> Result<Option<Box<PreparedBatch>>, ()> {
        let p = self.plan.filter;
        let filter = self.plan.uses_ignore || !p.files || !p.dirs;
        let mut visible = Vec::with_capacity(if filter { entries.len() } else { 0 });
        let mut hints = Vec::new();
        let mut filterable = false;
        let mut scratch = String::new();
        let scope = QueryScope {
            root: Some(&self.plan.root),
            prefer_relative: true,
            ignore_case: p.ignore_case,
        };
        for (offset, row) in entries.iter().enumerate() {
            if offset % 128 == 0 && !current() {
                return Err(());
            }
            // Probes can turn a directory marker back into an unresolved link.
            // Use the ordinary ingest path for those and live resolutions.
            if row.kind_known || (row.kind.is_link() && row.kind.is_dir.is_some()) {
                return Ok(None);
            }
            if row.kind.needs_resolution() {
                hints.push((KindHints::key(&row.path), offset));
                filterable |= row.kind.snapshot_is_dir().is_some();
            }
            if filter {
                // Keep the original row for policy changes. Only accepted
                // candidates need a second owned path.
                let kind = row.entry_kind();
                if Entry::kind_matches_filelist_filter(kind, p.files, p.dirs)
                    && !self.ignore.as_ref().is_some_and(|ignore| {
                        ignore.matches_entry_buffered(&row.path, scope, &mut scratch, || {
                            self.rules.is_directory_parts(&row.path, kind)
                        })
                    })
                {
                    visible.push(Entry::new(row.path.clone(), kind));
                }
            }
        }
        Ok(Some(Box::new(PreparedBatch {
            plan: self.plan.clone(),
            visible,
            hints,
            filterable,
        })))
    }
}

impl PreparedBatch {
    pub(in crate::app) fn applicable(&self, app: &FlistWalkerApp, count: usize) -> bool {
        let runtime = &app.shell.runtime;
        let build = &app.shell.indexing.build;
        let p = &self.plan;
        !build.filelist_reload
            && !app.collecting_filelist_only()
            && build.pending_entries.is_empty()
            && build.borrowed_tail_len().saturating_add(count)
                <= super::super::pipeline::MAX_PENDING_INDEX_ENTRIES
            && matches!(build.index.source, IndexSource::FileList(_))
            && !build.entry_kind_cache.hints.has_resolved
            && p.root == runtime.root
            && p.filter.files == runtime.include_files
            && p.filter.dirs == runtime.include_dirs
            && p.filter.ignore_case == runtime.ignore_case
            && p.rules.as_ptr() == Arc::as_ptr(&runtime.ignore_list_terms)
            && p.uses_ignore
                == (app.shell.ui.ignore_list_enabled && !runtime.ignore_list_terms.is_empty())
            && app.should_track_incremental_filtered_entries()
                == (p.uses_ignore || !p.filter.files || !p.filter.dirs)
    }

    pub(in crate::app) fn append(mut self, app: &mut FlistWalkerApp, entries: Vec<IndexEntry>) {
        let track = app.should_track_incremental_filtered_entries();
        let current = app.incremental_entry_filter_current();
        let build = &mut app.shell.indexing.build;
        let initial = build.live_len() == 0 && build.filtered_len() == 0;
        // One cache frame arrives first, then pairs. Start with room for
        // a pair so Vec growth doesn't double from 3072 up to 3M slots
        // for a 2M-row list. Never reserve the full unfiltered count here.
        if initial && !self.visible.is_empty() {
            let slots = build.index.entries.capacity().min(2048);
            let _ = build.incremental_filtered_entries.try_reserve_exact(slots);
        }
        let base = build.live_len();
        let hints = &mut build.entry_kind_cache.hints;
        hints.filterable |= self.filterable;
        for (key, offset) in self.hints {
            hints.insert_key(key, base + offset);
        }
        build
            .index
            .entries
            .extend(entries.into_iter().map(Entry::from));
        build.incremental_filtered_entries.append(&mut self.visible);
        if track && (initial || current) {
            app.mark_incremental_entry_filter_current();
        }
    }
}

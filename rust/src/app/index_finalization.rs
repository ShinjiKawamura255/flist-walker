mod worker;
use super::IndexEntry;
use crate::app::Entry;
use crate::indexer::IndexSource;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
pub(super) use worker::Finalizer;

#[derive(Debug)]
pub(super) struct BackgroundIndexFinalizeIdentity {
    pub(super) tab_id: u64,
    pub(super) request_id: u64,
    pub(super) source: IndexSource,
}

#[derive(Debug)]
pub(super) struct BackgroundIndexFinalizePolicy {
    pub(super) include_files: bool,
    pub(super) include_dirs: bool,
    pub(super) root: PathBuf,
    pub(super) prefer_relative: bool,
    pub(super) ignore_case: bool,
    pub(super) ignore_list_enabled: bool,
    pub(super) ignore_terms_source: Arc<crate::ignore_list::IgnoreRules>,
}

#[derive(Debug)]
pub(super) struct BackgroundIndexFinalizeInputs {
    pub(super) initial_entries: VecDeque<Entry>,
    pub(super) pending_entries: VecDeque<IndexEntry>,
    pub(super) continuation_entries: VecDeque<Entry>,
    pub(super) discarded_entries: VecDeque<Entry>,
    pub(super) discarded_pending_entries: VecDeque<IndexEntry>,
    pub(super) capture_filelist_paths: bool,
}

#[derive(Debug)]
pub(super) struct PendingBackgroundIndexFinalize {
    pub(super) tab_id: u64,
    pub(super) request_id: u64,
    pub(super) source: IndexSource,
    pub(super) include_files: bool,
    pub(super) include_dirs: bool,
    pub(super) root: PathBuf,
    pub(super) prefer_relative: bool,
    pub(super) ignore_case: bool,
    pub(super) ignore_list_enabled: bool,
    pub(super) ignore_terms_source: Arc<crate::ignore_list::IgnoreRules>,
    pub(super) ignore_terms: Option<Arc<crate::query::CompiledIgnoreTerms>>,
    pub(super) initial_entries: VecDeque<Entry>,
    pub(super) pending_entries: VecDeque<IndexEntry>,
    pub(super) continuation_entries: VecDeque<Entry>,
    pub(super) discarded_entries: VecDeque<Entry>,
    pub(super) discarded_pending_entries: VecDeque<IndexEntry>,
    pub(super) hints: super::cache::KindHints,
    pub(super) completed_entries: Vec<Entry>,
    pub(super) filtered_entries: Option<Vec<Entry>>,
    pub(super) filter_cursor: usize,
    pub(super) unresolved_kind_paths: VecDeque<PathBuf>,
    pub(super) unresolved_kind_paths_set: HashSet<PathBuf>,
    pub(super) kind_cursor: usize,
    pub(super) capture_filelist_paths: bool,
    pub(super) filelist_paths: Option<crate::indexer::WalkSnapshot>,
    pub(super) scratch_reclaimed: bool,
    pub(super) active_filelist_only: bool,
    job: Option<Arc<worker::Job>>,
}

#[derive(Debug, Default)]
pub(super) struct BackgroundIndexFinalizeScratch {
    initial_entries: VecDeque<Entry>,
    pending_entries: VecDeque<IndexEntry>,
    continuation_entries: VecDeque<Entry>,
    discarded_entries: VecDeque<Entry>,
    discarded_pending_entries: VecDeque<IndexEntry>,
}

#[derive(Debug, Default)]
pub(super) struct BackgroundIndexFilterScratch {
    filtered_entries: Option<Vec<Entry>>,
    filter_cursor: usize,
    unresolved_kind_paths: VecDeque<PathBuf>,
    unresolved_kind_paths_set: HashSet<PathBuf>,
    kind_cursor: usize,
    filelist_paths: Option<crate::indexer::WalkSnapshot>,
}

impl BackgroundIndexFinalizeScratch {
    pub(super) fn heavy_resource_weight(&self) -> usize {
        self.initial_entries
            .capacity()
            .saturating_add(self.pending_entries.capacity())
            .saturating_add(self.continuation_entries.capacity())
            .saturating_add(self.discarded_entries.capacity())
            .saturating_add(self.discarded_pending_entries.capacity())
    }
}

impl BackgroundIndexFilterScratch {
    pub(super) fn heavy_resource_weight(&self) -> usize {
        self.filtered_entries
            .as_ref()
            .map_or(0, Vec::capacity)
            .saturating_add(self.unresolved_kind_paths.capacity())
            .saturating_add(self.unresolved_kind_paths_set.capacity())
            .saturating_add(self.filelist_paths.as_ref().map_or(0, |p| p.capacity()))
    }
}

impl PendingBackgroundIndexFinalize {
    // The first rows are moved intact from the active build. Their Walker
    // index follows them through the handoff and back to the committed tab.
    pub(super) fn take_walker_prefix(
        &mut self,
        build: &mut super::tab_state::TabBuildPayload,
        results: &[(PathBuf, f64)],
    ) {
        if matches!(self.source, IndexSource::Walker)
            && matches!(build.index.source, IndexSource::Walker)
            && !build.creation_only
            && self.discarded_entries.is_empty()
        {
            self.hints = build.entry_kind_cache.take_walker_hints();
            // The finalizer may take exclusive ownership of all rows. Keep
            // only the displayed page (GUI limit) readable without a lock.
            // On commit the existing hints swap replaces this temporary page.
            let (prefix, tail) = self.initial_entries.as_slices();
            for (path, _) in results.iter().take(1000) {
                if let Some(kind) = self
                    .hints
                    .walker_resolution(path)
                    .or_else(|| self.hints.walker_kind(path, prefix, tail))
                {
                    build.entry_kind_cache.hints.hold_display_kind(path, kind);
                }
            }
        }
    }

    pub(super) fn new(
        identity: BackgroundIndexFinalizeIdentity,
        policy: BackgroundIndexFinalizePolicy,
        inputs: BackgroundIndexFinalizeInputs,
    ) -> Self {
        let BackgroundIndexFinalizeIdentity {
            tab_id,
            request_id,
            source,
        } = identity;
        let BackgroundIndexFinalizePolicy {
            include_files,
            include_dirs,
            root,
            prefer_relative,
            ignore_case,
            ignore_list_enabled,
            ignore_terms_source,
        } = policy;
        let BackgroundIndexFinalizeInputs {
            initial_entries,
            pending_entries,
            continuation_entries,
            discarded_entries,
            discarded_pending_entries,
            capture_filelist_paths,
        } = inputs;
        let selected_len = initial_entries
            .len()
            .saturating_add(pending_entries.len())
            .saturating_add(continuation_entries.len());
        let ignore_list_enabled = ignore_list_enabled && !ignore_terms_source.is_empty();
        let ignore_terms = ignore_list_enabled.then(|| {
            Arc::new(crate::query::CompiledIgnoreTerms::from_rules(
                &ignore_terms_source,
                ignore_case,
            ))
        });
        let needs_filter = !include_files || !include_dirs || ignore_terms.is_some();
        let tracks_unknown_kinds =
            matches!(source, IndexSource::Walker) && (!include_files || !include_dirs);
        Self {
            tab_id,
            request_id,
            source,
            include_files,
            include_dirs,
            root,
            prefer_relative,
            ignore_case,
            ignore_list_enabled,
            ignore_terms_source,
            ignore_terms,
            initial_entries,
            pending_entries,
            continuation_entries,
            discarded_entries,
            discarded_pending_entries,
            hints: Default::default(),
            completed_entries: Vec::with_capacity(selected_len),
            filtered_entries: needs_filter.then(|| Vec::with_capacity(selected_len)),
            filter_cursor: 0,
            unresolved_kind_paths: if tracks_unknown_kinds {
                VecDeque::with_capacity(selected_len)
            } else {
                VecDeque::new()
            },
            unresolved_kind_paths_set: if tracks_unknown_kinds {
                HashSet::with_capacity(selected_len)
            } else {
                HashSet::new()
            },
            kind_cursor: 0,
            capture_filelist_paths,
            filelist_paths: capture_filelist_paths
                .then(|| crate::indexer::WalkSnapshot::with_capacity(selected_len)),
            scratch_reclaimed: false,
            active_filelist_only: false,
            job: None,
        }
    }

    pub(super) fn heavy_resource_weight(&self) -> usize {
        if let Some(job) = &self.job {
            return job.weight_at_submission;
        }
        self.initial_entries
            .capacity()
            .saturating_add(self.pending_entries.capacity())
            .saturating_add(self.continuation_entries.capacity())
            .saturating_add(self.discarded_entries.capacity())
            .saturating_add(self.discarded_pending_entries.capacity())
            .saturating_add(self.completed_entries.capacity())
            .saturating_add(self.hints.len())
            .saturating_add(self.filtered_entries.as_ref().map_or(0, Vec::capacity))
            .saturating_add(self.unresolved_kind_paths.capacity())
            .saturating_add(self.unresolved_kind_paths_set.capacity())
            .saturating_add(self.filelist_paths.as_ref().map_or(0, |p| p.capacity()))
    }

    pub(super) fn is_complete(&self) -> bool {
        let output_complete = match (&self.filtered_entries, &self.filelist_paths) {
            (Some(_), _) => self.filter_cursor == self.completed_entries.len(),
            (None, Some(paths)) => paths.len() == self.completed_entries.len(),
            (None, None) => true,
        };
        self.job.is_none()
            && self.initial_entries.is_empty()
            && self.pending_entries.is_empty()
            && self.continuation_entries.is_empty()
            && output_complete
            && (!matches!(self.source, IndexSource::Walker)
                || (self.include_files && self.include_dirs)
                || self.kind_cursor == self.completed_entries.len())
    }

    pub(super) fn filter_policy_matches(
        &self,
        include_files: bool,
        include_dirs: bool,
        ignore_case: bool,
        enabled: bool,
        terms: &Arc<crate::ignore_list::IgnoreRules>,
    ) -> bool {
        let enabled = enabled && !terms.is_empty();
        self.include_files == include_files
            && self.include_dirs == include_dirs
            && self.ignore_case == ignore_case
            && self.ignore_list_enabled == enabled
            && Arc::ptr_eq(&self.ignore_terms_source, terms)
    }

    pub(super) fn take_filter_scratch(&mut self) -> BackgroundIndexFilterScratch {
        BackgroundIndexFilterScratch {
            filtered_entries: self.filtered_entries.take(),
            filter_cursor: self.filter_cursor,
            unresolved_kind_paths: std::mem::take(&mut self.unresolved_kind_paths),
            unresolved_kind_paths_set: std::mem::take(&mut self.unresolved_kind_paths_set),
            kind_cursor: self.kind_cursor,
            filelist_paths: self.filelist_paths.take(),
        }
    }

    pub(super) fn restore_filter_scratch(&mut self, scratch: BackgroundIndexFilterScratch) {
        self.filtered_entries = scratch.filtered_entries;
        self.filter_cursor = scratch.filter_cursor;
        self.unresolved_kind_paths = scratch.unresolved_kind_paths;
        self.unresolved_kind_paths_set = scratch.unresolved_kind_paths_set;
        self.kind_cursor = scratch.kind_cursor;
        self.filelist_paths = scratch.filelist_paths;
    }

    pub(super) fn apply_filter_policy(
        &mut self,
        include_files: bool,
        include_dirs: bool,
        ignore_case: bool,
        enabled: bool,
        terms: Arc<crate::ignore_list::IgnoreRules>,
    ) {
        let enabled = enabled && !terms.is_empty();
        self.include_files = include_files;
        self.include_dirs = include_dirs;
        self.ignore_case = ignore_case;
        self.ignore_list_enabled = enabled;
        self.ignore_terms_source = Arc::clone(&terms);
        self.ignore_terms = enabled.then(|| {
            Arc::new(crate::query::CompiledIgnoreTerms::from_rules(
                &terms,
                self.ignore_case,
            ))
        });
        let needs_filter = !self.include_files || !self.include_dirs || enabled;
        self.filtered_entries =
            needs_filter.then(|| Vec::with_capacity(self.completed_entries.capacity()));
        self.filter_cursor = 0;
        self.unresolved_kind_paths = if matches!(self.source, IndexSource::Walker)
            && (!self.include_files || !self.include_dirs)
        {
            VecDeque::with_capacity(self.completed_entries.capacity())
        } else {
            VecDeque::new()
        };
        self.unresolved_kind_paths_set = if matches!(self.source, IndexSource::Walker)
            && (!self.include_files || !self.include_dirs)
        {
            HashSet::with_capacity(self.completed_entries.capacity())
        } else {
            HashSet::new()
        };
        self.kind_cursor = 0;
        if self.capture_filelist_paths {
            self.filelist_paths = Some(crate::indexer::WalkSnapshot::with_capacity(
                self.completed_entries.capacity(),
            ));
        }
    }

    pub(super) fn take_scratch(&mut self) -> BackgroundIndexFinalizeScratch {
        BackgroundIndexFinalizeScratch {
            initial_entries: std::mem::take(&mut self.initial_entries),
            pending_entries: std::mem::take(&mut self.pending_entries),
            continuation_entries: std::mem::take(&mut self.continuation_entries),
            discarded_entries: std::mem::take(&mut self.discarded_entries),
            discarded_pending_entries: std::mem::take(&mut self.discarded_pending_entries),
        }
    }

    pub(super) fn restore_scratch(&mut self, scratch: BackgroundIndexFinalizeScratch) {
        self.initial_entries = scratch.initial_entries;
        self.pending_entries = scratch.pending_entries;
        self.continuation_entries = scratch.continuation_entries;
        self.discarded_entries = scratch.discarded_entries;
        self.discarded_pending_entries = scratch.discarded_pending_entries;
    }

    pub(super) fn advance(&mut self, max_entries: usize, frame_budget: std::time::Duration) {
        let started = std::time::Instant::now();
        let mut processed = 0usize;
        // A policy change discards the output, not the consumed entries. With
        // no filter, restore that prefix before appending any new input.
        if self.filtered_entries.is_none() {
            if let Some(paths) = self.filelist_paths.as_mut() {
                while paths.len() < self.completed_entries.len() {
                    if processed >= max_entries || started.elapsed() >= frame_budget {
                        return;
                    }
                    let entry = &self.completed_entries[paths.len()];
                    paths.push(entry.path.to_path_buf(), entry.kind);
                    processed += 1;
                }
            }
        }
        while processed < max_entries && started.elapsed() < frame_budget {
            let next = self
                .initial_entries
                .pop_front()
                .or_else(|| self.pending_entries.pop_front().map(Entry::from))
                .or_else(|| self.continuation_entries.pop_front());
            if let Some(entry) = next {
                if self.filtered_entries.is_none() {
                    if let Some(paths) = self.filelist_paths.as_mut() {
                        paths.push(entry.path.to_path_buf(), entry.kind);
                    }
                }
                if let Some(kind) = entry.kind {
                    let row = self.completed_entries.len();
                    match self.source {
                        IndexSource::FileList(_) => self.hints.observe(entry.path(), row, kind),
                        IndexSource::Walker
                            if !self.active_filelist_only || self.capture_filelist_paths =>
                        {
                            self.hints.observe_walker(entry.path(), row)
                        }
                        _ => {}
                    }
                }
                self.completed_entries.push(entry);
            } else {
                break;
            }
            processed = processed.saturating_add(1);
        }
        while processed < max_entries
            && started.elapsed() < frame_budget
            && self.initial_entries.is_empty()
            && self.pending_entries.is_empty()
            && self.continuation_entries.is_empty()
            && matches!(self.source, IndexSource::Walker)
            && (!self.include_files || !self.include_dirs)
            && self.kind_cursor < self.completed_entries.len()
        {
            let entry = &self.completed_entries[self.kind_cursor];
            if entry.kind.is_none() && self.hints.walker_resolution(entry.path()).is_none() {
                self.unresolved_kind_paths_set
                    .insert(entry.path.to_path_buf());
                self.unresolved_kind_paths
                    .push_back(entry.path.to_path_buf());
            }
            self.kind_cursor = self.kind_cursor.saturating_add(1);
            processed = processed.saturating_add(1);
        }
        while processed < max_entries
            && started.elapsed() < frame_budget
            && self.initial_entries.is_empty()
            && self.pending_entries.is_empty()
            && self.continuation_entries.is_empty()
            && self.filtered_entries.is_some()
            && self.filter_cursor < self.completed_entries.len()
        {
            let entry = &self.completed_entries[self.filter_cursor];
            let ignored = self.ignore_terms.as_ref().is_some_and(|compiled| {
                compiled.matches_entry(
                    entry.path(),
                    crate::query::QueryScope {
                        root: Some(&self.root),
                        prefer_relative: self.prefer_relative,
                        ignore_case: self.ignore_case,
                    },
                    || self.ignore_terms_source.is_directory(entry),
                )
            });
            let visible = if matches!(self.source, IndexSource::FileList(_)) {
                entry.matches_filelist_filter(self.include_files, self.include_dirs)
            } else if let Some(kind) = self.hints.walker_resolution(entry.path()) {
                kind.is_visible_for_flags(self.include_files, self.include_dirs)
            } else {
                entry.is_visible_for_flags(self.include_files, self.include_dirs)
            };
            if !ignored && visible {
                if let Some(paths) = self.filelist_paths.as_mut() {
                    paths.push(entry.path.to_path_buf(), entry.kind);
                }
                if let Some(filtered_entries) = self.filtered_entries.as_mut() {
                    filtered_entries.push(entry.clone());
                }
            }
            self.filter_cursor = self.filter_cursor.saturating_add(1);
            processed = processed.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use std::time::Duration;

    #[test]
    fn filelist_paths_restart_from_empty_when_filter_policy_changes() {
        let root = PathBuf::from("root");
        let names = ["kept-0.txt", "ignored-1.txt", "kept-2.txt", "ignored-3.txt"];
        let terms = Arc::new(vec!["ignored".to_string()].into());
        let empty = Arc::new(crate::ignore_list::IgnoreRules::default());
        for (before, after, initial_terms, next_terms) in [
            (false, true, &empty, &terms),
            (false, false, &terms, &terms),
            (true, false, &terms, &terms),
            (true, true, &empty, &empty),
        ] {
            let entries = names
                .into_iter()
                .map(|name| Entry::new(root.join(name), Some(EntryKind::file())))
                .collect();
            let mut finalizer = PendingBackgroundIndexFinalize::new(
                BackgroundIndexFinalizeIdentity {
                    tab_id: 1,
                    request_id: 2,
                    source: IndexSource::Walker,
                },
                BackgroundIndexFinalizePolicy {
                    include_files: true,
                    include_dirs: true,
                    root: root.clone(),
                    prefer_relative: false,
                    ignore_case: true,
                    ignore_list_enabled: before,
                    ignore_terms_source: Arc::clone(initial_terms),
                },
                BackgroundIndexFinalizeInputs {
                    initial_entries: entries,
                    pending_entries: VecDeque::new(),
                    continuation_entries: VecDeque::new(),
                    discarded_entries: VecDeque::new(),
                    discarded_pending_entries: VecDeque::new(),
                    capture_filelist_paths: true,
                },
            );

            // With filtering enabled, first drain all inputs, then filter two.
            let filtering = before && !initial_terms.is_empty();
            finalizer.advance(if filtering { 6 } else { 2 }, Duration::from_secs(1));
            assert_eq!(
                finalizer.filelist_paths.as_ref().unwrap().len(),
                if filtering { 1 } else { 2 }
            );
            let old_output = finalizer.take_filter_scratch();
            // Toggle case when Ignore List itself stays unchanged.
            finalizer.apply_filter_policy(
                true,
                true,
                before != after,
                after,
                Arc::clone(next_terms),
            );
            drop(old_output);
            assert!(!finalizer.is_complete());
            for _ in 0..8 {
                let count = finalizer.filelist_paths.as_ref().unwrap().len();
                finalizer.advance(1, Duration::from_secs(1));
                assert!(finalizer.filelist_paths.as_ref().unwrap().len() <= count + 1);
                if finalizer.is_complete() {
                    break;
                }
            }
            assert!(finalizer.is_complete());
            let expected = if after && !next_terms.is_empty() {
                vec![root.join("kept-0.txt"), root.join("kept-2.txt")]
            } else {
                names.map(|name| root.join(name)).to_vec()
            };
            assert_eq!(
                finalizer.filelist_paths.map(|rows| rows.paths),
                Some(expected),
                "before={before} after={after}"
            );
        }
    }
}

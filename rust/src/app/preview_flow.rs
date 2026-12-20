use super::{match_positions_with_kind, EntryKind, FlistWalkerApp, HighlightCacheKey};
use crate::app::PreviewRequest;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
impl FlistWalkerApp {
    pub(super) fn clear_preview_cache(&mut self) {
        self.shell.cache.preview.clear();
    }

    pub(super) fn cache_preview(&mut self, path: PathBuf, preview: String) {
        self.shell
            .cache
            .preview
            .insert_bounded(path, preview, Self::PREVIEW_CACHE_MAX_BYTES);
    }

    pub(super) fn clear_highlight_cache(&mut self) {
        self.shell.cache.highlight.clear();
    }

    pub(super) fn ensure_highlight_cache_scope(&mut self, prefer_relative: bool) {
        let query = self.shell.runtime.query_state.query.clone();
        let root = self.shell.runtime.root.clone();
        let use_regex = self.shell.runtime.use_regex;
        let ignore_case = self.shell.runtime.ignore_case;
        if self.shell.cache.highlight.matches_scope(
            &query,
            &root,
            use_regex,
            ignore_case,
            prefer_relative,
        ) {
            return;
        }
        self.shell.cache.highlight.reset_scope(
            query,
            root,
            use_regex,
            ignore_case,
            prefer_relative,
        );
    }

    fn cache_highlight_positions_for_key(&mut self, key: HighlightCacheKey, positions: Vec<u16>) {
        self.shell
            .cache
            .highlight
            .insert_bounded(key, positions, Self::HIGHLIGHT_CACHE_MAX);
    }

    fn compact_highlight_positions(positions: HashSet<usize>) -> Vec<u16> {
        let mut compact = positions
            .into_iter()
            .filter_map(|idx| u16::try_from(idx).ok())
            .collect::<Vec<_>>();
        compact.sort_unstable();
        compact.dedup();
        compact
    }

    pub(super) fn highlight_positions_for_path_cached(
        &mut self,
        path: &Path,
        prefer_relative: bool,
    ) -> Arc<Vec<u16>> {
        static EMPTY: OnceLock<Arc<Vec<u16>>> = OnceLock::new();

        self.ensure_highlight_cache_scope(prefer_relative);
        if self.shell.runtime.query_state.query.trim().is_empty() {
            return Arc::clone(EMPTY.get_or_init(|| Arc::new(Vec::new())));
        }

        let key = HighlightCacheKey {
            is_dir: self.find_entry_kind(path).and_then(|k| k.is_dir),
            path: path.to_path_buf(),
            prefer_relative,
            use_regex: self.shell.runtime.use_regex,
            ignore_case: self.shell.runtime.ignore_case,
        };

        if let Some(positions) = self.shell.cache.highlight.get(&key) {
            return positions;
        }

        let positions = self
            .shell
            .cache
            .highlight
            .compiled()
            .map(|compiled| {
                Self::compact_highlight_positions(match_positions_with_kind(
                    path,
                    &self.shell.runtime.root,
                    &compiled,
                    prefer_relative,
                    key.is_dir,
                ))
            })
            .unwrap_or_default();
        self.cache_highlight_positions_for_key(key.clone(), positions);
        self.shell
            .cache
            .highlight
            .get(&key)
            .unwrap_or_else(|| Arc::clone(EMPTY.get_or_init(|| Arc::new(Vec::new()))))
    }

    pub(super) fn is_highlighted_position(positions: &[u16], idx: usize) -> bool {
        let Ok(idx16) = u16::try_from(idx) else {
            return false;
        };
        positions.binary_search(&idx16).is_ok()
    }

    fn current_result_kind(&self) -> Option<EntryKind> {
        let row = self.shell.runtime.current_row?;
        let (path, _) = self.shell.runtime.results.get(row)?;
        self.find_entry_kind(path)
    }

    pub(super) fn set_preview_visible(&mut self, visible: bool) {
        self.shell.ui.set_show_preview(visible);
        if !visible {
            self.clear_preview_cache();
            if let Some(id) = self.shell.worker_bus.preview.pending_request_id {
                self.take_preview_request_tab(id);
                let _ = self.shell.worker_bus.preview.freshness.compare_exchange(
                    id,
                    u64::MAX,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
        } else if self.shell.worker_bus.preview.in_progress
            && self
                .shell
                .runtime
                .current_row
                .and_then(|row| self.shell.runtime.results.get(row))
                .is_some_and(|(path, _)| self.preview_view_matches_current(path))
        {
            return;
        }
        // The normal preview path also settles a hidden or empty selection.
        self.request_preview_for_current();
    }

    pub(super) fn request_preview_for_current(&mut self) {
        self.request_preview(false);
    }

    pub(super) fn refresh_preview_for_current(&mut self) {
        self.request_preview(true);
    }

    fn request_preview_kind(&mut self, path: PathBuf) {
        self.clear_paged_preview();
        self.shell
            .runtime
            .set_preview("Resolving entry type...".to_string());
        let tab = self.current_tab_id().unwrap_or_default();
        let epoch = self.shell.indexing.kind_resolution_epoch;
        if self.current_preview_offer_path().is_none() {
            self.shell.worker_bus.preview.clear_request();
            if self.parked_preview_request.is_none()
                && self.deferred_preview_response.is_none()
                && self.deferred_latest_preview_request.is_none()
            {
                self.shell
                    .worker_bus
                    .preview
                    .offer_preview(tab, epoch, &path);
                #[cfg(test)]
                if let Some(offer) = self.shell.worker_bus.preview.offer.as_ref() {
                    self.shell.indexing.perf_aux_dispatch(
                        "preview",
                        offer.id,
                        tab,
                        epoch,
                        Some(path.clone()),
                        1,
                    );
                }
            }
        }
        self.queue_preview_kind(path);
        self.pump_kind_resolution_requests();
    }

    pub(super) fn current_preview_offer_path(&self) -> Option<&Path> {
        let offer = self.shell.worker_bus.preview.offer.as_ref()?;
        let runtime = &self.shell.runtime;
        let (path, _) = runtime.results.get(runtime.current_row?)?;
        (self.shell.ui.show_preview
            && offer.matches(
                self.current_tab_id()?,
                self.shell.indexing.kind_resolution_epoch,
                path,
            ))
        .then_some(path.as_path())
    }

    pub(super) fn accept_resolved_preview(&mut self) -> bool {
        let Some(path) = self.current_preview_offer_path() else {
            return false;
        };
        if self.current_result_kind() != Some(EntryKind::file()) {
            return false;
        }
        let path = path.to_owned();
        let Some(id) = self.shell.worker_bus.preview.finish_offer(true) else {
            return false;
        };
        self.bind_preview_request_to_current_tab(id);
        self.shell
            .runtime
            .set_preview("Loading preview...".to_string());
        self.prepare_paged_preview_initial(&path, id);
        true
    }

    fn request_preview(&mut self, revalidate: bool) {
        if !self.shell.ui.show_preview {
            self.clear_paged_preview();
            self.shell.runtime.clear_preview();
            self.shell.worker_bus.preview.clear_request();
            return;
        }

        if let Some(row) = self.shell.runtime.current_row {
            if let Some((path, _)) = self.shell.runtime.results.get(row) {
                let preserve = revalidate && self.preview_view_matches_current(path);
                let retirement_pending = self.parked_preview_request.is_some()
                    || self.deferred_preview_response.is_some();
                if preserve
                    && (self.shell.worker_bus.preview.in_progress
                        || retirement_pending && self.paged_preview_for_current().is_some())
                {
                    self.paged_preview_view.revalidate_pending = true;
                    // Keep only an intent while a load or document retirement owns capacity.
                    return;
                }
                let document = preserve
                    .then(|| self.paged_preview_for_current().cloned())
                    .flatten();
                if let Some(cached) = self.shell.cache.preview.get(path).filter(|_| !revalidate) {
                    self.shell.runtime.set_preview(cached.to_string());
                    self.shell.worker_bus.preview.clear_request();
                    self.clear_paged_preview();
                    return;
                }
                let path = path.clone();

                let Some(kind) = self
                    .current_result_kind()
                    .or_else(|| preserve.then_some(EntryKind::file()))
                else {
                    self.request_preview_kind(path);
                    return;
                };
                // A dangling/inaccessible link still has useful link metadata.
                let Some(is_dir) = kind
                    .is_dir
                    .or_else(|| (kind.is_link() || preserve).then_some(false))
                else {
                    if kind.needs_resolution() {
                        self.request_preview_kind(path);
                    } else {
                        self.clear_paged_preview();
                        self.shell
                            .runtime
                            .set_preview("<preview unavailable>".to_string());
                        self.shell.worker_bus.preview.clear_request();
                    }
                    return;
                };

                if !preserve {
                    self.shell
                        .runtime
                        .set_preview("Loading preview...".to_string());
                }
                let request_id = self.shell.worker_bus.preview.begin_request();
                self.bind_preview_request_to_current_tab(request_id);
                if !preserve {
                    self.prepare_paged_preview_initial(&path, request_id);
                } else {
                    self.prepare_preview_revalidation(&path, request_id);
                }
                let req = PreviewRequest {
                    revalidate,
                    request_id,
                    path,
                    is_dir,
                    document,
                };
                #[cfg(test)]
                self.shell.indexing.perf_aux_dispatch(
                    "preview",
                    request_id,
                    self.current_tab_id().unwrap_or_default(),
                    self.shell.indexing.kind_resolution_epoch,
                    Some(req.path.clone()),
                    1,
                );
                if !self.queue_preview_request(req) {
                    self.fail_preview_worker();
                }
                return;
            }
        }
        self.shell.runtime.clear_preview();
        self.clear_paged_preview();
        self.shell.worker_bus.preview.clear_request();
    }
}

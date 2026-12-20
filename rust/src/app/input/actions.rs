use super::super::{normalize_path_for_display, ActionRequest, FlistWalkerApp};
use eframe::egui;
use std::path::PathBuf;

enum Activation {
    Keyboard { editing: bool },
    Toolbar,
    ClickedRow(usize),
}

enum PaintTarget {
    ExistingPins,
    Selection,
    RowDestination,
}

impl FlistWalkerApp {
    pub(in crate::app) fn execute_result_row_for_activation(
        &mut self,
        row: usize,
        open_parent_for_files: bool,
    ) {
        self.activate(Activation::ClickedRow(row), open_parent_for_files);
    }

    pub(in crate::app) fn selection_matches_paint(&mut self) -> bool {
        self.target_matches_paint(if self.shell.runtime.pinned_paths.is_empty() {
            PaintTarget::Selection
        } else {
            PaintTarget::ExistingPins
        })
    }

    pub(super) fn current_row_matches_paint(&mut self) -> bool {
        self.target_matches_paint(PaintTarget::Selection)
    }

    pub(super) fn row_destination_matches_paint(&mut self) -> bool {
        self.target_matches_paint(PaintTarget::RowDestination)
    }

    fn target_matches_paint(&mut self, target: PaintTarget) -> bool {
        let Some((tab, painted)) = &self.shell.ui.painted_selection else {
            // No result surface has been presented yet.
            return true;
        };
        let selected = self.shell.runtime.current_row.and_then(|row| {
            self.shell
                .runtime
                .results
                .get(row)
                .map(|(path, _)| (row, path))
        });
        let matches = self.current_tab_id() == Some(*tab)
            && match target {
                PaintTarget::ExistingPins => true,
                PaintTarget::Selection => {
                    selected.is_some_and(|(_, path)| Some(path) == painted.as_ref())
                }
                PaintTarget::RowDestination => selected.is_some_and(|(row, path)| {
                    let rows = &self.shell.ui.painted_rows;
                    rows.binary_search_by_key(&row, |entry| entry.row)
                        .is_ok_and(|index| rows[index].path == *path)
                }),
            };
        if !matches && self.shell.runtime.current_row.is_some() {
            self.request_scroll_to_current();
            self.set_notice(
                "Selection changed or was out of view. Check the highlighted row and try again.",
            );
        }
        matches
    }

    /// pinned selection 優先で action 対象 path を列挙する。
    fn selected_paths(&self) -> Vec<PathBuf> {
        if !self.shell.runtime.pinned_paths.is_empty() {
            return self.shell.runtime.pinned_paths.iter().cloned().collect();
        }
        self.shell
            .runtime
            .current_row
            .and_then(|row| {
                self.shell
                    .runtime
                    .results
                    .get(row)
                    .map(|(p, _)| vec![p.clone()])
            })
            .unwrap_or_default()
    }

    pub(in crate::app) fn activation_input_reserved(&self, ctx: &egui::Context) -> bool {
        let updates = &self.shell.features.update.state;
        // A failed reload can remove the document or even clear focus
        // (worker disconnect) before we process the previous paint's input.
        (self.shell.ui.painted_preview_focus
            && (!self.paged_preview_view.controls_focused
                || (self.paged_preview_for_current().is_none()
                    && !self.preview_controls_loading_current())))
            || self.query_composing(ctx)
            || egui::Popup::is_any_open(ctx)
            || self.shell.runtime.query_state.is_history_search_active()
            || self.shell.ui.selection_inspector.is_some()
            || self.shell.ui.help_open
            || self.settings_dialog.is_open()
            || self.shell.features.presets.picker.open
            || self.current_filelist_dialog_kind().is_some()
            || self.update_choice_visible()
            || updates.previous_update_failure.is_some()
            || updates.install_failure.is_some()
            || updates.check_failure.is_some()
    }

    fn result_row_ready(&self) -> bool {
        let floor = self.shell.runtime.query_state.activation_index_floor;
        let current_catalog = floor == 0
            || self
                .shell
                .runtime
                .freshness
                .as_ref()
                .is_some_and(|s| s.request_id >= floor)
            || (self.shell.indexing.build.live_results_only
                && self
                    .shell
                    .indexing
                    .pending_request_id
                    .is_some_and(|id| id >= floor));
        let deferred_search = self.shell.indexing.pending_finish.is_some()
            && self.shell.indexing.search_resume_pending;
        current_catalog
            && !deferred_search
            && !(self.shell.search.in_progress()
                || self.shell.search.pending_request_id().is_some()
                || self.active_entry_filter_pending()
                || self.shell.worker_bus.sort.in_progress
                || self.shell.runtime.query_state.sort_failed
                || self.current_search_error().is_some())
    }

    fn activation_ready(&self, clicked_row: bool) -> bool {
        !self.shell.ui.activation.as_ref().is_some_and(|frame| {
            frame.blocked || frame.consumed || frame.source_tab != self.current_tab_id()
        }) && ((!clicked_row && !self.shell.runtime.pinned_paths.is_empty())
            || self.result_row_ready())
    }

    pub(in crate::app) fn row_activation_enabled(&self) -> bool {
        self.activation_ready(true)
    }

    pub(in crate::app) fn selection_activation_enabled(&self) -> bool {
        self.activation_ready(false)
    }

    pub(in crate::app) fn execute_selected(&mut self) {
        self.activate(Activation::Toolbar, false);
    }

    #[cfg(test)]
    pub(in crate::app) fn execute_selected_for_activation(&mut self, reveal: bool) {
        self.activate_from_key(reveal, false);
    }

    pub(super) fn activate_from_key(&mut self, reveal: bool, editing: bool) {
        self.activate(Activation::Keyboard { editing }, reveal);
    }

    // The sole request boundary. A key observes PINs at its position in the
    // event stream. Pointer gestures must still belong to the same paint.
    fn activate(&mut self, activation: Activation, open_parent_for_files: bool) {
        let ready = self.activation_ready(matches!(activation, Activation::ClickedRow(_)));
        if let Some(frame) = self.shell.ui.activation.as_mut() {
            frame.consumed = true;
        }
        if !ready || matches!(activation, Activation::Keyboard { editing: true }) {
            self.set_notice("Check the new results and confirm again.");
            return;
        }
        if !matches!(activation, Activation::Keyboard { .. })
            && self.shell.ui.activation.is_some()
            && self.shell.ui.frame_pin_revision != self.shell.ui.pin_revision
        {
            return;
        }
        let paths = match activation {
            Activation::ClickedRow(row) => {
                let Some(_) = self.shell.runtime.results.get(row) else {
                    return;
                };
                if self.shell.ui.activation.is_some()
                    && (self.shell.runtime.current_row != Some(row)
                        || !self.row_destination_matches_paint())
                {
                    return;
                }
                vec![self.shell.runtime.results[row].0.clone()]
            }
            Activation::Keyboard { .. } | Activation::Toolbar => {
                if !self.selection_matches_paint() {
                    return;
                }
                self.selected_paths()
            }
        };
        if paths.is_empty() {
            return;
        }
        if let Some(blocked) = self.first_action_path_outside_root(&paths) {
            self.clear_current_tab_action_request_state();
            self.set_notice(format!(
                "Action blocked: path is outside current root: {}",
                normalize_path_for_display(&blocked)
            ));
            return;
        }

        let request_id = self.shell.worker_bus.action.allocate_request_id();
        let tab_id = self.current_tab_id();
        if !self
            .shell
            .worker_bus
            .action
            .prepare_request(request_id, &self.shell.runtime.root)
        {
            self.set_notice("Action worker is unavailable");
            return;
        }
        let req = ActionRequest {
            request_id,
            root: self.shell.runtime.root.clone(),
            paths: paths.clone(),
            open_parent_for_files,
        };
        match self.shell.worker_bus.action.tx.try_send(req) {
            Ok(()) => {
                super::super::worker::channel::trace_worker_load(
                    &self.shell.worker_bus.action.tx,
                    "action",
                    "accepted",
                    super::super::worker::channel::WorkerTraceContext {
                        worker_id: "ui-dispatch",
                        request_id: Some(request_id),
                        tab_id,
                        epoch: None,
                        outcome: "accepted",
                    },
                );
                self.shell.worker_bus.action.accept_request(request_id);
                self.bind_action_request_to_current_tab(request_id);
                if paths.len() == 1 {
                    if open_parent_for_files {
                        self.set_notice(format!(
                            "Action: open containing folder for {}",
                            normalize_path_for_display(&paths[0])
                        ));
                    } else {
                        self.set_notice(format!(
                            "Action: {}",
                            normalize_path_for_display(&paths[0])
                        ));
                    }
                } else if open_parent_for_files {
                    self.set_notice(format!(
                        "Action: queued {} containing folder items",
                        paths.len()
                    ));
                } else {
                    self.set_notice(format!("Action: queued {} items", paths.len()));
                }
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.shell.worker_bus.action.invalidate_request(request_id);
                super::super::worker::channel::trace_worker_load(
                    &self.shell.worker_bus.action.tx,
                    "action",
                    "full",
                    super::super::worker::channel::WorkerTraceContext {
                        worker_id: "ui-dispatch",
                        request_id: Some(request_id),
                        tab_id,
                        epoch: None,
                        outcome: "full",
                    },
                );
                self.set_notice("Action worker is busy");
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                super::super::worker::channel::trace_worker_load(
                    &self.shell.worker_bus.action.tx,
                    "action",
                    "disconnected",
                    super::super::worker::channel::WorkerTraceContext {
                        worker_id: "ui-dispatch",
                        request_id: Some(request_id),
                        tab_id,
                        epoch: None,
                        outcome: "disconnected",
                    },
                );
                self.clear_all_action_request_state();
                self.set_notice("Action worker is unavailable");
            }
        }
    }

    /// 選択 path を clipboard 用文字列へ変換して UI 出力へ流す。
    pub(in crate::app) fn copy_selected_paths(&mut self, ctx: &egui::Context) {
        if self.selection_matches_paint() {
            self.copy_paths_to_clipboard(ctx, self.selected_paths());
        }
    }

    pub(super) fn queue_path_copy(&mut self) {
        let valid = if self.shell.runtime.pinned_paths.is_empty() {
            self.row_destination_matches_paint()
        } else {
            self.selection_matches_paint()
        };
        if valid {
            self.shell.ui.pending_copy_shortcut = Some(self.selected_paths());
        }
    }

    fn copy_paths_to_clipboard(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let text = Self::clipboard_paths_text(&paths);
        ctx.copy_text(text);
        if paths.len() == 1 {
            self.set_notice(format!(
                "Copied path: {}",
                normalize_path_for_display(&paths[0])
            ));
        } else {
            self.set_notice(format!("Copied {} paths to clipboard", paths.len()));
        }
    }

    /// pinned selection を全解除する。
    pub(in crate::app) fn clear_pinned(&mut self) {
        if !self.shell.runtime.pinned_paths.is_empty() {
            self.shell.tabs.mark_active_tab_meaningfully_engaged();
        }
        self.shell.ui.pin_revision = self.shell.ui.pin_revision.wrapping_add(1);
        self.shell.runtime.pinned_paths.clear();
        self.set_notice("Cleared pinned selections");
    }

    pub(in crate::app) fn run_deferred_shortcuts(&mut self, ctx: &egui::Context) {
        // TextEdit has now processed its input. Use the paths at the shortcut,
        // even if a later key moved the cursor or changed the pins.
        let Some(paths) = self.shell.ui.pending_copy_shortcut.take() else {
            return;
        };
        self.copy_paths_to_clipboard(ctx, paths);
        if !self.paged_preview_view.controls_focused {
            self.request_focus_query();
        }
    }
}

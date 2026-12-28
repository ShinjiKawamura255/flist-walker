use super::super::{FileListDialogKind, FlistWalkerApp};
use eframe::egui;

impl FlistWalkerApp {
    fn filelist_dialog_button_count(&self, kind: FileListDialogKind) -> usize {
        let buttons = match kind {
            // For partial scans Full update takes the place of Cache only.
            FileListDialogKind::Overwrite
            | FileListDialogKind::Output
            | FileListDialogKind::Ancestor => 3,
            FileListDialogKind::UseWalker | FileListDialogKind::ReplaceTextWithCache(_) => 2,
        };
        buttons + usize::from(self.creation_toggle_index(kind).is_some())
    }

    fn creation_toggle_index(&self, kind: FileListDialogKind) -> Option<usize> {
        let filelist = &self.shell.features.filelist;
        let pending = filelist.workflow.pending_confirmation.as_ref()?;
        if !filelist
            .shared
            .can_choose_creation(pending.prepared_request_id)
        {
            return None;
        }
        // Keep Full update last so Left from Overwrite still selects it.
        match kind {
            FileListDialogKind::Overwrite
                if filelist.workflow.partial_for(pending.prepared_request_id) =>
            {
                Some(2)
            }
            FileListDialogKind::Output | FileListDialogKind::Overwrite => Some(3),
            _ => None,
        }
    }

    pub(in crate::app) fn creation_toggle_selected(&self) -> bool {
        let state = &self.shell.features.filelist.workflow;
        state
            .active_dialog
            .and_then(|kind| self.creation_toggle_index(kind))
            == Some(state.active_dialog_button)
    }

    pub(in crate::app) fn handle_previous_update_failure_shortcuts(
        &mut self,
        ctx: &egui::Context,
    ) -> bool {
        if self
            .shell
            .features
            .update
            .state
            .previous_update_failure
            .is_none()
        {
            return false;
        }
        let close = self.consume_gui_accept(ctx) || self.consume_gui_cancel(ctx);
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if matches!(event, egui::Event::Copy) {
                    return !close;
                }
                !matches!(
                    event,
                    egui::Event::Cut
                        | egui::Event::Paste(_)
                        | egui::Event::Text(_)
                        | egui::Event::Key { .. }
                        | egui::Event::Ime(_)
                )
            });
        });
        if close {
            self.dismiss_previous_update_failure();
        }
        true
    }

    pub(in crate::app) fn handle_update_install_failure_shortcuts(
        &mut self,
        ctx: &egui::Context,
    ) -> bool {
        if self.shell.features.update.state.install_failure.is_none() {
            return false;
        }
        let close = self.consume_gui_accept(ctx) || self.consume_gui_cancel(ctx);
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if matches!(event, egui::Event::Copy) {
                    return !close;
                }
                !matches!(
                    event,
                    egui::Event::Cut
                        | egui::Event::Paste(_)
                        | egui::Event::Text(_)
                        | egui::Event::Key { .. }
                        | egui::Event::Ime(_)
                )
            });
        });
        if close {
            self.dismiss_update_install_failure();
        }
        true
    }

    pub(in crate::app) fn handle_help_dialog_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        let toggle = ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F1));
        let close = if self.shell.ui.help_open {
            toggle || self.consume_gui_cancel(ctx)
        } else if toggle {
            self.shell.ui.help_open = true;
            false
        } else {
            return false;
        };
        self.shell.ui.prev_space_down = ctx.input(|input| input.key_down(egui::Key::Space));
        // The opening frame is modal too. Keep text and IME off the editor.
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                        | egui::Event::Text(_)
                        | egui::Event::Key { .. }
                        | egui::Event::Ime(_)
                )
            });
        });
        if close {
            self.shell.ui.help_open = false;
        }
        true
    }

    pub(in crate::app) fn handle_update_check_failure_shortcuts(
        &mut self,
        ctx: &egui::Context,
    ) -> bool {
        let Some(failure) = self
            .shell
            .features
            .update
            .state
            .check_failure
            .as_ref()
            .cloned()
        else {
            return false;
        };

        let close = self.consume_gui_accept(ctx) || self.consume_gui_cancel(ctx);
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if matches!(event, egui::Event::Copy) {
                    return !close;
                }
                !matches!(
                    event,
                    egui::Event::Cut
                        | egui::Event::Paste(_)
                        | egui::Event::Text(_)
                        | egui::Event::Key { .. }
                        | egui::Event::Ime(_)
                )
            });
        });
        if let Some(command) = crate::app::render_dialogs::update::check_failure_command(
            close,
            failure.suppress_future_errors,
        ) {
            self.queue_render_command(crate::app::render::RenderCommand::UpdateDialog(command));
        }
        true
    }

    pub(in crate::app) fn current_filelist_dialog_kind(&self) -> Option<FileListDialogKind> {
        let current_tab_id = self.current_tab_id()?;
        if let Some(pending) = self
            .shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .as_ref()
            .filter(|pending| pending.tab_id == current_tab_id)
        {
            return Some(
                self.shell
                    .features
                    .filelist
                    .workflow
                    .confirmation_kind(pending),
            );
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_ancestor_confirmation
            .as_ref()
            .is_some_and(|pending| pending.tab_id == current_tab_id)
        {
            return Some(FileListDialogKind::Ancestor);
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_use_walker_confirmation
            .as_ref()
            .is_some_and(|pending| pending.source_tab_id == current_tab_id)
        {
            return Some(FileListDialogKind::UseWalker);
        }
        None
    }

    pub(in crate::app) fn sync_filelist_dialog_selection(&mut self, kind: FileListDialogKind) {
        let button_count = self.filelist_dialog_button_count(kind);
        if self.shell.features.filelist.workflow.active_dialog != Some(kind) {
            self.shell.features.filelist.workflow.active_dialog = Some(kind);
            // Holding Enter after choosing Cache only must never delete a file.
            self.shell.features.filelist.workflow.active_dialog_button =
                usize::from(matches!(kind, FileListDialogKind::ReplaceTextWithCache(_)));
            return;
        }
        self.shell.features.filelist.workflow.active_dialog_button %= button_count;
    }

    pub(in crate::app) fn clear_filelist_dialog_selection(&mut self) {
        self.shell.features.filelist.workflow.active_dialog = None;
        self.shell.features.filelist.workflow.active_dialog_button = 0;
    }

    fn activate_selected_filelist_dialog_button(&mut self) {
        if self.creation_toggle_selected() {
            self.shell.features.filelist.shared.toggle_creation();
            return;
        }
        match (
            self.shell.features.filelist.workflow.active_dialog,
            self.shell.features.filelist.workflow.active_dialog_button,
        ) {
            (Some(FileListDialogKind::Output | FileListDialogKind::Overwrite), 0) => {
                self.confirm_pending_filelist_overwrite()
            }
            (Some(FileListDialogKind::ReplaceTextWithCache(id)), 0) => {
                self.confirm_replace_text_with_cache(id)
            }
            (Some(FileListDialogKind::ReplaceTextWithCache(_)), _) => {
                self.cancel_pending_filelist_overwrite()
            }
            (Some(FileListDialogKind::Output), 1) => self.confirm_pending_filelist_cache_only(),
            (Some(FileListDialogKind::Output), _) => self.cancel_pending_filelist_overwrite(),
            (Some(FileListDialogKind::Overwrite), 1) => {
                let state = &self.shell.features.filelist.workflow;
                if state
                    .pending_confirmation
                    .as_ref()
                    .is_some_and(|p| state.partial_for(p.prepared_request_id))
                {
                    self.cancel_pending_filelist_overwrite();
                } else {
                    self.confirm_pending_filelist_cache_only();
                }
            }
            (Some(FileListDialogKind::Overwrite), 2 | 3) => {
                let state = &mut self.shell.features.filelist.workflow;
                if let Some(choice) = state.partial_overwrite.as_mut().filter(|choice| {
                    state
                        .pending_confirmation
                        .as_ref()
                        .is_some_and(|pending| pending.prepared_request_id == choice.request_id)
                }) {
                    choice.full = !choice.full;
                } else {
                    self.cancel_pending_filelist_overwrite();
                }
            }
            (Some(FileListDialogKind::Overwrite), _) => self.cancel_pending_filelist_overwrite(),
            (Some(FileListDialogKind::Ancestor), 0) => {
                self.confirm_pending_filelist_ancestor_propagation()
            }
            (Some(FileListDialogKind::Ancestor), 1) => {
                self.skip_pending_filelist_ancestor_propagation()
            }
            (Some(FileListDialogKind::Ancestor), _) => {
                self.cancel_pending_filelist_ancestor_confirmation()
            }
            (Some(FileListDialogKind::UseWalker), 0) => self.confirm_pending_filelist_use_walker(),
            (Some(FileListDialogKind::UseWalker), _) => self.cancel_pending_filelist_use_walker(),
            (None, _) => {}
        }
    }

    fn cancel_active_filelist_dialog(&mut self) {
        match self.shell.features.filelist.workflow.active_dialog {
            Some(
                FileListDialogKind::Output
                | FileListDialogKind::Overwrite
                | FileListDialogKind::ReplaceTextWithCache(_),
            ) => self.cancel_pending_filelist_overwrite(),
            Some(FileListDialogKind::Ancestor) => {
                self.cancel_pending_filelist_ancestor_confirmation()
            }
            Some(FileListDialogKind::UseWalker) => self.cancel_pending_filelist_use_walker(),
            None => {}
        }
    }

    fn move_filelist_dialog_selection(&mut self, delta: isize) {
        let Some(kind) = self.shell.features.filelist.workflow.active_dialog else {
            return;
        };
        let count = self.filelist_dialog_button_count(kind) as isize;
        let current = self.shell.features.filelist.workflow.active_dialog_button as isize;
        self.shell.features.filelist.workflow.active_dialog_button =
            (current + delta).rem_euclid(count) as usize;
    }

    pub(in crate::app) fn handle_filelist_dialog_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        let Some(kind) = self.current_filelist_dialog_kind() else {
            self.clear_filelist_dialog_selection();
            return false;
        };
        self.sync_filelist_dialog_selection(kind);

        if self.consume_gui_cancel(ctx) {
            self.cancel_active_filelist_dialog();
            return true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
            || self.consume_gui_previous(ctx)
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab))
        {
            self.move_filelist_dialog_selection(-1);
            return true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
            || self.consume_gui_next(ctx)
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
        {
            self.move_filelist_dialog_selection(1);
            return true;
        }
        if self.consume_gui_accept(ctx)
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
        {
            self.activate_selected_filelist_dialog_button();
            return true;
        }
        true
    }
}

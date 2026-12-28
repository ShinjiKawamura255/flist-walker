use crate::app::{FileListDialogKind, FlistWalkerApp};
use crate::ui_model::normalize_path_for_display;
use eframe::egui;

pub(in crate::app) fn overwrite_command(
    overwrite: bool,
    cancel: bool,
) -> Option<crate::app::render::RenderFileListDialogCommand> {
    if overwrite {
        Some(crate::app::render::RenderFileListDialogCommand::ConfirmOverwrite)
    } else if cancel {
        Some(crate::app::render::RenderFileListDialogCommand::CancelOverwrite)
    } else {
        None
    }
}

pub(in crate::app) fn ancestor_command(
    confirm: bool,
    current_root_only: bool,
    cancel: bool,
) -> Option<crate::app::render::RenderFileListDialogCommand> {
    if confirm {
        Some(crate::app::render::RenderFileListDialogCommand::ConfirmAncestorPropagation)
    } else if current_root_only {
        Some(crate::app::render::RenderFileListDialogCommand::SkipAncestorPropagation)
    } else if cancel {
        Some(crate::app::render::RenderFileListDialogCommand::CancelAncestorConfirmation)
    } else {
        None
    }
}

pub(in crate::app) fn use_walker_command(
    confirm: bool,
    cancel: bool,
) -> Option<crate::app::render::RenderFileListDialogCommand> {
    if confirm {
        Some(crate::app::render::RenderFileListDialogCommand::ConfirmUseWalker)
    } else if cancel {
        Some(crate::app::render::RenderFileListDialogCommand::CancelUseWalker)
    } else {
        None
    }
}

pub(in crate::app) fn creation_lines(
    pending: &crate::app::PendingFileListConfirmation,
    workflow: &crate::app::state::FileListWorkflowState,
) -> Vec<String> {
    let mut lines = Vec::new();
    let existing = pending.existing_path.as_deref();
    match workflow.confirmation_kind(pending) {
        FileListDialogKind::Output => {
            lines.push("Also create FileList.txt?".into());
            if existing.is_some() {
                lines.push("Cache only replaces the existing FileList.cache.".into());
            }
            lines.push(
                "Including FileList.txt also saves FileList.cache. The text list takes priority."
                    .into(),
            );
            lines.push("Auto-update works with either option. Parent list references require FileList.txt.".into());
        }
        FileListDialogKind::Overwrite => {
            if let Some(path) = existing {
                lines.push(format!(
                    "{} already exists. Overwrite it?",
                    normalize_path_for_display(path)
                ));
            }
            if workflow.partial_for(pending.prepared_request_id) {
                lines.push("Cache only is unavailable after an incomplete scan.".into());
            }
        }
        FileListDialogKind::ReplaceTextWithCache(_) => {
            lines.push(
                "FlistWalker will delete this file only after saving FileList.cache successfully."
                    .into(),
            );
            if let Some(path) = existing {
                lines.push(normalize_path_for_display(path));
            }
            lines.push(
                "Parent FileLists that reference this file will no longer be able to read it."
                    .into(),
            );
            return lines;
        }
        _ => return lines,
    }
    if workflow.ignore_rules_request == Some(pending.prepared_request_id) {
        lines.push("This list saves active Ignore List rules, including global rules.".into());
        lines
            .push("Anyone with the list can read them. Updates on all PCs use these rules.".into());
    }
    lines
}

pub(super) fn render(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    let mut overwrite = false;
    let mut cancel_overwrite = false;
    let current_tab_id = app.current_tab_id().unwrap_or_default();
    let workflow = &app.shell.features.filelist.workflow;
    if let Some((lines, prepared_id, kind)) = workflow
        .pending_confirmation
        .as_ref()
        .filter(|pending| pending.tab_id == current_tab_id)
        .map(|pending| {
            (
                creation_lines(pending, workflow),
                pending.prepared_request_id,
                workflow.confirmation_kind(pending),
            )
        })
    {
        app.sync_filelist_dialog_selection(kind);
        if matches!(
            kind,
            FileListDialogKind::Output | FileListDialogKind::ReplaceTextWithCache(_)
        ) {
            use crate::app::render::{RenderCommand, RenderFileListDialogCommand as Action};
            let replacement = matches!(kind, FileListDialogKind::ReplaceTextWithCache(_));
            egui::Window::new(if replacement {
                "Switch to cache only?"
            } else {
                "Create File List"
            })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                for line in lines {
                    ui.add(egui::Label::new(line).wrap());
                }
                if !replacement {
                    app.shared_creation_toggle(ui);
                }
                super::right_actions(ui, |ui| {
                    let selected = app.shell.features.filelist.workflow.active_dialog_button;
                    let buttons: &[(&str, Action)] = if replacement {
                        &[
                            (
                                "Save cache and delete text",
                                Action::ConfirmReplaceTextWithCache(prepared_id),
                            ),
                            ("Cancel", Action::CancelOverwrite),
                        ]
                    } else {
                        &[
                            ("Include FileList.txt", Action::ConfirmOverwrite),
                            ("Cache only", Action::ConfirmCacheOnly),
                            ("Cancel", Action::CancelOverwrite),
                        ]
                    };
                    for (index, &(label, action)) in buttons.iter().enumerate().rev() {
                        if app.dialog_button(ui, label, selected == index).clicked() {
                            app.queue_render_command(RenderCommand::FileListDialog(action));
                        }
                    }
                });
            });
            return;
        }
        let partial = app
            .shell
            .features
            .filelist
            .workflow
            .partial_for(prepared_id);
        egui::Window::new("Overwrite FileList?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                for line in lines {
                    ui.add(egui::Label::new(line).wrap());
                }
                app.shared_creation_toggle(ui);
                let mut confirm = "Overwrite";
                let full_selected = app.shell.features.filelist.workflow.active_dialog_button >= 2
                    && !app.creation_toggle_selected();
                if let Some(choice) = app.shell.features.filelist.workflow.partial_overwrite
                    .as_mut().filter(|choice| choice.request_id == prepared_id)
                {
                    let count = choice.warning_count;
                    ui.label(format!("{count} scan warnings. Partial update keeps unverified old entries."));
                    let toggle = crate::app::render_panels::aligned_checkbox(
                        ui, &mut choice.full, "Full update (omit unverified entries)",
                    );
                    if full_selected {
                        ui.painter().rect_stroke(toggle.rect.expand(2.), 3.,
                            ui.visuals().selection.stroke, egui::StrokeKind::Outside);
                    }
                    if choice.full {
                        ui.label("All users of this FileList will lose unverified entries. Files on disk are untouched.");
                        confirm = "Confirm full update";
                    }
                }
                super::right_actions(ui, |ui| {
                    let selected = app.shell.features.filelist.workflow.active_dialog_button;
                    let cancel_index = if partial { 1 } else { 2 };
                    cancel_overwrite = app.dialog_button(ui, "Cancel", selected == cancel_index).clicked();
                    if !partial && app.dialog_button(ui, "Cache only...", selected == 1).clicked() {
                        use crate::app::render::{RenderCommand, RenderFileListDialogCommand as Action};
                        app.queue_render_command(RenderCommand::FileListDialog(Action::ConfirmCacheOnly));
                    }
                    overwrite = app.dialog_button(ui, confirm, selected == 0).clicked();
                });
            });
    }
    if let Some(command) = overwrite_command(overwrite, cancel_overwrite) {
        app.queue_render_command(crate::app::render::RenderCommand::FileListDialog(command));
    }

    let mut confirm_ancestor = false;
    let mut current_root_only = false;
    let mut cancel_ancestor = false;
    if app
        .shell
        .features
        .filelist
        .workflow
        .pending_ancestor_confirmation
        .as_ref()
        .is_some_and(|pending| pending.tab_id == current_tab_id)
    {
        app.sync_filelist_dialog_selection(FileListDialogKind::Ancestor);
        egui::Window::new("Update Ancestor FileLists?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                let [line1, line2] = FlistWalkerApp::filelist_ancestor_dialog_lines();
                ui.label(line1);
                ui.label(line2);
                super::right_actions(ui, |ui| {
                    if app
                        .dialog_button(
                            ui,
                            "Cancel",
                            app.shell.features.filelist.workflow.active_dialog_button == 2,
                        )
                        .clicked()
                    {
                        cancel_ancestor = true;
                    }
                    if app
                        .dialog_button(
                            ui,
                            "Current Root Only",
                            app.shell.features.filelist.workflow.active_dialog_button == 1,
                        )
                        .clicked()
                    {
                        current_root_only = true;
                    }
                    if app
                        .dialog_button(
                            ui,
                            "Continue",
                            app.shell.features.filelist.workflow.active_dialog_button == 0,
                        )
                        .clicked()
                    {
                        confirm_ancestor = true;
                    }
                });
            });
    }
    if let Some(command) = ancestor_command(confirm_ancestor, current_root_only, cancel_ancestor) {
        app.queue_render_command(crate::app::render::RenderCommand::FileListDialog(command));
    }

    let mut confirm_walker = false;
    let mut cancel_walker = false;
    if app
        .shell
        .features
        .filelist
        .workflow
        .pending_use_walker_confirmation
        .as_ref()
        .is_some_and(|pending| pending.source_tab_id == current_tab_id)
    {
        let [line1, line2] = FlistWalkerApp::filelist_use_walker_dialog_lines();
        app.sync_filelist_dialog_selection(FileListDialogKind::UseWalker);
        egui::Window::new("Create File List?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(line1);
                ui.label(line2);
                super::right_actions(ui, |ui| {
                    if app
                        .dialog_button(
                            ui,
                            "Cancel",
                            app.shell.features.filelist.workflow.active_dialog_button == 1,
                        )
                        .clicked()
                    {
                        cancel_walker = true;
                    }
                    if app
                        .dialog_button(
                            ui,
                            "Continue",
                            app.shell.features.filelist.workflow.active_dialog_button == 0,
                        )
                        .clicked()
                    {
                        confirm_walker = true;
                    }
                });
            });
    }
    if let Some(command) = use_walker_command(confirm_walker, cancel_walker) {
        app.queue_render_command(crate::app::render::RenderCommand::FileListDialog(command));
    }
    if app.current_filelist_dialog_kind().is_none() {
        app.clear_filelist_dialog_selection();
    }
}

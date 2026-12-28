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

pub(in crate::app) fn output_lines(has_cache: bool) -> Vec<String> {
    let mut lines = vec!["Also create FileList.txt?".into()];
    if has_cache {
        lines.push("Cache only replaces the existing FileList.cache.".into());
        lines.push("FileList.txt takes priority if created. The existing cache is kept.".into());
    }
    lines.push(
        "Auto-update works with either option. Parent list references require FileList.txt.".into(),
    );
    lines
}

pub(super) fn render(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    let mut overwrite = false;
    let mut cancel_overwrite = false;
    let current_tab_id = app.current_tab_id().unwrap_or_default();
    if let Some((existing_path, prepared_id, kind)) = app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .as_ref()
        .filter(|pending| pending.tab_id == current_tab_id)
        .map(|pending| {
            (
                pending.existing_path.clone(),
                pending.prepared_request_id,
                pending.dialog_kind(),
            )
        })
    {
        app.sync_filelist_dialog_selection(kind);
        if kind == FileListDialogKind::Output {
            egui::Window::new("Create File List")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    use crate::app::render::{
                        RenderCommand, RenderFileListDialogCommand as Action,
                    };
                    for line in output_lines(existing_path.is_some()) {
                        ui.label(line);
                    }
                    app.shared_creation_toggle(ui);
                    super::right_actions(ui, |ui| {
                        let selected = app.shell.features.filelist.workflow.active_dialog_button;
                        for (index, label, action) in [
                            (2, "Cancel", Action::CancelOverwrite),
                            (1, "Cache only", Action::ConfirmCacheOnly),
                            (0, "Include FileList.txt", Action::ConfirmOverwrite),
                        ] {
                            if app.dialog_button(ui, label, selected == index).clicked() {
                                app.queue_render_command(RenderCommand::FileListDialog(action));
                            }
                        }
                    });
                });
            return;
        }
        let Some(existing_path) = existing_path else {
            return;
        };
        egui::Window::new("Overwrite FileList?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(format!(
                    "{} already exists. Overwrite it?",
                    normalize_path_for_display(&existing_path)
                ));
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
                    if app
                        .dialog_button(
                            ui,
                            "Cancel",
                            app.shell.features.filelist.workflow.active_dialog_button == 1,
                        )
                        .clicked()
                    {
                        cancel_overwrite = true;
                    }
                    if app
                        .dialog_button(
                            ui,
                            confirm,
                            app.shell.features.filelist.workflow.active_dialog_button == 0,
                        )
                        .clicked()
                    {
                        overwrite = true;
                    }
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

use crate::app::render::action_button;
use crate::app::{FlistWalkerApp, UpdateSupport};
use crate::path_utils::normalize_text_for_display;
use eframe::egui;

pub(in crate::app) fn prompt_command(
    confirm: bool,
    later: bool,
    skip_until_next_version: bool,
) -> Option<crate::app::render::RenderUpdateDialogCommand> {
    if confirm {
        Some(crate::app::render::RenderUpdateDialogCommand::StartInstall)
    } else if later && skip_until_next_version {
        Some(crate::app::render::RenderUpdateDialogCommand::SkipPromptUntilNextVersion)
    } else if later {
        Some(crate::app::render::RenderUpdateDialogCommand::DismissPrompt)
    } else {
        None
    }
}

pub(in crate::app) fn check_failure_command(
    close: bool,
    suppress_future_errors: bool,
) -> Option<crate::app::render::RenderUpdateDialogCommand> {
    if close && suppress_future_errors {
        Some(crate::app::render::RenderUpdateDialogCommand::SuppressCheckFailures)
    } else if close {
        Some(crate::app::render::RenderUpdateDialogCommand::DismissCheckFailure)
    } else {
        None
    }
}

pub(super) fn render_prompt(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    if !app.update_choice_visible() {
        return;
    }
    let cancel = app.consume_gui_cancel(ctx);
    let Some(prompt) = &app.shell.features.update.state.prompt else {
        return;
    };
    let candidate = &prompt.candidate;
    let mut confirm = false;
    let mut later = false;
    let mut skip = prompt.skip_until_next_version;
    egui::Modal::new(egui::Id::new("update-available-modal")).show(ctx, |ui| {
        ui.heading("Update Available");
        ui.label(format!(
            "FlistWalker {} is available. Current version is {}.",
            candidate.target_version, candidate.current_version
        ));
        match &candidate.support {
            UpdateSupport::Auto => {
                ui.label("Download the new release, replace the current binary, and restart?");
                ui.label("If no window returns after the updater finishes, reopen FlistWalker once and check for recovery warnings.");
            }
            UpdateSupport::ManualOnly { message } => {
                ui.label(normalize_text_for_display(message));
                ui.label(format!("Release: {}", candidate.release_url));
            }
        }
        ui.checkbox(&mut skip, "Don't show again until the next version");
        super::right_actions(ui, |ui| {
            later = ui.add(action_button("Later")).clicked();
            if candidate.support == UpdateSupport::Auto {
                confirm = ui.add(action_button("Download and Restart")).clicked();
            }
        });
    });

    app.shell
        .features
        .update
        .set_prompt_skip_until_next_version(skip);
    if let Some(command) = prompt_command(confirm && !cancel, later || cancel, skip && !cancel) {
        app.queue_render_command(crate::app::render::RenderCommand::UpdateDialog(command));
    }
}

pub(in crate::app) fn render_progress(app: &FlistWalkerApp, ui: &mut egui::Ui) {
    let state = &app.shell.features.update.state;
    let Some(prompt) = state.prompt.as_ref().filter(|p| p.install_started) else {
        return;
    };
    egui::Panel::bottom("update-progress").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.vertical(|ui| {
                if state.close_after_update_terminal {
                    ui.strong("Waiting for the update to finish or cancel before closing…");
                } else {
                    ui.strong(format!(
                        "Downloading and verifying FlistWalker {}…",
                        prompt.candidate.target_version
                    ));
                    ui.label("FlistWalker will restart automatically.");
                }
            });
        });
    });
}

pub(in crate::app) fn render_restart(ctx: &egui::Context, version: &str) {
    egui::Modal::new(egui::Id::new("update-restart")).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.heading("Restarting FlistWalker");
        });
        ui.label(format!("Applying update {version}…"));
    });
}

pub(super) fn render_check_failure(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    if let Some(failure) = app
        .shell
        .features
        .update
        .state
        .check_failure
        .as_ref()
        .cloned()
    {
        let mut close = false;
        let mut suppress_future_errors = failure.suppress_future_errors;
        egui::Modal::new(egui::Id::new("update-check-failure-modal")).show(ctx, |ui| {
            ui.heading("Update Check Failed");
            ui.label("FlistWalker couldn't check for updates right now.");
            ui.label("You can keep using the app as usual and try again later.");
            ui.add_space(6.0);
            ui.separator();
            ui.label("Details");
            ui.add(
                egui::Label::new(
                    egui::RichText::new(normalize_text_for_display(&failure.error)).monospace(),
                )
                .wrap()
                .selectable(true),
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut suppress_future_errors,
                "Don't show this again for update check errors",
            );
            super::right_actions(ui, |ui| {
                if ui.add(action_button("Close")).clicked() {
                    close = true;
                }
            });
        });

        app.shell
            .features
            .update
            .set_check_failure_suppress_future_errors(suppress_future_errors);

        if let Some(command) = check_failure_command(close, suppress_future_errors) {
            app.queue_render_command(crate::app::render::RenderCommand::UpdateDialog(command));
        }
    }
}

pub(in crate::app) const RECOVERY_GUIDANCE: &str = "Do not replace the executable if signature, manifest or checksum verification failed. Retry later. For other failures, verify the signed SHA256SUMS and the matching binary variant before manual replacement.";

pub(super) fn render_install_failure(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    let Some(failure) = app
        .shell
        .features
        .update
        .state
        .install_failure
        .as_ref()
        .cloned()
    else {
        return;
    };
    let mut close = false;
    egui::Modal::new(egui::Id::new("update-install-failure-modal")).show(ctx, |ui| {
        ui.heading("Update Installation Failed");
        ui.label("Automatic update could not be completed.");
        ui.label("Your current installation was not changed.");
        ui.add_space(6.0);
        ui.separator();
        ui.label("Manual recovery");
        ui.label(RECOVERY_GUIDANCE);
        if let Some(candidate) = &failure.candidate {
            ui.label(format!("Release: v{}", candidate.target_version));
            ui.hyperlink_to("Open release page", &candidate.release_url);
        }
        ui.add_space(6.0);
        ui.separator();
        ui.label("Details");
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(normalize_text_for_display(&failure.error)).monospace(),
                    )
                    .wrap()
                    .selectable(true),
                );
            });
        ui.add_space(6.0);
        super::right_actions(ui, |ui| {
            if ui.add(action_button("Close")).clicked() {
                close = true;
            }
        });
    });
    if close {
        app.dismiss_update_install_failure();
    }
}

pub(super) fn render_previous_failure(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    let Some(message) = app
        .shell
        .features
        .update
        .state
        .previous_update_failure
        .clone()
    else {
        return;
    };
    let mut close = false;
    egui::Modal::new(egui::Id::new("previous-update-failure-modal")).show(ctx, |ui| {
        ui.heading("Previous Update Failed");
        if app.shell.features.update.state.recovery_required {
            ui.label("Recovery could not be verified. Updates are blocked for this session.");
            ui.label("Leave this installation and its update files unchanged. To resume work, verify a fresh release in a separate directory.");
            ui.label("See docs/UPDATER_RECOVERY.md in the FlistWalker repository.");
        } else {
            ui.label("A previous update needs attention.");
        }
        ui.add_space(6.0);
        ui.separator();
        ui.label("Details");
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(normalize_text_for_display(&message)).monospace(),
                    )
                    .wrap()
                    .selectable(true),
                );
            });
        ui.add_space(6.0);
        super::right_actions(ui, |ui| {
            if ui.add(action_button("Close")).clicked() {
                close = true;
            }
        });
    });
    if close {
        app.dismiss_previous_update_failure();
    }
}

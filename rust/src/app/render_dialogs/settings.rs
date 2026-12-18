use crate::app::render::action_button;
use crate::app::render::{EmacsSinglelineOptions, RenderCommand};
use crate::app::render_panels::{aligned_checkbox, aligned_radio_value};
use crate::app::settings_dialog::SettingsView;
use crate::app::FlistWalkerApp;
use crate::runtime_config::{EditableSettings, ThemeMode};
use eframe::egui;

#[derive(Clone, Copy)]
enum Action {
    Save,
    Reload,
    OpenJson,
    Close,
    Retry,
}

pub(super) fn render(app: &mut FlistWalkerApp, ctx: &egui::Context) {
    if let Some(theme) = app.settings_dialog.pending_theme.take() {
        crate::app::render_theme::apply_theme(ctx, theme);
    }
    if !app.settings_dialog.is_open() {
        return;
    }
    let can_open_json =
        !app.settings_dialog.is_busy() && !app.shell.worker_bus.config_open.in_progress();
    let emacs_enabled = app.shell.runtime.emacs_keybindings_enabled;
    let ime_composition_active = app.shell.ui.ime_composition_active;
    let mut action = None;
    egui::Modal::new(egui::Id::new("gui-settings-modal")).show(ctx, |ui| {
        let viewport = ctx.content_rect();
        let width = 540.0_f32.min((viewport.width() - 32.0).max(0.0));
        ui.set_width(width);
        // Reserve space for the title, notices, and all footer actions, including
        // the dirty-draft confirmation. Only the editable body scrolls.
        let body_height = 430.0_f32.min((viewport.height() - 200.0).max(0.0));
        ui.heading("Settings");
        ui.label("Save applies changes immediately. JSON edits apply after restart.");
        ui.add_space(8.0);
        match &mut app.settings_dialog.view {
            SettingsView::Closed => {}
            SettingsView::Loading => {
                ui.spinner();
                ui.label("Loading settings...");
                super::right_actions(ui, |ui| {
                    if ui.add(action_button("Cancel")).clicked() {
                        action = Some(Action::Close);
                    }
                });
            }
            SettingsView::Reloading { .. } => {
                ui.spinner();
                ui.label("Reloading settings...");
                super::right_actions(ui, |ui| {
                    if ui.add(action_button("Close settings and discard draft")).clicked() {
                        action = Some(Action::Close);
                    }
                });
            }
            SettingsView::Saving { .. } => {
                ui.spinner();
                ui.label("Saving settings...");
                super::right_actions(ui, |ui| {
                    ui.add_enabled(false, action_button("Cancel"));
                    ui.add_enabled(false, action_button("Save"));
                });
            }
            SettingsView::Failed(error) => {
                egui::ScrollArea::vertical().max_height(body_height).show(ui, |ui| {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                });
                if ui.add(action_button("Retry")).clicked() {
                    action = Some(Action::Retry);
                }
            }
            SettingsView::Editing {
                baseline,
                draft,
                limit_text,
                error,
                confirm_reload,
            } => {
                egui::ScrollArea::vertical().max_height(body_height).show(ui, |ui| {
                    ui.heading("Startup and history");
                    aligned_checkbox(ui, &mut draft.restore_tabs_enabled, "Restore previous tabs");
                    ui.indent("restore-tabs-subsettings", |ui| {
                        ui.add_enabled_ui(draft.restore_tabs_enabled, |ui| {
                            aligned_checkbox(ui, &mut draft.restore_queries_enabled, "Restore search queries");
                        });
                    });
                    ui.label("Explicit startup options take priority over restored tabs.");
                    let mut persist_history = !draft.history_persist_disabled;
                    if aligned_checkbox(ui, &mut persist_history, "Save search history")
                        .changed()
                    {
                        draft.history_persist_disabled = !persist_history;
                    }
                    ui.label("Existing history is kept. Even with both options off, each tab's last query can remain on disk. Turning off query restore opens tabs with blank search boxes.");
                    ui.add_space(10.0);
                    ui.heading("Appearance");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Theme");
                        aligned_radio_value(ui, &mut draft.theme, ThemeMode::System, "System");
                        aligned_radio_value(ui, &mut draft.theme, ThemeMode::Dark, "Dark");
                        aligned_radio_value(ui, &mut draft.theme, ThemeMode::Light, "Light");
                    });
                    ui.add_space(10.0);
                    ui.heading("Keyboard");
                    aligned_checkbox(ui, &mut draft.emacs_keybindings_enabled, "Use Emacs-style shortcuts");
                    ui.add_enabled_ui(draft.emacs_keybindings_enabled, |ui| {
                        aligned_checkbox(ui,
                            &mut draft.ctrl_w_deletes_word_in_query,
                            "Ctrl+W deletes a word in the search box",
                        );
                    });
                    ui.label("When disabled, the Ctrl+W preference is kept for later. Tab close shortcuts remain available outside search editing.");
                    aligned_checkbox(ui,
                        &mut draft.tab_pin_moves_to_next_row,
                        "Move to the next row after pinning with Tab",
                    );
                    aligned_checkbox(ui,
                        &mut draft.modifier_click_pins_enabled,
                        if cfg!(target_os = "macos") { "Command+click toggles a result pin" } else { "Ctrl+click toggles a result pin" },
                    ).on_hover_text("Uses the same pinned selection as Tab.");
                    ui.add_space(10.0);
                    ui.heading("Search");
                    aligned_checkbox(ui,
                        &mut draft.filelist_auto_check_enabled,
                        "Check root FileList for changes",
                    );
                    ui.label("Checks the loaded root FileList while this window is active. Scheduled updates for the selected tab also run in the background when this PC has permission.");
                    ui.horizontal(|ui| {
                        ui.label("Walker entry limit");
                        FlistWalkerApp::emacs_singleline_text_edit(
                            ui,
                            limit_text,
                            &mut app.shell.runtime.query_state.kill_buffer,
                            emacs_enabled,
                            ime_composition_active,
                            EmacsSinglelineOptions::new(
                                Some(egui::Id::new("settings-walker-entry-limit")),
                                120.0,
                                None,
                            ),
                        );
                    });
                    ui.label("Maximum candidates collected by the next Walker request, not the number of results shown.");
                    if let Some(message) = error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                });
                ui.add_space(8.0);
                let dirty = draft != &baseline.values
                    || limit_text.trim() != baseline.values.walker_max_entries.to_string();
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(can_open_json, action_button("Open settings JSON")).clicked() {
                        action = Some(Action::OpenJson);
                    }
                    let label = if dirty && *confirm_reload {
                        "Discard changes and reload JSON"
                    } else {
                        "Reload JSON"
                    };
                    if ui.add(action_button(label)).clicked() {
                        action = Some(Action::Reload);
                    }
                });
                if dirty && *confirm_reload {
                    ui.label("This discards unsaved settings in this dialog.");
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add(action_button("Reset displayed settings to defaults")).clicked() {
                        *draft = EditableSettings::default();
                        *limit_text = draft.walker_max_entries.to_string();
                        *error = None;
                        *confirm_reload = false;
                    }
                    super::right_actions(ui, |ui| {
                        if ui.add(action_button("Cancel")).clicked() {
                            action = Some(Action::Close);
                        }
                        if ui.add(action_button(egui::RichText::new("Save").strong())).clicked() {
                            action = Some(Action::Save);
                        }
                    });
                });
            }
        }
        if matches!(app.settings_dialog.view, SettingsView::Failed(_)) {
            ui.add_space(8.0);
            if ui
                .add_enabled(can_open_json, action_button("Open settings JSON"))
                .clicked()
            {
                action = Some(Action::OpenJson);
            }
            ui.separator();
            super::right_actions(ui, |ui| {
                if ui.add(action_button("Close")).clicked() {
                    action = Some(Action::Close);
                }
            });
        }
    });
    match action {
        Some(Action::Save) => app.request_settings_save(),
        Some(Action::Reload) => app.request_settings_reload(),
        Some(Action::OpenJson) => app.queue_render_command(RenderCommand::OpenRuntimeConfig),
        Some(Action::Close) => app.close_settings_dialog(),
        Some(Action::Retry) => app.retry_settings_load(),
        None => {}
    }
}

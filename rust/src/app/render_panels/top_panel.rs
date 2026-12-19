use crate::app::render::{action_button, action_menu, baseline_button};
use crate::app::render::{
    single_line_display_text, single_line_ink_bounds, single_line_reference_center_y,
    single_line_text_bounds,
};
use crate::app::search_assist::FilterValue;
use crate::app::{render_tabs, render_theme, FlistWalkerApp};
use crate::text_editing::char_count;
use crate::ui_model::normalize_path_for_display;
use eframe::egui;
use std::path::PathBuf;

fn paint_root_selector_button(
    ui: &egui::Ui,
    rect: egui::Rect,
    response: &egui::Response,
    galley: std::sync::Arc<egui::Galley>,
    popup_open: bool,
) {
    let visuals = if popup_open {
        &ui.visuals().widgets.open
    } else {
        ui.style().interact(response)
    };
    let rounding = ui.visuals().widgets.inactive.corner_radius;
    ui.painter().rect(
        rect.expand(visuals.expansion),
        rounding,
        visuals.bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );

    let inner_rect = rect.shrink2(ui.spacing().button_padding);
    let icon_size = egui::Vec2::splat(ui.spacing().icon_width);
    let icon_rect = egui::Align2::RIGHT_CENTER.align_size_within_rect(icon_size, inner_rect);
    let icon_center = icon_rect.center();
    let icon_width = icon_rect.width() * 0.45;
    let icon_height = icon_rect.height() * 0.28;
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(icon_center.x - icon_width, icon_center.y - icon_height),
            egui::pos2(icon_center.x + icon_width, icon_center.y - icon_height),
            egui::pos2(icon_center.x, icon_center.y + icon_height),
        ],
        visuals.fg_stroke.color,
        egui::Stroke::NONE,
    ));

    let text_right = icon_rect.left() - ui.spacing().icon_spacing;
    let text_rect = egui::Rect::from_min_max(
        inner_rect.left_top(),
        egui::pos2(text_right.max(inner_rect.left()), inner_rect.bottom()),
    );
    let bounds = single_line_text_bounds(&galley);
    let text_pos = egui::pos2(
        text_rect.left() - bounds.left(),
        text_rect.center().y - single_line_ink_bounds(&galley).center().y,
    );
    // Only the horizontal limit excludes the arrow. Keep the vertical padding
    // available for raster rounding at fractional display scales.
    let text_clip = egui::Rect::from_min_max(
        egui::pos2(text_rect.left(), rect.top()),
        egui::pos2(text_rect.right(), rect.bottom()),
    );
    ui.painter()
        .with_clip_rect(text_clip.intersect(ui.clip_rect()))
        .galley(text_pos, galley, visuals.text_color());
}

pub(super) fn centered_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    // Keep all boxes on one axis and the labels on one baseline. Balance the
    // visible centers of labels with and without a descender.
    let ascender = single_line_reference_center_y(ui, font_id.clone(), "Hl");
    let descender = single_line_reference_center_y(ui, font_id.clone(), "Hg");
    let reference_y = (ascender + descender) / 2.0;
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, egui::Color32::PLACEHOLDER);
    let ink = single_line_ink_bounds(&galley);
    let bounds = single_line_text_bounds(&galley);
    let checkbox_size = ui.spacing().icon_width;
    let text_half_height = (reference_y - ink.top()).max(ink.bottom() - reference_y);
    let desired_size = egui::vec2(
        checkbox_size + ui.spacing().icon_spacing + bounds.width(),
        ui.spacing()
            .interact_size
            .y
            .max(checkbox_size)
            .max(2.0 * text_half_height)
            .max(galley.size().y),
    );
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label)
    });

    if ui.is_rect_visible(rect) {
        let checkbox_style = ui.style().checkbox_style(
            &egui::widget_style::Classes::default(),
            response.widget_state(),
        );
        let text_pos = egui::pos2(
            rect.left() + checkbox_size + ui.spacing().icon_spacing - bounds.left(),
            rect.center().y - reference_y,
        );
        let checkbox_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + checkbox_size / 2.0, rect.center().y),
            egui::Vec2::splat(checkbox_style.checkbox_size),
        );
        ui.painter().add(egui::epaint::RectShape::new(
            checkbox_rect.expand(checkbox_style.checkbox_frame.inner_margin.left.into()),
            checkbox_style.checkbox_frame.corner_radius,
            checkbox_style.checkbox_frame.fill,
            checkbox_style.checkbox_frame.stroke,
            egui::epaint::StrokeKind::Inside,
        ));

        if *checked {
            let check_rect = egui::Rect::from_center_size(
                checkbox_rect.center(),
                egui::Vec2::splat(checkbox_style.check_size),
            );
            ui.painter().add(egui::Shape::line(
                vec![
                    egui::pos2(check_rect.left(), check_rect.center().y),
                    egui::pos2(check_rect.center().x, check_rect.bottom()),
                    egui::pos2(check_rect.right(), check_rect.top()),
                ],
                checkbox_style.check_stroke,
            ));
        }
        ui.painter()
            .galley(text_pos, galley, checkbox_style.text_style.color);
    }

    response
}

pub(super) fn update_max_depth_draft_for_unlimited(draft: &mut usize, unlimited: bool) {
    *draft = if unlimited { 0 } else { (*draft).max(1) };
}

fn index_menu(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    let button = ui.add(action_button("Index..."));
    action_menu(&button).show(|ui| {
        for label in FlistWalkerApp::INDEX_ACTIONS {
            let response = ui.add_enabled(app.top_action_enabled(label), action_button(label));
            let response = match label {
                "Stop Indexing" => response
                    .on_disabled_hover_text("No indexing is running or waiting in this tab."),
                "Stop All Indexing" => {
                    response.on_disabled_hover_text("No indexing is running or waiting in any tab.")
                }
                _ => response,
            };
            if response.clicked() {
                app.queue_top_action(label);
                ui.close();
            }
        }
    });
}

pub(super) fn render(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    egui::Panel::top("top").show(ui, |ui| {
        // Reserve the background behind the tabs without inserting a layout or widget ID.
        let tab_background = (!ui.visuals().dark_mode).then(|| ui.painter().add(egui::Shape::Noop));
        render_tabs::render_tab_bar(app, ui);
        let separator = ui.separator();
        if let Some(background) = tab_background {
            let strip = ui.clip_rect().with_max_y(separator.rect.center().y);
            ui.painter().set(background, egui::Shape::rect_filled(strip, 0.0, render_theme::LIGHT_TAB_BAR));
        }
        ui.horizontal(|ui| {
            let selected_text = app.root_display_text();
            let selected_text = single_line_display_text(&selected_text);
            let galley = egui::WidgetText::from(selected_text.as_ref()).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Button,
            );
            let row_height = ui.spacing().interact_size.y.max(
                single_line_text_bounds(&galley).height().max(ui.spacing().icon_width)
                    + 2.0 * ui.spacing().button_padding.y,
            );
            super::centered_top_panel_label(ui, "Root:", egui::vec2(44.0, row_height));
            let button_width = 96.0;
            let set_default_width = 130.0;
            let manage_width = 104.0;
            let field_width = (ui.available_width()
                - button_width
                - set_default_width
                - manage_width
                - (ui.spacing().item_spacing.x * 3.0))
                .max(120.0);
            let mut next_root: Option<PathBuf> = None;
            ui.allocate_ui_with_layout(
                egui::vec2(field_width, row_height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    app.sync_root_dropdown_highlight();
                    let popup_open = app.is_root_dropdown_open(ui.ctx());
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(field_width, row_height),
                        egui::Sense::click(),
                    );
                    paint_root_selector_button(ui, rect, &response, galley, popup_open);
                    if response.clicked() {
                        if popup_open {
                            app.close_root_dropdown(ui.ctx());
                        } else {
                            app.open_root_dropdown(ui.ctx());
                        }
                    }
                    let popup_id = FlistWalkerApp::root_selector_popup_id();
                    egui::Popup::from_response(&response)
                        .id(popup_id)
                        .open_memory(None)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .width(field_width)
                        .show(|ui: &mut egui::Ui| {
                            ui.set_min_width(field_width);
                            if let Some(error)=&app.shell.features.root_browser.saved_roots_error{
                                ui.label(error);
                            }
                            for (index, path) in app
                                .shell
                                .features
                                .root_browser
                                .saved_roots()
                                .iter()
                                .enumerate()
                            {
                                let text = normalize_path_for_display(path);
                                let is_selected =
                                    app.shell.ui.root_dropdown_highlight() == Some(index);
                                if FlistWalkerApp::selectable_row(ui, is_selected, &text).clicked()
                                {
                                    next_root = Some(path.clone());
                                }
                            }
                        });
                },
            );
            if ui
                .add_sized([button_width, row_height], action_button("Browse..."))
                .clicked()
            {
                app.browse_for_root();
            }
            let set_default_enabled = app.can_set_current_root_as_default();
            let set_default_response = ui.add_enabled_ui(set_default_enabled, |ui| {
                ui.add_sized(
                    [set_default_width, row_height],
                    action_button("Set as default"),
                )
            });
            let set_default_response = set_default_response.inner;
            let set_default_clicked = set_default_response.clicked();
            if !set_default_enabled {
                set_default_response.on_disabled_hover_text(
                    FlistWalkerApp::SET_DEFAULT_DISABLED_BY_RESTORE_TABS_TOOLTIP,
                );
            }
            if set_default_enabled && set_default_clicked {
                app.set_current_root_as_default();
            }
            if ui
                .add_sized([manage_width, row_height], action_button("Manage list"))
                .clicked()
            {
                app.open_manage_root_list();
            }
            if let Some(root) = next_root {
                app.close_root_dropdown(ui.ctx());
                app.apply_root_change(root);
            }
        });

        ui.horizontal_wrapped(|ui| {
            let source_label = if app.requires_filelist() { "FileList required" } else { "Use FileList" };
            let use_filelist_changed =
                centered_checkbox(ui, &mut app.shell.runtime.use_filelist, source_label)
                    .changed();
            if use_filelist_changed {
                let active = app.shell.tabs.active_tab_index();
                if let Some(tab) = app.shell.tabs.get_mut(active) {
                    tab.require_filelist = false;
                }
                app.invalidate_filter_undo();
            }
            if centered_checkbox(ui, &mut app.shell.runtime.use_regex, "Regex").changed() {
                app.manual_filter_changed(FilterValue::Regex(false));
                app.shell.tabs.mark_active_tab_meaningfully_engaged();
                app.invalidate_result_sort(true);
                app.update_results();
            }
            let mut ignore_case = app.shell.runtime.ignore_case;
            if centered_checkbox(ui, &mut ignore_case, "Ignore Case").changed() {
                app.manual_filter_changed(FilterValue::Case(ignore_case));
                app.set_ignore_case(ignore_case);
            }
            let ignore_list_response =
                centered_checkbox(ui, &mut app.shell.ui.ignore_list_enabled, "Use Ignore List")
                    .on_hover_text("Apply executable-relative rules from flistwalker.ignore.txt");
            let ignore_list_changed = ignore_list_response.changed();
            #[cfg(test)]
            let ignore_list_changed = if super::take_forced_ignore_list_checkbox_click() {
                app.shell.ui.ignore_list_enabled = !app.shell.ui.ignore_list_enabled;
                true
            } else {
                ignore_list_changed
            };
            if ignore_list_changed {
                app.commit_ignore_default();
                app.manual_filter_changed(FilterValue::Ignore(false));
                app.mark_ui_state_dirty();
                app.persist_ui_state_now();
            }
            let (files_changed, dirs_changed) = if app.use_filelist_requires_locked_filters() {
                ui.add_enabled_ui(false, |ui| {
                    centered_checkbox(ui, &mut app.shell.runtime.include_files, "Files");
                });
                ui.add_enabled_ui(false, |ui| {
                    centered_checkbox(ui, &mut app.shell.runtime.include_dirs, "Folders");
                });
                (false, false)
            } else {
                let files=centered_checkbox(ui, &mut app.shell.runtime.include_files, "Files");
                let dirs=centered_checkbox(ui, &mut app.shell.runtime.include_dirs, "Folders");
                let changed=(files.changed(),dirs.changed());
                if app.cached_filelist_filters_available(){
                    let help="Filter by saved types. Links follow their saved target type. Select both to include unknown types.";
                    files.on_hover_text(help);
                    dirs.on_hover_text(help);
                }
                changed
            };
            if centered_checkbox(ui, &mut app.shell.runtime.follow_links, "Follow links").changed()
            {
                app.shell.tabs.mark_active_tab_meaningfully_engaged();
                app.sync_active_tab_state();
                app.mark_ui_state_dirty();
                app.persist_ui_state_now();
                app.request_filter_refresh(false);
            }
            let depth_label = app.shell.runtime.max_depth.value().map_or_else(
                || "Depth: All".to_string(),
                |depth| format!("Depth: ≤ {depth}"),
            );
            let depth_popup_id = FlistWalkerApp::depth_popup_id();
            let depth_response = ui.add(action_button(depth_label));
            if depth_response.clicked() {
                app.shell.ui.max_depth_draft = app.shell.runtime.max_depth.value().unwrap_or(0);
                egui::Popup::open_id(ui.ctx(), depth_popup_id);
            }
            let mut apply_depth = false;
            let mut cancel_depth = false;
            egui::Popup::from_response(&depth_response)
                .id(depth_popup_id)
                .open_memory(None)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .width(220.0)
                .show(|ui: &mut egui::Ui| {
                    let mut unlimited = app.shell.ui.max_depth_draft == 0;
                    if centered_checkbox(ui, &mut unlimited, "Unlimited").changed() {
                        update_max_depth_draft_for_unlimited(
                            &mut app.shell.ui.max_depth_draft,
                            unlimited,
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.label("Maximum depth");
                        if unlimited {
                            let mut disabled_depth = 1_usize;
                            ui.add_enabled(
                                false,
                                egui::DragValue::new(&mut disabled_depth)
                                    .range(1..=u32::MAX as usize),
                            );
                        } else {
                            ui.add(
                                egui::DragValue::new(&mut app.shell.ui.max_depth_draft)
                                    .range(1..=u32::MAX as usize),
                            );
                        }
                    });
                    ui.separator();
                    crate::app::render_dialogs::right_actions(ui, |ui| {
                        if ui.add(action_button("Cancel")).clicked() {
                            cancel_depth = true;
                        }
                        if ui.add(action_button("Apply")).clicked() {
                            apply_depth = true;
                        }
                    });
                });
            if apply_depth {
                let next_depth = crate::indexer::MaxDepth::limited(app.shell.ui.max_depth_draft)
                    .unwrap_or_default();
                egui::Popup::close_id(ui.ctx(), depth_popup_id);
                if next_depth != app.shell.runtime.max_depth {
                    app.manual_filter_changed(FilterValue::Depth(next_depth));
                    app.shell.tabs.mark_active_tab_meaningfully_engaged();
                    app.shell.runtime.max_depth = next_depth;
                    app.sync_active_tab_state();
                    app.mark_ui_state_dirty();
                    app.persist_ui_state_now();
                    app.request_filter_refresh(false);
                }
            } else if cancel_depth {
                egui::Popup::close_id(ui.ctx(), depth_popup_id);
            }
            let mut show_preview = app.shell.ui.show_preview();
            if centered_checkbox(ui, &mut show_preview, "Preview").changed() {
                app.set_preview_visible(show_preview);
                app.mark_ui_state_dirty();
                app.persist_ui_state_now();
            }
            ui.separator();
            if files_changed || dirs_changed {
                app.manual_filter_changed(FilterValue::Kind(true, true));
            }
            app.maybe_reindex_from_filter_toggles(
                use_filelist_changed,
                files_changed,
                dirs_changed,
                ignore_list_changed,
            );
        });

        let settings_paused = ui.horizontal_wrapped(|ui| {
            ui.add(egui::Label::new(app.source_text()).wrap()).on_hover_ui(|ui| {
                if let Some(snapshot) = app.shell.runtime.freshness.as_ref() {
                    ui.label(format!("Root: {}", normalize_path_for_display(&snapshot.root)));
                    if let crate::indexer::IndexSource::FileList(path) = &snapshot.source {
                        ui.label(format!("FileList: {}", normalize_path_for_display(path)));
                    }
                    if let Some(time) = crate::ui_model::format_system_time(snapshot.acquired_at) {
                        ui.label(format!("Acquired: {time}"));
                    }
                }
                ui.label("Acquisition time describes this snapshot; it does not guarantee the tree is current.");
                ui.label("Change checks cover only the loaded root FileList, not child FileLists, new FileLists, or tree changes.");
            });
            app.shared_settings_problem(ui)
        }).inner;

        let freshness_warning = app.shell.runtime.freshness.as_ref().and_then(|snapshot| {
            if !matches!(snapshot.source, crate::indexer::IndexSource::FileList(_)) {
                return None;
            }
            match snapshot.change {
                crate::app::freshness::FileListChange::Changed if settings_paused => None,
                crate::app::freshness::FileListChange::Changed => Some("FileList changed since loading"),
                crate::app::freshness::FileListChange::Unavailable => Some("FileList change check unavailable"),
                crate::app::freshness::FileListChange::Unchanged => None,
            }
        });
        if let Some(message) = freshness_warning {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(message).color(ui.visuals().warn_fg_color))
                    .on_hover_text("Only the loaded root FileList is checked. Verified updates reload automatically.");
                if ui.add(action_button("Refresh Index")).clicked() {
                    app.refresh_changed_filelist();
                }
            });
        }

        if app.shell.runtime.query_state.history_search_active {
            ui.label(
                egui::RichText::new("History Search")
                    .strong()
                    .color(ui.visuals().strong_text_color()),
            );
        }
        let editing_history_search = app.shell.runtime.query_state.history_search_active;
        let query_input_id = app.shell.ui.query_input_id();
        let query_focused_before_text_edit = ctx.memory(|m| m.has_focus(query_input_id));
        FlistWalkerApp::prepare_emacs_text_edit_shortcuts(
            &ctx,
            query_focused_before_text_edit,
            app.shell.runtime.emacs_keybindings_enabled,
            app.shell.ui.ime_composition_active,
        );
        let text_before_widget = if editing_history_search {
            app.shell.runtime.query_state.history_search_query.clone()
        } else {
            app.shell.runtime.query_state.query.clone()
        };
        let mut output = crate::app::render::single_line_editor(ui, if editing_history_search {
            &mut app.shell.runtime.query_state.history_search_query
        } else {
            &mut app.shell.runtime.query_state.query
        })
        .id(query_input_id)
        .lock_focus(true)
        .desired_width(f32::INFINITY)
        .hint_text(if editing_history_search {
            "Type to fuzzy-search query history..."
        } else {
            "Type to fuzzy-search files/folders..."
        })
        .show(ui);
        let _ = egui::Response::clone(&output.response).on_hover_ui_at_pointer(|ui| {
            if editing_history_search {
                ui.label(FlistWalkerApp::QUERY_HISTORY_SEARCH_TOOLTIP);
            } else {
                ui.label(FlistWalkerApp::SEARCH_HINTS_TOOLTIP);
            }
        });
        if app.shell.ui.focus_query_requested() {
            output.response.request_focus();
            app.clear_focus_query_request();
        }
        if app.shell.ui.unfocus_query_requested() {
            output.response.surrender_focus();
            app.clear_unfocus_query_request();
        }
        if !editing_history_search && app.query_cursor_to_end_requested() {
            let end = char_count(&app.shell.runtime.query_state.query);
            output
                .state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(end),
                )));
            output.state.clone().store(&ctx, output.response.id);
            app.clear_query_cursor_to_end_request();
        }
        let events = ctx.input(|i| i.events.clone());
        if !editing_history_search {
            let dirty_before = app.shell.runtime.query_state.query_history_dirty_since;
            let (query_event_changed, query_cursor_after_fallback) = app
                .process_query_input_events(
                    &ctx,
                    &events,
                    output.response.has_focus(),
                    output.response.changed(),
                    output.state.cursor.char_range(),
                );
            if query_event_changed {
                app.mark_query_widget_edited();
                if output.response.has_focus() {
                    let end = query_cursor_after_fallback
                        .unwrap_or_else(|| char_count(&app.shell.runtime.query_state.query));
                    output
                        .state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(end),
                        )));
                    output.state.clone().store(&ctx, output.response.id);
                }
                app.update_results();
            }
            if app.apply_emacs_query_shortcuts(&ctx, &mut output, &text_before_widget) {
                app.mark_query_widget_edited();
                app.update_results();
            }
            if output.response.changed() {
                let normalized = FlistWalkerApp::normalize_singleline_input(
                    &mut app.shell.runtime.query_state.query,
                );
                if normalized && output.response.has_focus() {
                    let end = char_count(&app.shell.runtime.query_state.query);
                    output
                        .state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(end),
                        )));
                    output.state.clone().store(&ctx, output.response.id);
                }
                app.mark_query_widget_edited();
                FlistWalkerApp::append_window_trace(
                    "query_text_changed",
                    &FlistWalkerApp::query_trace_summary(&app.shell.runtime.query_state.query),
                );
                app.update_results();
            }
            app.finish_query_ime_frame(
                &text_before_widget,
                dirty_before,
                &mut output,
                &events,
            );
        } else {
            let emacs_text_changed =
                app.apply_emacs_history_search_shortcuts(&ctx, &mut output, &text_before_widget);
            if output.response.changed() || emacs_text_changed {
                if FlistWalkerApp::normalize_singleline_input(
                    &mut app.shell.runtime.query_state.history_search_query,
                ) && output.response.has_focus()
                {
                    let end = char_count(&app.shell.runtime.query_state.history_search_query);
                    output
                        .state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(
                            egui::text::CCursor::new(end),
                        )));
                    output.state.clone().store(&ctx, output.response.id);
                }
                app.refresh_history_search_results();
            }
        }
        app.run_deferred_shortcuts(&ctx);
        app.render_query_assistance(ui);

        ui.horizontal_wrapped(|ui| {
            let count = app.shell.runtime.pinned_paths.len();
            for label in app.top_action_labels() {
                // Selection, list maintenance, indexing, then reference tools.
                if label == "Clear Selected" && count > 0
                    && ui.add(action_button(format!("Pinned ({count})..."))).clicked()
                {
                    app.open_selection_inspector();
                }
                if matches!(label, "File List..." | "Presets...") {
                    ui.add_space(ui.spacing().item_spacing.x);
                }
                if label == "File List..." {
                    app.shared_filelist_menu(ui);
                    continue;
                }
                if label == "Index..." {
                    index_menu(app, ui);
                    continue;
                }
                let caption = match (label, count) {
                    ("Open / Execute", n) if n > 0 => format!("Open selected ({n})"),
                    ("Copy Path(s)", n) if n > 0 => format!("Copy selected ({n})"),
                    _ => label.to_owned(),
                };
                let colors = (label == "Clear Selected" && count > 0)
                    .then(|| super::super::render_theme::pinned_action_colors(ui.visuals().dark_mode));
                let text = egui::RichText::new(caption);
                let mut button = egui::Button::new(if let Some((_, _, color)) = colors {
                    text.color(color)
                } else {
                    text
                });
                if let Some((fill, _, _)) = colors {
                    button = button.fill(fill);
                }
                let mut response = ui.add_enabled(app.top_action_enabled(label), baseline_button(button));
                if let Some((_, border, _)) = colors {
                    // Paint inside the allocated rect: overriding Button::stroke changes
                    // egui's state-dependent padding and shifts the toolbar on hover.
                    ui.painter().rect_stroke(
                        response.rect,
                        ui.visuals().widgets.inactive.corner_radius,
                        egui::Stroke::new(1.0, border),
                        egui::StrokeKind::Inside,
                    );
                }
                if label == "Presets..." {
                    response = response.on_hover_text(FlistWalkerApp::preset_top_action_tooltip());
                }
                let uses_selection = matches!(label, "Open / Execute" | "Copy Path(s)");
                if uses_selection {
                    // Several repaints can occur between pressing and releasing the button.
                    type ToolbarPress = (Option<u64>, Option<Option<(u64, Option<std::path::PathBuf>)>>, usize, u64);
                    let press = response.id.with("pressed-selection");
                    let targets = |tab, revision| -> ToolbarPress { (
                        tab,
                        (count == 0).then(|| app.shell.ui.painted_selection.clone()),
                        count,
                        revision,
                    ) };
                    if label == "Open / Execute" && !app.selection_activation_enabled() {
                        ui.data_mut(|data| data.remove::<ToolbarPress>(press));
                        continue;
                    }
                    if ui.input(|i| i.pointer.primary_pressed())
                        && (response.is_pointer_button_down_on() || response.clicked())
                    {
                        // The click belongs to the last painted tab, even if a
                        // shortcut already switched tabs before this widget ran.
                        let tab = app.shell.ui.painted_selection.as_ref().map(|(tab, _)| *tab);
                        let pressed = targets(tab, app.shell.ui.frame_pin_revision);
                        ui.data_mut(|data| data.insert_temp(press, pressed));
                    }
                    if response.clicked_by(egui::PointerButton::Primary)
                        && ui.data_mut(|data| data.remove_temp(press)) != Some(targets(app.current_tab_id(), app.shell.ui.pin_revision))
                    {
                        continue;
                    }
                }
                if !response.clicked() {
                    continue;
                }
                // egui turns repeated Space on a focused button into clicks.
                if label == "Open / Execute" && !response.clicked_by(egui::PointerButton::Primary)
                    && ui.input(|i| i.events.iter().any(|e| matches!(e,
                        egui::Event::Key { key: egui::Key::Space, pressed:true, repeat:true, .. })))
                {
                    continue;
                }
                if uses_selection && !app.selection_matches_paint() {
                    continue;
                }
                app.queue_top_action(label);
            }
        });
    });
}

mod top_panel;
mod widgets;
pub(super) use widgets::{aligned_checkbox, aligned_radio_value};

use self::widgets::{centered_top_panel_label, paint_compact_combo_selected_text};
use super::paged_preview_flow::{PagedPreviewView, PreviewAction};
use super::{
    render_theme, EntryDisplayKind, EntryKind, FlistWalkerApp, ResultSortMode, ResultSortScope,
};
use crate::app::render::{action_button, baseline_button};
use crate::ui_model::{PagedTextPreview, PreviewPageState, SyntaxTokenKind};
use eframe::egui;
#[cfg(test)]
use std::cell::RefCell;
use std::path::Path;

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) enum TestResultRowInteraction {
    None,
    Click(usize),
    DoubleClick(usize),
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct ResultRenderProbe {
    pub(super) rendered_rows: Vec<usize>,
    pub(super) action_rows: Vec<usize>,
    pub(super) action_parent_rows: Vec<usize>,
    pub(super) row_rects: Vec<(usize, egui::Rect)>,
    pub(super) header_controls: Vec<(&'static str, egui::Rect)>,
    pub(super) header_bounds: Option<egui::Rect>,
    pub(super) scroll: Option<(egui::Id, egui::Vec2, egui::Rect)>,
}

#[cfg(test)]
pub(super) struct PreviewControlProbe {
    pub(super) action: PreviewAction,
    pub(super) rect: egui::Rect,
    pub(super) enabled: bool,
    pub(super) selected: bool,
}

#[cfg(test)]
struct ActiveResultRenderProbe {
    interaction: TestResultRowInteraction,
    result: ResultRenderProbe,
}

#[cfg(test)]
thread_local! {
    static RESULT_RENDER_PROBE: RefCell<Option<ActiveResultRenderProbe>> = const { RefCell::new(None) };
    static FORCE_IGNORE_LIST_CHECKBOX_CLICK: RefCell<bool> = const { RefCell::new(false) };
    static PREVIEW_RENDER_ROWS: RefCell<Option<usize>> = const { RefCell::new(None) };
    static PREVIEW_CONTROL_PROBE: RefCell<Option<Vec<PreviewControlProbe>>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn begin_preview_control_probe() {
    PREVIEW_CONTROL_PROBE.with(|probe| *probe.borrow_mut() = Some(Vec::new()));
}

#[cfg(test)]
pub(super) fn take_preview_control_probe() -> Vec<PreviewControlProbe> {
    PREVIEW_CONTROL_PROBE.with(|probe| probe.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
pub(super) fn force_ignore_list_checkbox_click() {
    FORCE_IGNORE_LIST_CHECKBOX_CLICK.with(|forced| *forced.borrow_mut() = true);
}

#[cfg(test)]
fn take_forced_ignore_list_checkbox_click() -> bool {
    FORCE_IGNORE_LIST_CHECKBOX_CLICK.with(|forced| std::mem::take(&mut *forced.borrow_mut()))
}

#[cfg(test)]
pub(super) fn begin_result_render_probe(interaction: TestResultRowInteraction) {
    RESULT_RENDER_PROBE.with(|probe| {
        *probe.borrow_mut() = Some(ActiveResultRenderProbe {
            interaction,
            result: ResultRenderProbe::default(),
        });
    });
}

#[cfg(test)]
pub(super) fn take_result_render_probe() -> ResultRenderProbe {
    RESULT_RENDER_PROBE.with(|probe| {
        probe
            .borrow_mut()
            .take()
            .map(|active| active.result)
            .unwrap_or_default()
    })
}

#[cfg(test)]
fn record_rendered_result_row(index: usize, rect: egui::Rect) -> TestResultRowInteraction {
    RESULT_RENDER_PROBE.with(|probe| {
        let mut probe = probe.borrow_mut();
        let Some(active) = probe.as_mut() else {
            return TestResultRowInteraction::None;
        };
        active.result.rendered_rows.push(index);
        active.result.row_rects.push((index, rect));
        active.interaction
    })
}

#[cfg(test)]
fn record_result_action(index: usize, open_parent: bool) -> bool {
    RESULT_RENDER_PROBE.with(|probe| {
        let mut probe = probe.borrow_mut();
        let Some(active) = probe.as_mut() else {
            return false;
        };
        active.result.action_rows.push(index);
        if open_parent {
            active.result.action_parent_rows.push(index);
        }
        true
    })
}

pub(super) fn centered_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    top_panel::centered_checkbox(ui, checked, label)
}

#[cfg(test)]
pub(super) fn update_max_depth_draft_for_unlimited(draft: &mut usize, unlimited: bool) {
    top_panel::update_max_depth_draft_for_unlimited(draft, unlimited);
}

pub(super) fn render_top_panel(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    top_panel::render(app, ui);
}

pub(super) fn preview_text_style() -> egui::TextStyle {
    // The proportional family has the asynchronously loaded CJK font first.
    // Using the monospace fallback made Japanese glyphs and Latin text use
    // different vertical metrics, which visibly shifted mixed-language lines.
    egui::TextStyle::Body
}

pub(super) fn render_status_panel(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    egui::Panel::bottom("status")
        .resizable(false)
        .exact_size(24.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let version_text = format!("v{}", env!("CARGO_PKG_VERSION"));
                let version_font = egui::TextStyle::Body.resolve(ui.style());
                let version_width = ui
                    .painter()
                    .layout_no_wrap(
                        version_text.clone(),
                        version_font.clone(),
                        ui.visuals().text_color(),
                    )
                    .size()
                    .x;
                if let Some(label) = app.action_progress_label() {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label(label);
                    ui.separator();
                }
                if app.can_cancel_create_filelist() {
                    let cancel_label = if app.shell.features.filelist.workflow.cancel_requested {
                        "Canceling FileList..."
                    } else {
                        "Cancel Create File List"
                    };
                    if ui
                        .add_enabled(
                            !app.shell.features.filelist.workflow.cancel_requested,
                            action_button(cancel_label),
                        )
                        .clicked()
                    {
                        app.cancel_create_filelist();
                    }
                    ui.separator();
                }
                let reserved_width =
                    version_width + ui.spacing().item_spacing.x + ui.spacing().icon_width;
                let status_width = (ui.available_width() - reserved_width).max(0.0);
                let mut status_line = app.status_line_text();
                if app.shell.ui.ignore_list_enabled {
                    if let Some(error) = &app.shell.runtime.ignore_list_terms.error {
                        status_line = format!("{error} · {status_line}");
                    }
                }
                if let Some(activity) = app.shell.features.filelist.shared.activity() {
                    status_line = format!("{activity} · {status_line}");
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(status_width, ui.available_height()),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(status_width);
                        ui.add(egui::Label::new(&status_line).truncate())
                            .on_hover_text(&status_line);
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(version_text);
                    ui.separator();
                });
            });
        });
}

fn result_row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + (FlistWalkerApp::RESULT_ROW_V_MARGIN * 2.0)
}

fn preview_visible_prefix(line: &str) -> (&str, bool) {
    if let Some((boundary, _)) = line.char_indices().nth(4_096) {
        (&line[..boundary], true)
    } else {
        (line, false)
    }
}

pub(super) fn preview_paged_row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&preview_text_style()) + 4.0
}

fn preview_token_color(kind: SyntaxTokenKind, dark: bool) -> egui::Color32 {
    const COLUMN_DARK: [(u8, u8, u8); 8] = [
        (103, 183, 255),
        (132, 213, 157),
        (255, 190, 116),
        (211, 164, 255),
        (255, 142, 164),
        (98, 216, 207),
        (245, 225, 126),
        (200, 211, 232),
    ];
    const COLUMN_LIGHT: [(u8, u8, u8); 8] = [
        (31, 91, 158),
        (29, 112, 63),
        (158, 78, 18),
        (112, 68, 157),
        (166, 47, 73),
        (10, 112, 111),
        (126, 101, 0),
        (75, 85, 110),
    ];
    let (r, g, b) = match (kind, dark) {
        (SyntaxTokenKind::Keyword, true) => (198, 155, 255),
        (SyntaxTokenKind::String, true) => (157, 213, 161),
        (SyntaxTokenKind::Comment, true) => (143, 151, 163),
        (SyntaxTokenKind::Number, true) => (242, 182, 126),
        (SyntaxTokenKind::Heading | SyntaxTokenKind::Tag, true) => (107, 191, 246),
        (SyntaxTokenKind::Attribute | SyntaxTokenKind::Preprocessor, true) => (239, 194, 117),
        (SyntaxTokenKind::Delimiter, true) => (220, 220, 220),
        (SyntaxTokenKind::Column(column), true) => COLUMN_DARK[column as usize % 8],
        (SyntaxTokenKind::Keyword, false) => (111, 50, 150),
        (SyntaxTokenKind::String, false) => (26, 111, 54),
        (SyntaxTokenKind::Comment, false) => (96, 103, 111),
        (SyntaxTokenKind::Number, false) => (151, 82, 27),
        (SyntaxTokenKind::Heading | SyntaxTokenKind::Tag, false) => (29, 92, 157),
        (SyntaxTokenKind::Attribute | SyntaxTokenKind::Preprocessor, false) => (135, 88, 16),
        (SyntaxTokenKind::Delimiter, false) => (100, 100, 100),
        (SyntaxTokenKind::Column(column), false) => COLUMN_LIGHT[column as usize % 8],
    };
    egui::Color32::from_rgb(r, g, b)
}

pub(super) fn preview_line_job(
    document: &PagedTextPreview,
    index: usize,
    color_enabled: bool,
    ui: &egui::Ui,
) -> egui::text::LayoutJob {
    let original = document.line(index).unwrap_or("");
    let (visible, _) = preview_visible_prefix(original);
    let prefix_len = visible.len();
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let plain = egui::TextFormat {
        font_id: preview_text_style().resolve(ui.style()),
        color: ui.visuals().text_color(),
        ..Default::default()
    };
    if !color_enabled
        || document
            .syntax()
            .is_none_or(|syntax| syntax.is_plain_fallback())
    {
        job.append(visible, 0.0, plain);
        return job;
    }
    let Some(line_range) = document.line_range(index) else {
        return job;
    };
    let line_start = line_range.start as usize;
    let line_end = line_start + prefix_len;
    let mut position = line_start;
    let spans = document.syntax_spans();
    let first = spans.partition_point(|span| span.range.end as usize <= line_start);
    for span in &spans[first..] {
        let span_start = span.range.start as usize;
        if span_start >= line_end {
            break;
        }
        let span_end = (span.range.end as usize).min(line_end);
        let start = span_start.max(position).max(line_start);
        if position < start {
            job.append(
                &original[position - line_start..start - line_start],
                0.0,
                plain.clone(),
            );
        }
        if start < span_end {
            let mut style = plain.clone();
            style.color = preview_token_color(span.kind, ui.visuals().dark_mode);
            job.append(
                &original[start - line_start..span_end - line_start],
                0.0,
                style,
            );
            position = span_end;
        }
    }
    if position < line_end {
        job.append(
            &original[position - line_start..prefix_len],
            0.0,
            plain.clone(),
        );
    }
    job
}

fn render_preview_line(
    ui: &mut egui::Ui,
    document: &PagedTextPreview,
    index: usize,
    color_enabled: bool,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("{:>5}", index + 1))
                    .weak()
                    .monospace(),
            )
            .selectable(false),
        );
        ui.add(
            egui::Label::new(preview_line_job(document, index, color_enabled, ui))
                .selectable(true)
                .wrap_mode(egui::TextWrapMode::Extend),
        );
        if document
            .line(index)
            .is_some_and(|line| preview_visible_prefix(line).1)
        {
            ui.add(egui::Label::new("... [line truncated]").selectable(false));
        }
    });
}

fn render_paged_preview(
    ui: &mut egui::Ui,
    document: &PagedTextPreview,
    view: &mut PagedPreviewView,
) -> Option<PreviewAction> {
    let generation = view.display_generation;
    let busy = view.busy;
    let error = view.error;
    let color_enabled = view.color_enabled;
    for line in document.header.lines() {
        ui.label(line);
    }
    ui.separator();
    let controls_height = 110.0 + if error.is_some() { 22.0 } else { 0.0 };
    let body_height = (ui.available_height() - controls_height).max(80.0);
    let row_height = preview_paged_row_height(ui);
    if view.scroll_generation != generation {
        view.scroll_offset = 0.0;
        view.scroll_generation = generation;
    }
    let mut scroll = egui::ScrollArea::both().id_salt(("paged-preview", view.tab_id, generation));
    if view.scroll_pages != 0 {
        scroll = scroll.vertical_scroll_offset(
            (view.scroll_offset + view.scroll_pages as f32 * body_height).max(0.0),
        );
        view.scroll_pages = 0;
    }
    let scroll_output = scroll
        .max_height(body_height)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, document.line_count(), |ui, rows| {
            for (slot, index) in rows.enumerate() {
                #[cfg(test)]
                PREVIEW_RENDER_ROWS.with(|count| {
                    if let Some(value) = count.borrow_mut().as_mut() {
                        *value += 1;
                    }
                });
                // The viewport reuses a slot for different lines. Keep its layout ID
                // fixed, but let selectable text follow the document line across slots.
                let slot_id = ui.make_persistent_id(("preview-slot", slot));
                let line_id = ui.make_persistent_id(("preview-line", index));
                ui.scope_builder(egui::UiBuilder::new().id(slot_id), |ui| {
                    ui.scope_builder(egui::UiBuilder::new().id(line_id), |ui| {
                        render_preview_line(ui, document, index, color_enabled);
                    });
                });
            }
        });
    view.scroll_offset = scroll_output.state.offset.y;
    ui.separator();
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        let status = match document.state() {
            PreviewPageState::More => "More available",
            PreviewPageState::Eof => "End of file",
            PreviewPageState::LimitReached => "Display limit reached",
        };
        ui.label(format!("{} lines shown · {status}", document.line_count()));
        if busy {
            ui.spinner();
        }
    });
    if let Some(error) = error {
        ui.colored_label(
            ui.visuals().error_fg_color,
            super::paged_preview_flow::page_error_label(error),
        );
    }
    let focus_hint = format!(
        "{}+Shift+L: Search / Preview",
        FlistWalkerApp::primary_shortcut_label()
    );
    ui.weak(&focus_hint);
    ui.horizontal_wrapped(|ui| {
        if !ui.visuals().dark_mode {
            // Readable disabled labels on the white preview surface.
            ui.visuals_mut().disabled_alpha = 0.67;
        }
        for candidate in PreviewAction::ALL {
            let label = match candidate {
                PreviewAction::ToggleColor => if color_enabled { "Color: on" } else { "Color: off" },
                PreviewAction::More => "Load more",
                PreviewAction::Reload => "Reload preview",
            };
            let selected = view.controls_focused && view.selected_control == candidate;
            let button = egui::Button::new(label).stroke(if selected {
                egui::Stroke::new(2.0, ui.visuals().selection.stroke.color)
            } else {
                ui.visuals().widgets.inactive.bg_stroke
            });
            let response = ui.add_enabled(candidate.available(document, busy, error), baseline_button(button))
                .on_hover_text(format!("{focus_hint}\nLeft / Right: select; Enter / Space: activate; Esc: return to search"));
            if selected && !ui.clip_rect().contains_rect(response.rect) {
                response.scroll_to_me(Some(egui::Align::Center));
            }
            #[cfg(test)]
            PREVIEW_CONTROL_PROBE.with(|probe| {
                if let Some(controls) = probe.borrow_mut().as_mut() {
                    controls.push(PreviewControlProbe { action: candidate, rect: response.rect, enabled: response.enabled(), selected });
                }
            });
            if response.clicked() {
                view.selected_control = candidate;
                action = Some(candidate);
            }
        }
    });
    action
}

pub(super) fn render_results_and_preview(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    if app.shell.runtime.query_state.history_search_active {
        app.shell.ui.set_preview_resize_in_progress(false);
        render_history_search_results(app, ui);
        app.clear_scroll_to_current();
        return;
    }
    if app.shell.ui.show_preview() {
        let paged_document = app.paged_preview_for_current().cloned();
        let mut preview_action = None;
        let header_height = results_header_height(ui);
        let header_center_y = ui.available_rect_before_wrap().top() + header_height / 2.0;
        let max_preview_width = (ui.available_width() - FlistWalkerApp::MIN_RESULTS_PANEL_WIDTH)
            .max(FlistWalkerApp::MIN_PREVIEW_PANEL_WIDTH);
        let panel = egui::Panel::right("preview-panel")
            .resizable(true)
            .default_size(app.shell.ui.preview_panel_width().min(max_preview_width))
            .min_size(FlistWalkerApp::MIN_PREVIEW_PANEL_WIDTH)
            .max_size(max_preview_width);
        let response = panel.show(ui, |ui| {
            widgets::centered_panel_heading(ui, "Preview", header_height, header_center_y);
            let preview_width = ui.available_width();
            let preview_height = ui.available_height();
            ui.allocate_ui_with_layout(
                egui::vec2(preview_width, preview_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let frame_fill = ui.visuals().extreme_bg_color;
                    egui::Frame::NONE.fill(frame_fill).show(ui, |ui| {
                        ui.set_min_size(egui::vec2(preview_width, preview_height));
                        if let Some(document) = paged_document.as_ref() {
                            egui::ScrollArea::vertical()
                                .id_salt((
                                    "preview-details",
                                    app.paged_preview_view.tab_id,
                                    app.paged_preview_view.display_generation,
                                ))
                                .max_height(preview_height)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    // ScrollArea salts separate offsets, but selectable labels
                                    // (including the header) inherit the parent UI's identity.
                                    let view = &mut app.paged_preview_view;
                                    preview_action = ui
                                        .push_id(
                                            (
                                                "preview-document",
                                                view.tab_id,
                                                view.display_generation,
                                            ),
                                            |ui| render_paged_preview(ui, document, view),
                                        )
                                        .inner;
                                });
                        } else {
                            if app.initial_preview_reload_visible()
                                && ui
                                    .add_enabled(
                                        app.initial_preview_reload_available(),
                                        action_button("Reload"),
                                    )
                                    .clicked()
                            {
                                preview_action = Some(PreviewAction::Reload);
                            }
                            egui::ScrollArea::both()
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add_sized(
                                        egui::vec2(preview_width, preview_height),
                                        egui::TextEdit::multiline(
                                            app.shell.runtime.preview_text_mut(),
                                        )
                                        .interactive(false)
                                        .font(preview_text_style())
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(1),
                                    );
                                });
                        }
                    });
                },
            );
        });
        if let Some(action) = preview_action {
            app.apply_preview_action(action);
        }
        let new_width = response
            .response
            .rect
            .width()
            .max(FlistWalkerApp::MIN_PREVIEW_PANEL_WIDTH);
        if (new_width - app.shell.ui.preview_panel_width()).abs() > 1.0 {
            app.shell.ui.set_preview_panel_width(new_width);
            app.mark_ui_state_dirty();
        }
        let splitter_x = response.response.rect.left();
        let splitter_pressed = ui.input(|i| {
            let Some(pos) = i.pointer.interact_pos() else {
                return false;
            };
            i.pointer.primary_down() && (pos.x - splitter_x).abs() <= 8.0
        });
        app.shell
            .ui
            .set_preview_resize_in_progress(response.response.dragged() || splitter_pressed);
        render_results_list(app, ui);
    } else {
        app.shell.ui.set_preview_resize_in_progress(false);
        render_results_list(app, ui);
    }
    app.clear_scroll_to_current();
}

fn labeled_results_combo(
    ui: &mut egui::Ui,
    label: &str,
    combo_width: f32,
    row_height: f32,
    render_combo: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let label_width = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x;
    // ComboBox builds its own horizontal UI. Reserve the complete labeled group
    // in the wrapping parent before rendering it, so its button cannot overflow
    // into Preview when the current line has too little remaining space.
    ui.allocate_ui_with_layout(
        egui::vec2(
            label_width + ui.spacing().item_spacing.x + combo_width,
            row_height,
        ),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().interact_size.y = row_height;
            centered_top_panel_label(ui, label, egui::Vec2::ZERO);
            render_combo(ui)
        },
    )
    .inner
}

fn results_header_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Heading)
        .max(ui.text_style_height(&egui::TextStyle::Body) + 2.0 * ui.spacing().button_padding.y)
        .max(ui.spacing().interact_size.y)
}

pub(super) fn render_results_list(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    #[cfg(test)]
    RESULT_RENDER_PROBE.with(|probe| {
        if let Some(active) = probe.borrow_mut().as_mut() {
            active.result.header_bounds = Some(ui.available_rect_before_wrap());
        }
    });
    let row_height = results_header_height(ui);
    let header_center_y = ui.available_rect_before_wrap().top() + row_height / 2.0;
    let text_width = |text: &str, style: egui::TextStyle| {
        ui.painter()
            .layout_no_wrap(
                text.to_owned(),
                style.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x
    };
    let shown = app.shell.runtime.results.len();
    let total = app.shell.runtime.total_match_count;
    let shown_label = if total > shown {
        format!("{shown} of {total} shown")
    } else {
        format!("{shown} shown")
    };
    let gap = ui.spacing().item_spacing.x;
    let caption_width = text_width("Results", egui::TextStyle::Heading)
        + gap
        + text_width(&shown_label, egui::TextStyle::Body);
    let sort_width = text_width("Sorted by", egui::TextStyle::Body)
        + gap
        + FlistWalkerApp::RESULT_SORT_SELECTOR_WIDTH;
    let scope_width = text_width("Scope", egui::TextStyle::Body) + gap + 126.0;
    let controls_width = sort_width + gap + scope_width;
    let available_width = ui.available_width();
    let separate_controls = caption_width + gap + controls_width > available_width;
    let split_controls = controls_width > available_width;
    // Allocate the complete row height before any widget so the heading, count,
    // labels and combo text share a center/baseline at every font size and DPI.
    ui.allocate_ui_with_layout(
        egui::vec2(available_width, row_height),
        egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
        |ui| {
            widgets::centered_panel_heading(ui, "Results", row_height, header_center_y);
            centered_top_panel_label(ui, shown_label, egui::Vec2::ZERO);
            if separate_controls {
                ui.end_row();
            }
            let controls_row_width = if split_controls {
                sort_width
            } else {
                controls_width
            };
            ui.add_space(
                (ui.available_size_before_wrap().x - controls_row_width - 1.0)
                    .max(0.0)
                    .floor(),
            );
            let original_scope = app.shell.runtime.result_sort_scope;
            let mut selected_scope = original_scope;
            let mut selected = app.shell.runtime.result_sort_mode;
            let sort_response = labeled_results_combo(
                ui,
                "Sorted by",
                FlistWalkerApp::RESULT_SORT_SELECTOR_WIDTH,
                row_height,
                |ui| {
                    egui::ComboBox::from_id_salt("results-sort-selector")
                        .width(FlistWalkerApp::RESULT_SORT_SELECTOR_WIDTH)
                        .selected_text("")
                        .show_ui(ui, |ui| {
                            ui.set_min_width(FlistWalkerApp::RESULT_SORT_SELECTOR_WIDTH);
                            for mode in [
                                ResultSortMode::Score,
                                ResultSortMode::NameAsc,
                                ResultSortMode::NameDesc,
                                ResultSortMode::PathAsc,
                                ResultSortMode::PathDesc,
                                ResultSortMode::ModifiedDesc,
                                ResultSortMode::ModifiedAsc,
                                ResultSortMode::CreatedDesc,
                                ResultSortMode::CreatedAsc,
                                ResultSortMode::SizeDesc,
                                ResultSortMode::SizeAsc,
                            ] {
                                super::render::baseline_selectable_value(
                                    ui,
                                    &mut selected,
                                    mode,
                                    mode.label(),
                                );
                            }
                        })
                        .response
                },
            );
            #[cfg(test)]
            RESULT_RENDER_PROBE.with(|probe| {
                if let Some(active) = probe.borrow_mut().as_mut() {
                    active
                        .result
                        .header_controls
                        .push(("sort", sort_response.rect));
                }
            });
            paint_compact_combo_selected_text(ui, &sort_response, selected.label());

            if split_controls {
                ui.end_row();
                ui.add_space((ui.max_rect().width() - scope_width - 1.0).max(0.0).floor());
            }
            let scope_response = labeled_results_combo(ui, "Scope", 126.0, row_height, |ui| {
                egui::ComboBox::from_id_salt("results-sort-scope-selector")
                    .width(126.0)
                    .selected_text("")
                    .show_ui(ui, |ui| {
                        ui.set_min_width(126.0);
                        for scope in [ResultSortScope::ShownResults, ResultSortScope::AllMatches] {
                            super::render::baseline_selectable_value(
                                ui,
                                &mut selected_scope,
                                scope,
                                scope.label(),
                            );
                        }
                    })
                    .response
            });
            #[cfg(test)]
            RESULT_RENDER_PROBE.with(|probe| {
                if let Some(active) = probe.borrow_mut().as_mut() {
                    active
                        .result
                        .header_controls
                        .push(("scope", scope_response.rect));
                }
            });
            paint_compact_combo_selected_text(ui, &scope_response, selected_scope.label());

            if selected != app.shell.runtime.result_sort_mode {
                app.select_result_sort_mode(selected);
            }
            if selected_scope != original_scope {
                app.set_result_sort_scope(selected_scope);
            }
        },
    );
    if app.shell.runtime.result_sort_mode.uses_metadata()
        && app.shell.runtime.result_sort_scope == ResultSortScope::ShownResults
    {
        ui.weak(format!(
            "Sorting shown {} results only",
            app.shell.runtime.results.len()
        ));
    }
    app.render_empty_result_assistance(ui);
    let scroll_enabled =
        FlistWalkerApp::results_scroll_enabled(app.shell.ui.preview_resize_in_progress());
    let scroll_source = if scroll_enabled {
        egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL
    } else {
        egui::scroll_area::ScrollSource::NONE
    };
    // A later ModifiersChanged event can update the frame snapshot after this
    // click was queued. Keep the click's own chord, including Shift activation.
    let click_modifiers = ui.input(|i| {
        i.events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                    ..
                } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or(i.modifiers)
    });
    let pin_enabled = app.shell.runtime.modifier_click_pins_enabled;
    let pins_with = |modifiers: egui::Modifiers| {
        pin_enabled && modifiers.command && !modifiers.shift && !modifiers.alt
    };
    let modifier_pin = pins_with(click_modifiers);
    let mut clicked_row: Option<usize> = None;
    let mut pin_path = None;
    type RowTarget = (u64, std::path::PathBuf, u64);
    let press_id = egui::Id::new("result-press");
    let click_id = egui::Id::new("result-first-click");
    // A gesture spanning a blocked frame cannot become a fresh double click.
    if !app.row_activation_enabled() {
        ui.ctx().data_mut(|data| {
            data.remove::<RowTarget>(click_id);
        });
    }
    let pressed_at = ui.input(|i| {
        i.events.iter().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            } => Some((*pos, *modifiers)),
            _ => None,
        })
    });
    if let Some((pos, modifiers)) = pressed_at {
        let previous_target = app
            .shell
            .ui
            .painted_selection
            .as_ref()
            .filter(|(tab, _)| Some(*tab) == app.current_tab_id())
            .and_then(|(tab, _)| {
                app.shell
                    .ui
                    .painted_rows
                    .iter()
                    .find(|row| row.rect.contains(pos))
                    .map(|row| (*tab, row.path.clone(), app.shell.ui.pin_revision))
            });
        ui.ctx().data_mut(|data| {
            data.remove::<(RowTarget, bool)>(press_id);
            if let Some(target) = previous_target {
                data.insert_temp(press_id, (target, pins_with(modifiers)));
            }
        });
    }
    let mut painted_current = None;
    app.shell.ui.painted_rows.clear();
    let pointer_released = ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary));
    let mut execute_row: Option<usize> = None;
    let prefer_relative = app.prefer_relative_display();
    app.ensure_highlight_cache_scope(prefer_relative);
    let row_height = result_row_height(ui);
    let total_rows = app.shell.runtime.results.len();
    // ScrollArea converts its salt to IdSalt before making the persistent ID. Match
    // that conversion: a different ID silently reads offset 0 and scrolls on every
    // upward step. Keep regression_results_cursor_round_trip_* paired with this.
    let scroll_area_id = ui.make_persistent_id(egui::IdSalt::new("results-scroll-area"));
    let mut scroll_area = egui::ScrollArea::both()
        .id_salt("results-scroll-area")
        .scroll_source(scroll_source)
        .auto_shrink([false, false]);
    if app.shell.ui.scroll_to_current() {
        if let Some(current) = app
            .shell
            .runtime
            .current_row
            .filter(|row| *row < total_rows)
        {
            // Regression guard: materialize an offscreen current row without pinning every
            // keyboard step to the viewport top. Do not replace this visibility clamp with
            // an unconditional row offset; keep it paired with regression_single_step_*.
            let row_stride = row_height + ui.spacing().item_spacing.y;
            let current_top = current as f32 * row_stride;
            let current_bottom = current_top + row_height;
            let viewport_height = ui.available_height().max(row_height);
            let previous_offset = egui::scroll_area::State::load(ui.ctx(), scroll_area_id)
                .unwrap_or_default()
                .offset
                .y;
            let next_offset = if current_top < previous_offset {
                current_top
            } else if current_bottom > previous_offset + viewport_height {
                current_bottom - viewport_height
            } else {
                previous_offset
            };
            scroll_area = scroll_area.vertical_scroll_offset(next_offset.max(0.0));
        }
    }
    let scroll_output = scroll_area.show_rows(ui, row_height, total_rows, |ui, visible_rows| {
        let row_width = ui.available_width().max(0.0);
        let text_center = super::render::single_line_reference_center_y(
            ui,
            egui::TextFormat::default().font_id,
            "Hg",
        );
        // Regression guard: only visible rows may clone paths or allocate widgets;
        // iterating the full result set here makes every frame O(total results).
        for i in visible_rows {
            let Some((path, _score)) = app.shell.runtime.results.get(i) else {
                continue;
            };
            let path = path.clone();
            let is_current = app.shell.runtime.current_row == Some(i);
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(row_width, row_height), egui::Sense::click());
            render_result_row(
                app,
                ui,
                rect,
                (i, &path),
                is_current,
                prefer_relative,
                text_center,
            );
            let visible = ui.is_rect_visible(rect);
            if is_current && visible {
                painted_current = Some(path.clone());
            }
            #[cfg(test)]
            let test_interaction = record_rendered_result_row(i, rect);
            #[cfg(test)]
            let test_clicked =
                matches!(test_interaction, TestResultRowInteraction::Click(row) if row == i);
            #[cfg(not(test))]
            let test_clicked = false;
            #[cfg(test)]
            let test_double_clicked = matches!(
                test_interaction,
                TestResultRowInteraction::DoubleClick(row) if row == i
            );
            #[cfg(not(test))]
            let test_double_clicked = false;
            let double_clicked = response.double_clicked() || test_double_clicked;
            if response.clicked() || test_clicked || double_clicked {
                clicked_row = Some(i);
                // A double click must resolve to the same tab and path at
                // both clicks, even if the row index and widget ID survived.
                let matches = |(tab, pressed, revision): &RowTarget| {
                    Some(*tab) == app.current_tab_id()
                        && *pressed == path
                        && *revision == app.shell.ui.pin_revision
                };
                let (verified, first_matches) = ui.ctx().data_mut(|data| {
                    let first_matches = data
                        .get_temp::<RowTarget>(click_id)
                        .as_ref()
                        .is_some_and(matches);
                    data.remove::<RowTarget>(click_id);
                    let pressed = data.get_temp::<(RowTarget, bool)>(press_id);
                    let verified = pressed
                        .as_ref()
                        .is_some_and(|(target, pin)| matches(target) && *pin == modifier_pin);
                    if !double_clicked && !modifier_pin && verified && app.row_activation_enabled()
                    {
                        if let Some((target, _)) = pressed {
                            data.insert_temp(click_id, target);
                        }
                    }
                    (verified, first_matches)
                });
                if modifier_pin && !double_clicked && (verified || test_clicked) {
                    pin_path = Some(path.clone());
                }
                if double_clicked
                    && !modifier_pin
                    && (test_double_clicked || verified && first_matches)
                {
                    execute_row = Some(i);
                }
            }
            if visible {
                app.shell
                    .ui
                    .painted_rows
                    .push(super::ui_state::PaintedResultRow {
                        row: i,
                        rect: rect.intersect(ui.clip_rect()),
                        path,
                    });
            }
        }
    });
    #[cfg(test)]
    RESULT_RENDER_PROBE.with(|probe| {
        if let Some(active) = probe.borrow_mut().as_mut() {
            active.result.scroll = Some((
                scroll_output.id,
                scroll_output.state.offset,
                scroll_output.inner_rect.intersect(ui.clip_rect()),
            ));
        }
    });
    if app.shell.indexing.in_progress
        && matches!(
            app.shell.indexing.build.index.source,
            crate::indexer::IndexSource::FileList(_)
        )
        && scroll_output.content_size.y > scroll_output.inner_rect.height().ceil()
    {
        // Complete only the results bar fade. Reuse the vertical animation
        // ID from egui ScrollArea so the initial overflow cannot spin the
        // GUI while FileList progress and search already schedule updates.
        ui.ctx()
            .animate_bool_with_time(scroll_output.id.with("v"), true, 0.0);
    }
    app.shell.ui.painted_selection = app.current_tab_id().map(|tab| (tab, painted_current));
    if pointer_released {
        ui.ctx()
            .data_mut(|data| data.remove::<(RowTarget, bool)>(press_id));
    }
    if let Some(i) = clicked_row {
        if app.shell.runtime.current_row != Some(i) {
            app.shell.tabs.mark_active_tab_meaningfully_engaged();
        }
        app.set_current_row(Some(i));
        if let Some(path) = pin_path {
            if app
                .shell
                .runtime
                .results
                .get(i)
                .is_some_and(|(current, _)| *current == path)
            {
                app.toggle_pin_current();
            }
        }
        app.refresh_preview_for_current();
        app.refresh_status_line();
    }
    if let Some(i) = execute_row {
        app.shell.tabs.mark_active_tab_meaningfully_engaged();
        app.set_current_row(Some(i));
        let open_parent_for_files = click_modifiers.shift;
        #[cfg(test)]
        if !record_result_action(i, open_parent_for_files) {
            app.execute_result_row_for_activation(i, open_parent_for_files);
        }
        #[cfg(not(test))]
        app.execute_result_row_for_activation(i, open_parent_for_files);
    }
}

pub(in crate::app) fn selection_scroll_requested(
    ui: &egui::Ui,
    surface: &'static str,
    selection: egui::Id,
) -> bool {
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx().data_mut(|data| {
        let key = egui::Id::new(("selection-scroll", surface));
        let previous = data.get_temp::<(egui::Id, u64)>(key);
        data.insert_temp(key, (selection, frame));
        previous.is_none_or(|(old, last_frame)| old != selection || last_frame + 1 < frame)
    })
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ListScrollProbe {
    pub id: egui::Id,
    pub offset: egui::Vec2,
    pub viewport: egui::Rect,
    pub selected: Option<egui::Rect>,
}

#[cfg(test)]
pub(in crate::app) fn record_list_scroll(
    ctx: &egui::Context,
    surface: &'static str,
    id: egui::Id,
    offset: egui::Vec2,
    viewport: egui::Rect,
    selected: Option<egui::Rect>,
) {
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(surface),
            ListScrollProbe {
                id,
                offset,
                viewport,
                selected,
            },
        )
    });
}

pub(super) fn render_history_search_results(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    ui.heading("History Results");
    ui.label(format!(
        "{} items in history, {} matches",
        app.shell.runtime.query_state.query_history.len(),
        app.shell.runtime.query_state.history_search_results.len()
    ));
    let follow_selection = selection_scroll_requested(
        ui,
        "history-search-results",
        egui::Id::new((
            app.current_tab_id(),
            &app.shell.runtime.query_state.history_search_query,
            app.shell.runtime.query_state.history_search_current,
        )),
    );
    #[cfg(test)]
    let mut selected_rect = None;
    let scroll = egui::ScrollArea::vertical()
        .id_salt("history-search-results")
        .animated(false)
        .scroll_source(
            egui::scroll_area::ScrollSource::SCROLL_BAR
                | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
        )
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut clicked_row: Option<usize> = None;
            let mut accept_row: Option<usize> = None;

            for (index, entry) in app
                .shell
                .runtime
                .query_state
                .history_search_results
                .iter()
                .enumerate()
            {
                let is_current =
                    app.shell.runtime.query_state.history_search_current == Some(index);
                let prefix = if is_current { "▶" } else { "·" };
                let text = format!("{prefix} {entry}");
                let selected_bg = render_theme::selected_fill(ui.visuals().dark_mode);
                let fill = if is_current {
                    selected_bg
                } else {
                    egui::Color32::TRANSPARENT
                };
                let row = egui::Frame::NONE
                    .fill(fill)
                    .inner_margin(egui::Margin::symmetric(3, 2))
                    .corner_radius(egui::CornerRadius::same(3))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(text).monospace())
                                .extend()
                                .sense(egui::Sense::click()),
                        )
                    });
                let response = row.inner;
                if is_current && follow_selection {
                    response.scroll_to_me(None);
                }
                #[cfg(test)]
                if is_current {
                    selected_rect = Some(response.rect);
                }
                if response.clicked() {
                    clicked_row = Some(index);
                }
                if response.double_clicked() {
                    accept_row = Some(index);
                }
            }

            if let Some(index) = clicked_row {
                app.select_history_search_result(index);
            }
            if let Some(index) = accept_row {
                app.shell.runtime.query_state.history_search_current = Some(index);
                app.accept_history_search();
            }
        });
    #[cfg(test)]
    record_list_scroll(
        ui.ctx(),
        "history-search-results",
        scroll.id,
        scroll.state.offset,
        scroll.inner_rect,
        selected_rect,
    );
    #[cfg(not(test))]
    let _ = scroll;
}

fn render_result_row(
    app: &mut FlistWalkerApp,
    ui: &egui::Ui,
    rect: egui::Rect,
    (row, path): (usize, &Path),
    is_current: bool,
    prefer_relative: bool,
    text_center: f32,
) {
    let is_pinned = app.shell.runtime.pinned_paths.contains(path);
    let kind = app.find_entry_kind(path).or_else(|| {
        let indexing = &app.shell.indexing;
        let build = &indexing.build;
        let hint = if !build.filelist_reload
            && (indexing.in_progress || indexing.pending_finish.is_some())
        {
            build
                .live_score
                .as_ref()
                .and_then(|page| page.display_hint(app, row, path))
                .or_else(|| app.assembly_page_hint(path))
                .or_else(|| {
                    build.entry_kind_cache.hints.get_split(
                        path,
                        build.prefix(),
                        &build.index.entries,
                    )
                })
        } else {
            build
                .entry_kind_cache
                .hints
                .get(path, &app.shell.runtime.all_entries)
        };
        if build.pending_kind_paths.len() < super::index_coordinator::VISIBLE_KIND_BACKLOG
            && (hint.is_some()
                || matches!(build.index.source, crate::indexer::IndexSource::FileList(_)))
        {
            app.queue_kind_resolution(path.to_owned());
        }
        hint
    });
    let display = super::display_path_with_mode(path, &app.shell.runtime.root, prefer_relative);
    let positions = app.highlight_positions_for_path_cached(path, prefer_relative);
    let job = build_result_row_job(
        ui,
        &display,
        positions.as_slice(),
        is_current,
        is_pinned,
        kind,
    );
    let selected_bg = render_theme::selected_fill(ui.visuals().dark_mode);
    if is_current {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(FlistWalkerApp::RESULT_ROW_ROUNDING as u8),
            selected_bg,
        );
    }

    let galley = ui.painter().layout_job(job);
    let ink = super::render::single_line_ink_bounds(&galley);
    let y = super::render::control_text_top(rect, ink, text_center);
    let text_pos = egui::pos2(rect.left() + FlistWalkerApp::RESULT_ROW_H_MARGIN, y);
    ui.painter()
        .galley(text_pos, galley, ui.visuals().text_color());
}

fn build_result_row_job(
    ui: &egui::Ui,
    display: &str,
    positions: &[u16],
    is_current: bool,
    is_pinned: bool,
    kind: Option<EntryKind>,
) -> egui::text::LayoutJob {
    let dark_mode = ui.visuals().dark_mode;
    let marker_current = if is_current { "▶" } else { "·" };
    let marker_pin = if is_pinned { "◆" } else { "·" };
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &format!("{} {} ", marker_current, marker_pin),
        0.0,
        egui::TextFormat {
            color: if is_current {
                render_theme::current_row_marker_color(dark_mode)
            } else {
                ui.visuals().weak_text_color()
            },
            ..Default::default()
        },
    );
    let (kind_label, kind_color) = match kind.map(|k| k.display) {
        Some(display_kind @ EntryDisplayKind::Dir) => (
            "DIR ",
            render_theme::entry_kind_color(display_kind, dark_mode),
        ),
        Some(display_kind @ EntryDisplayKind::File) => (
            "FILE",
            render_theme::entry_kind_color(display_kind, dark_mode),
        ),
        Some(display_kind @ EntryDisplayKind::Link) => (
            "LINK",
            render_theme::entry_kind_color(display_kind, dark_mode),
        ),
        Some(display_kind @ EntryDisplayKind::Other) => (
            "OTHR",
            render_theme::entry_kind_color(display_kind, dark_mode),
        ),
        None => ("....", ui.visuals().weak_text_color()),
    };
    job.append(
        kind_label,
        0.0,
        egui::TextFormat {
            color: kind_color,
            ..Default::default()
        },
    );
    job.append(" ", 0.0, egui::TextFormat::default());

    let normal = ui.visuals().text_color();
    let mut style = egui::TextFormat {
        color: normal,
        ..Default::default()
    };
    let mut start = 0;
    if let Some(&last) = positions.last() {
        let highlight = render_theme::highlight_text_color(dark_mode);
        // Hits are character indices. Only split the UTF-8 text at color changes.
        for (idx, (byte, _)) in display.char_indices().enumerate() {
            let color = if FlistWalkerApp::is_highlighted_position(positions, idx) {
                highlight
            } else {
                normal
            };
            if color != style.color {
                if start < byte {
                    job.append(&display[start..byte], 0.0, style.clone());
                }
                style.color = color;
                start = byte;
            }
            if idx > usize::from(last) {
                break;
            }
        }
    }
    if start < display.len() {
        job.append(&display[start..], 0.0, style);
    }
    job
}

pub(super) fn render_central_panel(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    egui::CentralPanel::default().show(ui, |ui| {
        render_results_and_preview(app, ui);
    });
}

#[cfg(test)]
mod preview_render_tests {
    use super::*;
    use crate::app::tests::text_contrast;
    use crate::runtime_config::ThemeMode;
    use std::fs;

    #[test]
    fn tc_237_filelist_hints_paint_before_visible_rows_are_checked() {
        use crate::app::IndexEntry;
        let root = std::path::PathBuf::from("example");
        let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
        app.shell.indexing.build.index.source =
            crate::indexer::IndexSource::FileList(root.join("FileList.txt"));
        app.shell.indexing.in_progress = true;
        let paths = ["one", "two", "three", "hidden"].map(|name| root.join(name));
        let rows = paths
            .iter()
            .zip([
                EntryDisplayKind::File,
                EntryDisplayKind::Dir,
                EntryDisplayKind::Link,
                EntryDisplayKind::File,
            ])
            .map(|(path, display)| IndexEntry {
                path: path.clone(),
                kind: EntryKind {
                    cached_link_is_dir: None,
                    display,
                    is_dir: None,
                },
                kind_known: false,
            })
            .collect();
        app.queue_index_batch(19, rows);
        app.drain_queued_index_entries(19, 4);
        assert_eq!(app.shell.indexing.build.entry_kind_cache.hints.len(), 4);
        assert!(app.shell.indexing.build.pending_kind_paths.is_empty());
        let draw = |app: &mut FlistWalkerApp| {
            let ctx = egui::Context::default();
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for (i, path) in paths[..3].iter().enumerate() {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(0., 20. + i as f32 * 28.),
                        egui::vec2(280., 26.),
                    );
                    render_result_row(app, ui, rect, (i, path), false, true, rect.center().y);
                }
            });
            out.shapes
                .into_iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = s.shape {
                        Some(t.galley.text().to_owned())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let labels = draw(&mut app);
        for label in ["FILE one", "DIR  two", "LINK three"] {
            assert!(labels.contains(label), "{labels}");
        }
        assert_eq!(app.shell.indexing.build.pending_kind_paths.len(), 3);
        app.set_entry_kind(&paths[0], EntryKind::dir());
        assert!(draw(&mut app).contains("DIR  one"));
    }

    #[test]
    fn result_path_and_markers_fit_the_highlighted_row_across_font_offsets() {
        let root = std::path::PathBuf::from("example");
        let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
        for offset in [-4.0, 4.0] {
            let ctx = egui::Context::default();
            let mut fonts = egui::FontDefinitions::default();
            for font in fonts.font_data.values_mut() {
                std::sync::Arc::make_mut(font).tweak.y_offset = offset;
            }
            ctx.set_fonts(fonts);
            let mut row = egui::Rect::NOTHING;
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                row = egui::Rect::from_min_size(
                    egui::pos2(12.0, 20.0),
                    egui::vec2(240.0, result_row_height(ui)),
                );
                let center = super::super::render::single_line_reference_center_y(
                    ui,
                    egui::TextFormat::default().font_id,
                    "Hg",
                );
                render_result_row(
                    &mut app,
                    ui,
                    row,
                    (0, &root.join("Report.md")),
                    true,
                    true,
                    center,
                );
            });
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text().contains("Report.md") => {
                        Some(text)
                    }
                    _ => None,
                })
                .unwrap();
            let ink = text.visual_bounding_rect();
            assert!(row.contains_rect(ink));
            assert!(
                (ink.center().y - row.center().y).abs() <= 1.5,
                "ink={ink:?}, row={row:?}"
            );
            assert_eq!(text.pos.x, row.left() + FlistWalkerApp::RESULT_ROW_H_MARGIN);
        }
    }

    #[test]
    fn result_row_preserves_unicode_highlight_ranges_and_markers() {
        let long_path = format!("{}日📁", "a".repeat(u16::MAX as usize));
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let dark = ui.visuals().dark_mode;
            let row = |text: &str, hits: &[u16]| {
                build_result_row_job(ui, text, hits, true, true, Some(EntryKind::file()))
            };
            let prefix = row("", &[]);
            assert_eq!(prefix.text, "▶ ◆ FILE ");
            assert_eq!(
                prefix.sections[0].format.color,
                render_theme::current_row_marker_color(dark)
            );
            for (text, hits) in [
                ("", &[0][..]),
                ("日本語.txt", &[]),
                ("日本📁e\u{301}.txt", &[0, 1, 3, 4, 8]),
                ("a📁b", &[1, 9]),
                (long_path.as_str(), &[0, u16::MAX]),
            ] {
                let mut expected = prefix.clone();
                for (i, ch) in text.chars().enumerate() {
                    let color = if hits.iter().any(|&hit| usize::from(hit) == i) {
                        render_theme::highlight_text_color(dark)
                    } else {
                        ui.visuals().text_color()
                    };
                    expected.append(
                        &ch.to_string(),
                        0.0,
                        egui::TextFormat {
                            color,
                            ..Default::default()
                        },
                    );
                }
                assert_eq!(row(text, hits), expected);
            }
        });
    }

    #[test]
    fn result_row_colors_stay_readable_on_normal_and_selected_backgrounds() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            render_theme::apply_theme(&ctx, theme);
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                let dark = ui.visuals().dark_mode;
                assert_eq!(dark, theme == ThemeMode::Dark);
                for current in [false, true] {
                    let background = if current {
                        render_theme::selected_fill(dark)
                    } else {
                        ui.visuals().panel_fill
                    };
                    for kind in [
                        None,
                        Some(EntryKind::dir()),
                        Some(EntryKind::file()),
                        Some(EntryKind::link(false)),
                        Some(EntryKind::other()),
                    ] {
                        let job =
                            build_result_row_job(ui, "alpha.txt", &[0, 1, 2, 3, 4], current, true, kind);
                        for (index, section) in job.sections.iter().enumerate() {
                            let foreground = section.format.color;
                            // Dark mode retains egui's default normal and weak text.
                            let uses_default = match index {
                                0 => !current,       // weak markers
                                1 => kind.is_none(), // unresolved kind
                                _ => foreground == ui.visuals().text_color(),
                            };
                            let range = section.byte_range.start.0..section.byte_range.end.0;
                            let text = &job.text[range];
                            if text.trim().is_empty() || (dark && uses_default) {
                                continue;
                            }
                            let ratio = text_contrast(foreground, background);
                            assert!(
                                ratio >= 4.5,
                                "{theme:?} current={current} kind={kind:?} text={text:?} contrast={ratio:.2}"
                            );
                        }
                    }
                }
            });
        }
    }

    #[test]
    fn light_preview_text_stays_readable_on_the_preview_background() {
        use SyntaxTokenKind::*;
        let ctx = egui::Context::default();
        render_theme::apply_theme(&ctx, ThemeMode::Light);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let visuals = ui.visuals();
            assert!(!visuals.dark_mode);
            let background = visuals.extreme_bg_color;
            let tokens = [
                Keyword,
                String,
                Comment,
                Number,
                Heading,
                Tag,
                Attribute,
                Preprocessor,
                Delimiter,
            ];
            for token in tokens.into_iter().chain((0..8).map(Column)) {
                let ratio = text_contrast(preview_token_color(token, false), background);
                assert!(ratio >= 4.5, "preview {token:?} contrast={ratio:.2}");
            }
            for color in [visuals.text_color(), visuals.weak_text_color()] {
                let ratio = text_contrast(color, background);
                assert!(ratio >= 4.5, "preview text {color:?} contrast={ratio:.2}");
            }
        });
    }

    #[test]
    fn delimited_column_colors_are_distinct_and_cycle_in_both_themes() {
        for dark in [false, true] {
            let colors = (0..8)
                .map(|column| preview_token_color(SyntaxTokenKind::Column(column), dark))
                .collect::<Vec<_>>();
            for (index, color) in colors.iter().enumerate() {
                assert!(!colors[..index].contains(color), "theme dark={dark}");
                assert_ne!(
                    *color,
                    preview_token_color(SyntaxTokenKind::Delimiter, dark),
                    "theme dark={dark}"
                );
                assert_eq!(
                    *color,
                    preview_token_color(SyntaxTokenKind::Column(index as u8 + 8), dark),
                    "theme dark={dark}"
                );
            }
        }
    }

    #[test]
    fn light_preview_footer_keeps_disabled_button_labels_readable() {
        let root = crate::app::tests::test_root("light-preview-footer-contrast");
        fs::create_dir_all(&root).expect("fixture root");
        let path = root.join("plain.txt");
        fs::write(&path, "one line\n").expect("fixture");
        let document = PagedTextPreview::initial(&path, &|| false).expect("preview");
        fs::remove_dir_all(root).expect("cleanup fixture");
        let ctx = egui::Context::default();
        render_theme::apply_theme(&ctx, ThemeMode::Light);
        let background = ctx.style_of(egui::Theme::Light).visuals.extreme_bg_color;

        begin_preview_control_probe();
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 480.0),
                )),
                ..Default::default()
            },
            |ui| {
                render_paged_preview(ui, &document, &mut PagedPreviewView::default());
            },
        );
        let controls = take_preview_control_probe();
        assert_eq!(controls.len(), 3);

        for (control, (label, enabled)) in controls.iter().zip([
            ("Color: on", false),
            ("Load more", false),
            ("Reload preview", true),
        ]) {
            assert_eq!(control.enabled, enabled, "{label}");
            let frame = output
                .shapes
                .iter()
                .find_map(|paint| match &paint.shape {
                    egui::Shape::Rect(rect) if rect.rect == control.rect => Some(rect),
                    _ => None,
                })
                .expect("button frame");
            let fill = background.blend(frame.fill);
            let ink = output
                .shapes
                .iter()
                .find_map(|paint| match &paint.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(text.fallback_color)
                    }
                    _ => None,
                })
                .expect("button label");
            let ratio = text_contrast(ink, fill);
            assert!(ratio >= 4.5, "{label} contrast={ratio:.2}");
            let fill_ratio = text_contrast(fill, background);
            if enabled {
                assert!(fill_ratio >= 1.3, "{label} fill contrast={fill_ratio:.2}");
            } else {
                assert!(fill_ratio <= 1.1, "{label} fill contrast={fill_ratio:.2}");
                assert!(!frame.stroke.is_empty(), "{label} needs a visible outline");
                assert!((1.3..2.0).contains(&text_contrast(frame.stroke.color, background)));
            }
        }
    }

    #[test]
    fn tc_219_scrolling_equal_width_preview_rows_keeps_widget_identity() {
        let path = crate::app::tests::test_root("preview-row-ids").with_extension("txt");
        fs::write(&path, "same width\n".repeat(100)).unwrap();
        let document = PagedTextPreview::initial(&path, &|| false).unwrap();
        fs::remove_file(path).unwrap();
        let ctx = egui::Context::default();
        let mut view = PagedPreviewView::default();
        let mut frame = |delta: f32| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 480.0),
                    )),
                    events: vec![egui::Event::PointerMoved(egui::pos2(80., 230.))],
                    ..Default::default()
                },
                |ui| {
                    let stride = preview_paged_row_height(ui) + ui.spacing().item_spacing.y;
                    // Match a display with a whole-point row stride so the rects coincide exactly.
                    ui.spacing_mut().item_spacing.y += stride.ceil() - stride;
                    ui.input_mut(|input| input.smooth_scroll_delta.y = -delta * stride.ceil());
                    render_paged_preview(ui, &document, &mut view);
                },
            )
        };
        let line_top = |out: &egui::FullOutput, n: usize| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == format!("{n:>5}") => Some(t.pos.y),
                    _ => None,
                })
                .expect("visible line number")
        };
        frame(0.);
        let top = line_top(&frame(0.), 1);
        for (delta, first) in [(1., 2), (30., 32), (-31., 1)] {
            frame(delta);
            let out = frame(0.);
            assert_eq!(line_top(&out, first), top);
            // egui's debug ID diagnostic emits an unclipped red outline for each warning.
            let warnings: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if s.clip_rect == egui::Rect::EVERYTHING
                            && r.stroke == egui::Stroke::new(2., egui::Color32::RED) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            assert!(warnings.is_empty(), "line {first}: {warnings:?}");
        }
    }

    #[test]
    fn paged_preview_renders_only_visible_rows() {
        let path = std::env::temp_dir().join(format!(
            "flistwalker-preview-rows-{}.rs",
            std::process::id()
        ));
        let source = "fn row() {}\n".repeat(5_000);
        fs::write(&path, source).expect("write fixture");
        let mut document = PagedTextPreview::initial(&path, &|| false).expect("first page");
        while document.state() == PreviewPageState::More {
            document = document.read_more(&path, &|| false).expect("more page");
        }
        assert_eq!(document.line_count(), 5_000);
        let ctx = egui::Context::default();
        let mut rendered = 0;
        for _ in 0..2 {
            PREVIEW_RENDER_ROWS.with(|count| *count.borrow_mut() = Some(0));
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let mut view = PagedPreviewView::default();
                    view.display_generation = 1;
                    render_paged_preview(ui, &document, &mut view);
                },
            );
            rendered = PREVIEW_RENDER_ROWS.with(|count| count.borrow_mut().take().unwrap_or(0));
        }
        assert!(
            rendered > 0 && rendered < 100,
            "rendered {rendered} of 5,000 lines"
        );
        fs::remove_file(path).expect("cleanup fixture");
    }
}

#[cfg(test)]
#[test]
fn tc_237_visible_text_only_rows_queue_live_kind_checks() {
    let root = std::path::PathBuf::from("untyped");
    let path = root.join("item");
    let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
    app.shell.indexing.build.index.source =
        crate::indexer::IndexSource::FileList(root.join("FileList.txt"));
    let _ = egui::Context::default().run_ui(Default::default(), |ui| {
        let rect = ui.max_rect();
        render_result_row(&mut app, ui, rect, (0, &path), false, true, rect.center().y);
    });
    assert!(app.shell.indexing.build.pending_kind_paths.contains(&path));
}

#[cfg(test)]
#[test]
fn tc_229_filelist_row_checks_follow_the_visible_tab() {
    use crate::app::tab_state::TabResourceState;
    use crate::app::tests::{
        bounded_request_channel, reset_index_request_state_for_test, test_root,
        test_settings_scope, IndexSource, KindResolveResponse, TabResourceLifecycle,
    };

    let scope = test_settings_scope("filelist-row-switch");
    let root = test_root("filelist-row-switch");
    let mut app = scope.app(root.clone(), 50, String::new());
    app.shell.ui.show_preview = false;
    reset_index_request_state_for_test(&mut app);
    app.shell
        .indexing
        .set_resource_state_for_test(TabResourceState::new(TabResourceLifecycle::Ready, true));
    app.create_new_tab();
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.switch_to_tab_index(1);
    let owner = app.current_tab_id().unwrap();
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    let (tx, requests) = bounded_request_channel(1);
    app.shell.worker_bus.kind.tx = tx;
    let (responses, rx) = std::sync::mpsc::channel();
    app.shell.worker_bus.kind.rx = rx;
    let paths = (0..33)
        .map(|i| root.join(format!("row-{i}")))
        .collect::<Vec<_>>();
    let paint = |app: &mut FlistWalkerApp, rows: &[std::path::PathBuf]| {
        let _ = egui::Context::default().run_ui(Default::default(), |ui| {
            let rect = ui.max_rect();
            for (i, path) in rows.iter().enumerate() {
                render_result_row(app, ui, rect, (i, path), false, true, rect.center().y);
            }
        });
    };

    // A -> B -> C -> A between painting B and the next worker pump.
    paint(&mut app, &paths);
    assert_eq!(app.shell.indexing.build.pending_kind_paths.len(), 33);
    app.switch_to_tab_index(2);
    app.switch_to_tab_index(0);
    let hidden = &app.shell.tabs.get(1).unwrap().index_state;
    assert_eq!(hidden.build.pending_kind_paths.len(), 0);
    assert!(hidden.build.pending_kind_paths_set.is_empty());
    assert!(!hidden.kind_resolution_in_progress);
    assert!(requests.try_recv().is_err());

    // Returning redraws only the current viewport. A full channel leaves
    // the second row pending until the tab is hidden again.
    app.switch_to_tab_index(1);
    paint(&mut app, &paths[7..9]);
    app.pump_kind_resolution_requests();
    assert_eq!(app.shell.indexing.build.pending_kind_paths.len(), 1);
    app.switch_to_tab_index(0);
    let accepted = requests.try_recv().unwrap();
    assert_eq!((accepted.tab_id, &accepted.path), (owner, &paths[7]));
    let hidden = &app.shell.tabs.get(1).unwrap().index_state;
    assert!(hidden.build.pending_kind_paths.is_empty());
    assert!(hidden.build.in_flight_kind_paths.contains(&accepted.path));
    assert!(hidden.kind_resolution_in_progress);
    responses
        .send(KindResolveResponse {
            tab_id: owner,
            epoch: accepted.epoch,
            path: accepted.path,
            kind: Some(EntryKind::file()),
        })
        .unwrap();
    app.poll_kind_response();
    assert!(
        !app.shell
            .tabs
            .get(1)
            .unwrap()
            .index_state
            .kind_resolution_in_progress
    );
    assert!(app.find_entry_kind(&paths[7]).is_none());
    app.switch_to_tab_index(1);
    assert_eq!(app.find_entry_kind(&paths[7]), Some(EntryKind::file()));
    paint(&mut app, &paths[7..9]);
    app.pump_kind_resolution_requests();
    assert_eq!(requests.try_recv().unwrap().path, paths[8]);
}

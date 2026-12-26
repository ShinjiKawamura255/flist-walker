#![allow(deprecated)]

use super::{
    render::{
        action_menu_style, baseline_button, baseline_control, ink_centered_button,
        single_line_ink_bounds, RenderCommand, RenderTabBarCommand,
    },
    render_theme, FlistWalkerApp, TabAccentColor, TabAccentPalette, TabDragState,
};
use eframe::egui;

const TAB_CLOSE_WIDTH: f32 = 22.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TabCloseButtonVisuals {
    pub(super) fill: egui::Color32,
    pub(super) stroke: egui::Stroke,
    pub(super) text: egui::Color32,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct TabBarRenderProbe {
    pub add: egui::Rect,
    pub settings: egui::Rect,
    pub last_tab: Option<egui::Rect>,
    pub active: Option<egui::Rect>,
    pub viewport: egui::Rect,
}

// egui may deliver the entire gesture before a widget observes drag_started.
// Bind one primary gesture to the visible title and keep the actual release
// position, even when a later hover lands elsewhere in the same frame.
#[derive(Default)]
struct TabPointer {
    press: Option<egui::Pos2>,
    position: Option<egui::Pos2>,
    down: bool,
}

impl TabPointer {
    fn read(ui: &egui::Ui) -> Self {
        if !ui.is_enabled()
            || egui::Popup::is_any_open(ui.ctx())
            || !ui.memory(|m| m.allows_interaction(ui.layer_id()))
        {
            return Self::default();
        }
        ui.input(|i| {
            if !i.focused {
                return Self::default();
            }
            let mut pointer = Self::default();
            for e in &i.events {
                match e {
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pos,
                        pressed: true,
                        ..
                    } if pointer.press.is_none() && pointer.position.is_none() => {
                        pointer.press = Some(*pos)
                    }
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pos,
                        pressed: false,
                        ..
                    } if pointer.position.is_none() => pointer.position = Some(*pos),
                    egui::Event::PointerButton { .. } | egui::Event::WindowFocused(false) => {
                        return Self::default()
                    }
                    _ => {}
                }
            }
            pointer.down = i.pointer.primary_down();
            if pointer.down {
                pointer.position = i.pointer.interact_pos();
            }
            pointer
        })
    }

    fn title_press(&self, title: &egui::Response) -> Option<egui::Pos2> {
        self.press.filter(|&pos| {
            title.enabled()
                && title.interact_rect.contains(pos)
                // egui's down-on flag uses the last pointer position of the
                // frame, which can already be over a different tab.
                && title.ctx.layer_id_at(pos) == Some(title.layer_id)
        })
    }
}

pub(super) fn render_tab_bar(app: &mut FlistWalkerApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        #[cfg(test)]
        let mut active_rect = None;
        let mut last_tab_rect = None;
        #[cfg(test)]
        let mut add_rect = egui::Rect::NOTHING;
        let mut create_tab = false;
        let mut switch_to: Option<usize> = None;
        let mut rename = None;
        let mut close_tab: Option<usize> = None;
        let mut reorder_tab: Option<(usize, usize)> = None;
        // A tab shortcut can mutate indices now or when queued edits commit.
        // Never apply this frame's pointer sequence to the replacement tab.
        let pointer = if app
            .shell
            .ui
            .activation
            .as_ref()
            .is_some_and(|frame| frame.blocked)
        {
            TabPointer::default()
        } else {
            TabPointer::read(ui)
        };
        let mut drag_state = app
            .shell
            .ui
            .tab_drag_state
            .take()
            .filter(|_| pointer.press.is_none());
        let control_size = ui.spacing().interact_size.y;
        // Reserve the taller sibling before laying out the title. A horizontal
        // row that grows when × is added would leave the earlier title higher.
        let tab_control_height = control_size
            .max(TAB_CLOSE_WIDTH)
            .max(ui.text_style_height(&egui::TextStyle::Button));
        let tab_width =
            (ui.available_width() - control_size - ui.spacing().item_spacing.x).max(0.0);
        let follow_active = super::render_panels::selection_scroll_requested(
            ui,
            "tab-bar",
            egui::Id::new(app.current_tab_id()),
        );
        let tabs = ui.allocate_ui_with_layout(
            egui::vec2(tab_width, control_size + 12.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_max_width(tab_width);
                egui::ScrollArea::horizontal()
                    .id_salt("tab-bar-scroll")
                    .animated(false)
                    .max_width(tab_width)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let mut tab_rects: Vec<egui::Rect> =
                                Vec::with_capacity(app.shell.tabs.len());
                            for i in 0..app.shell.tabs.len() {
                                let is_drag_source = drag_state
                                    .is_some_and(|state| state.dragging && state.source_index == i);
                                let is_drop_target = drag_state
                                    .is_some_and(|state| state.dragging && state.hover_index == i);
                                let is_active = app.shell.tabs.active_tab_index() == i;
                                let protected =
                                    app.shell.tabs.get(i).is_some_and(|tab| tab.protected);
                                let tab_accent: Option<TabAccentColor> =
                                    app.shell.tabs.get(i).and_then(|tab| tab.tab_accent);
                                let accent_palette =
                                    tab_accent.map(|accent| accent.palette(ui.visuals().dark_mode));
                                let active_fill =
                                    render_theme::default_active_tab_fill(ui.visuals().dark_mode);
                                let drag_fill = ui.visuals().selection.bg_fill.gamma_multiply(0.35);
                                let drop_fill = ui.visuals().selection.bg_fill.gamma_multiply(0.18);
                                let frame_fill = if is_drag_source {
                                    drag_fill
                                } else if is_drop_target {
                                    drop_fill
                                } else if is_active {
                                    accent_palette
                                        .map(|palette| palette.background)
                                        .unwrap_or(active_fill)
                                } else {
                                    egui::Color32::TRANSPARENT
                                };
                                let frame_stroke = if is_drag_source || is_drop_target {
                                    ui.visuals().selection.stroke
                                } else if let Some(palette) = accent_palette {
                                    egui::Stroke::new(
                                        if is_active {
                                            FlistWalkerApp::TAB_ACTIVE_BORDER_WIDTH
                                        } else {
                                            FlistWalkerApp::TAB_INACTIVE_BORDER_WIDTH
                                        },
                                        palette.border.gamma_multiply(if is_active {
                                            1.0
                                        } else {
                                            0.72
                                        }),
                                    )
                                } else {
                                    let palette =
                                        TabAccentPalette::clear_outline(ui.visuals().dark_mode);
                                    egui::Stroke::new(
                                        if is_active {
                                            FlistWalkerApp::TAB_ACTIVE_BORDER_WIDTH
                                        } else {
                                            FlistWalkerApp::TAB_INACTIVE_BORDER_WIDTH
                                        },
                                        palette.border.gamma_multiply(if is_active {
                                            1.0
                                        } else {
                                            0.82
                                        }),
                                    )
                                };
                                let tab_response = egui::Frame::NONE
                                    .fill(frame_fill)
                                    .stroke(frame_stroke)
                                    .corner_radius(egui::CornerRadius::same(
                                        FlistWalkerApp::TAB_ROUNDING as u8,
                                    ))
                                    .inner_margin(egui::Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        let title = app
                                            .shell
                                            .tabs
                                            .get(i)
                                            .map(|tab| app.tab_title(tab, i))
                                            .unwrap_or_else(|| format!("Tab {}", i + 1));
                                        let title = super::render::single_line_display_text(&title);
                                        let title_response = ui.add(ink_centered_button(
                                            egui::Button::new(
                                                egui::RichText::new(title.as_ref()).strong().color(
                                                    if let Some(palette) = accent_palette {
                                                        if is_active {
                                                            palette.foreground
                                                        } else {
                                                            palette.foreground.gamma_multiply(0.92)
                                                        }
                                                    } else if is_active {
                                                        ui.visuals().strong_text_color()
                                                    } else {
                                                        ui.visuals()
                                                            .text_color()
                                                            .gamma_multiply(0.78)
                                                    },
                                                ),
                                            )
                                            .frame(false)
                                            .min_size(egui::vec2(0.0, tab_control_height))
                                            .sense(egui::Sense::click_and_drag()),
                                        ));
                                        let title_response = title_response.on_hover_ui(|ui| {
                                            if let Some(tab) = app.shell.tabs.get(i) {
                                                ui.label(
                                                    crate::ui_model::normalize_path_for_display(
                                                        &tab.root,
                                                    ),
                                                );
                                            }
                                            ui.weak("Double-click to rename");
                                        });
                                        let close_response = if protected {
                                            render_tab_lock(
                                                ui,
                                                tab_control_height,
                                                accent_palette,
                                                is_active,
                                            )
                                            .on_hover_text(
                                                "Protected. Right-click the tab to unprotect it.",
                                            )
                                        } else {
                                            render_tab_close_button(
                                                ui,
                                                tab_control_height,
                                                app.shell.tabs.len() > 1,
                                                is_active,
                                                accent_palette,
                                            )
                                            .on_hover_text("Close tab")
                                        };

                                        if let Some(press_pos) =
                                            pointer.title_press(&title_response)
                                        {
                                            drag_state = Some(TabDragState {
                                                source_index: i,
                                                hover_index: i,
                                                press_pos,
                                                dragging: false,
                                            });
                                        }
                                        if title_response.clicked_by(egui::PointerButton::Middle) {
                                            close_tab = Some(i);
                                        } else if title_response.double_clicked()
                                            && is_active
                                            && pointer.position.is_some()
                                        {
                                            rename = app.current_tab_id();
                                        } else if title_response.clicked() {
                                            switch_to = Some(i);
                                        }
                                        if close_response.clicked() {
                                            close_tab = Some(i);
                                        }

                                        title_response.union(close_response)
                                    });
                                if is_active && follow_active && i + 1 < app.shell.tabs.len() {
                                    tab_response.response.scroll_to_me(None);
                                }
                                #[cfg(test)]
                                if is_active {
                                    active_rect = Some(tab_response.response.rect);
                                }
                                last_tab_rect = Some(tab_response.response.rect);
                                let tab_interaction = tab_response.inner;
                                paint_tab_accent_decoration(
                                    ui,
                                    tab_response.response.rect,
                                    accent_palette,
                                    is_active,
                                    is_drag_source,
                                    is_drop_target,
                                );
                                if let Some(tab) = app.shell.tabs.get(i) {
                                    let tab_id = tab.id;
                                    egui::Popup::context_menu(&tab_interaction)
                                        .id(ui.make_persistent_id(("tab-menu", tab_id)))
                                        .style(action_menu_style)
                                        .show(|ui| {
                                            render_tab_accent_menu(
                                                app, ui, tab_id, protected, tab_accent,
                                            )
                                        });
                                }
                                tab_rects
                                    .push(tab_response.response.rect.intersect(ui.clip_rect()));
                            }
                            // Keep add attached to the last tab, including when the strip scrolls.
                            let new_tab_response = ui
                                .add_sized(
                                    [control_size, control_size],
                                    ink_centered_button(egui::Button::new("+")),
                                )
                                .on_hover_text(format!(
                                    "New tab ({}+T)",
                                    FlistWalkerApp::primary_shortcut_label()
                                ));
                            create_tab = new_tab_response.clicked();
                            #[cfg(test)]
                            {
                                add_rect = new_tab_response.rect;
                            }
                            // ScrollArea rounds the content origin to pixels. Keep one
                            // physical pixel after the button so that rounding cannot clip it.
                            ui.add_space(ui.pixels_per_point().recip());
                            if follow_active
                                && app.shell.tabs.active_tab_index() + 1 == app.shell.tabs.len()
                            {
                                ui.scroll_to_rect(
                                    last_tab_rect
                                        .unwrap_or(new_tab_response.rect)
                                        .union(new_tab_response.rect),
                                    None,
                                );
                            }
                            if let Some(mut state) = drag_state {
                                if let Some((from_index, to_index)) = update_tab_drag_state(
                                    app,
                                    &mut state,
                                    &tab_rects,
                                    pointer.position,
                                    pointer.down,
                                ) {
                                    reorder_tab = Some((from_index, to_index));
                                }

                                if state.dragging {
                                    if let Some(target_rect) = tab_rects.get(state.hover_index) {
                                        let indicator_x = target_rect.left();
                                        let indicator_top = target_rect.top() - 3.0;
                                        let indicator_bottom = target_rect.bottom() + 3.0;
                                        let stroke = egui::Stroke::new(
                                            3.0_f32,
                                            ui.visuals().selection.stroke.color,
                                        );
                                        ui.painter().line_segment(
                                            [
                                                egui::pos2(indicator_x, indicator_top),
                                                egui::pos2(indicator_x, indicator_bottom),
                                            ],
                                            stroke,
                                        );
                                        ui.painter().circle_filled(
                                            egui::pos2(indicator_x, indicator_top),
                                            4.0,
                                            ui.visuals().selection.stroke.color,
                                        );
                                        ui.output_mut(|o| {
                                            o.cursor_icon = egui::CursorIcon::Grabbing
                                        });
                                    }
                                }
                            }
                        });
                    })
            },
        );
        #[cfg(not(test))]
        let _ = tabs;
        if create_tab {
            app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::CreateNewTab));
            return;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let row_height = ui.spacing().interact_size.y;
            let opening = app.shell.worker_bus.config_settings.in_progress();
            let settings_response = ui
                .add_enabled_ui(!opening, |ui| {
                    ui.add_sized(
                        [row_height, row_height],
                        ink_centered_button(egui::Button::new(if opening { "..." } else { "⚙" })),
                    )
                })
                .inner
                .on_hover_text("Open settings")
                .on_disabled_hover_text("Loading or saving settings...");
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("tab-bar-probe"),
                    TabBarRenderProbe {
                        add: add_rect,
                        settings: settings_response.rect,
                        last_tab: last_tab_rect,
                        active: active_rect,
                        viewport: tabs.inner.inner_rect,
                    },
                )
            });
            if settings_response.clicked() {
                app.queue_render_command(RenderCommand::OpenSettingsDialog);
            }
        });
        if let Some(index) = close_tab {
            app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::CloseTab(index)));
            return;
        }
        if let Some((from_index, to_index)) = reorder_tab {
            app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::MoveTab {
                from_index,
                to_index,
            }));
            return;
        }
        if let Some(id) = rename {
            app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::RenameTab(id)));
        } else if let Some(idx) = switch_to {
            app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::SwitchToTab(idx)));
        }
    });
}

pub(super) struct TabRename {
    tab_id: u64,
    draft: String,
    select_all: bool,
    composing: bool,
}

impl FlistWalkerApp {
    pub(super) fn start_tab_rename(&mut self, tab_id: u64) {
        let index = self.shell.tabs.active_tab_index();
        let Some(tab) = self.shell.tabs.get(index).filter(|tab| tab.id == tab_id) else {
            return;
        };
        self.shell.ui.tab_rename = Some(TabRename {
            tab_id,
            draft: self.tab_title(tab, index),
            select_all: true,
            composing: false,
        });
    }

    pub(super) fn render_tab_rename(&mut self, ctx: &egui::Context) {
        let Some(mut edit) = self.shell.ui.tab_rename.take() else {
            return;
        };
        if self.current_tab_id() != Some(edit.tab_id) {
            return;
        }
        self.clear_focus_query_request();
        let field = egui::Id::new("rename-tab-title");
        // The IME may commit and send Enter in the same frame.
        let ime = edit.composing || self.query_composing(ctx);
        ctx.input(|i| {
            for event in &i.events {
                match event {
                    egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                        edit.composing = !text.is_empty();
                    }
                    egui::Event::Ime(_) | egui::Event::WindowFocused(false) => {
                        edit.composing = false
                    }
                    _ => {}
                }
            }
        });
        let mut cancel = self.consume_gui_cancel(ctx) && !ime;
        let mut save = ctx.memory(|m| m.has_focus(field)) && self.consume_gui_accept(ctx) && !ime;
        egui::Modal::new(egui::Id::new("rename-tab")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 48.).clamp(160., 320.));
            ui.heading("Rename tab");
            let output = Self::emacs_singleline_text_edit(
                ui,
                &mut edit.draft,
                &mut self.shell.runtime.query_state.kill_buffer,
                self.shell.runtime.emacs_keybindings_enabled,
                ime,
                super::render::EmacsSinglelineOptions::new(Some(field), f32::INFINITY, None),
            );
            if edit.select_all {
                let mut state = egui::text_edit::TextEditState::default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(edit.draft.chars().count()),
                    )));
                state.store(ctx, field);
                output.response.request_focus();
                edit.select_all = !output.response.enabled();
            }
            ui.label("Leave blank to use the folder name.");
            ui.horizontal(|ui| {
                save |= ui
                    .add_enabled(!ime, super::render::action_button("Save"))
                    .clicked();
                cancel |= ui.add(super::render::action_button("Cancel")).clicked();
            });
        });
        // No editor input should reach the query on the closing frame.
        ctx.input_mut(|i| {
            i.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Cut
                        | egui::Event::Copy
                        | egui::Event::Ime(_)
                )
            })
        });
        if cancel || save {
            self.queue_render_command(RenderCommand::FinishTabRename {
                tab_id: edit.tab_id,
                draft: (!cancel).then_some(edit.draft),
            });
        } else {
            self.shell.ui.tab_rename = Some(edit);
        }
    }
}

pub(super) fn tab_close_button_visuals(
    dark_mode: bool,
    enabled: bool,
    hovered: bool,
    is_active: bool,
    accent_palette: Option<TabAccentPalette>,
    fallback_text: egui::Color32,
) -> TabCloseButtonVisuals {
    let base_text = accent_palette
        .map(|palette| {
            if dark_mode && !is_active {
                palette.border
            } else {
                palette.foreground
            }
        })
        .unwrap_or(fallback_text);
    if !enabled {
        return TabCloseButtonVisuals {
            fill: egui::Color32::TRANSPARENT,
            stroke: egui::Stroke::NONE,
            text: base_text.gamma_multiply(0.36),
        };
    }
    if hovered {
        let palette = accent_palette.unwrap_or_else(|| TabAccentPalette::clear_outline(dark_mode));
        let fill = if accent_palette.is_some() {
            palette
                .background
                .gamma_multiply(if dark_mode { 1.35 } else { 0.98 })
        } else {
            palette
                .background
                .gamma_multiply(if dark_mode { 1.12 } else { 1.0 })
        };
        let stroke_color = if accent_palette.is_some() {
            palette
                .border
                .gamma_multiply(if is_active { 1.0 } else { 0.86 })
        } else {
            palette.border.gamma_multiply(0.82)
        };
        return TabCloseButtonVisuals {
            fill,
            stroke: egui::Stroke::new(0.65_f32, stroke_color),
            text: palette.foreground,
        };
    }
    TabCloseButtonVisuals {
        fill: egui::Color32::TRANSPARENT,
        stroke: egui::Stroke::NONE,
        text: base_text,
    }
}

fn render_tab_lock(
    ui: &mut egui::Ui,
    height: f32,
    accent: Option<TabAccentPalette>,
    active: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(TAB_CLOSE_WIDTH, height), egui::Sense::hover());
    let color = tab_close_button_visuals(
        ui.visuals().dark_mode,
        true,
        false,
        active,
        accent,
        ui.visuals().text_color(),
    )
    .text;
    paint_tab_lock(ui, rect.center(), color, false);
    response
}

fn paint_tab_lock(ui: &egui::Ui, center: egui::Pos2, color: egui::Color32, open: bool) {
    let at = |x, y| center + egui::vec2(x, y);
    let mut shackle = vec![at(-3.5, 0.0)];
    for step in 0..=10 {
        let angle = std::f32::consts::PI * step as f32 / 10.0;
        shackle.push(at(-3.5 * angle.cos(), -3.0 - 3.5 * angle.sin()));
    }
    if !open {
        shackle.push(at(3.5, 0.0));
    }
    ui.painter()
        .add(egui::Shape::line(shackle, egui::Stroke::new(1.6, color)));
    ui.painter().rect_filled(
        egui::Rect::from_center_size(at(0., 3.5), egui::vec2(11., 7.)),
        1.5,
        color,
    );
}

fn render_tab_close_button(
    ui: &mut egui::Ui,
    height: f32,
    enabled: bool,
    is_active: bool,
    accent_palette: Option<TabAccentPalette>,
) -> egui::Response {
    let size = egui::vec2(TAB_CLOSE_WIDTH, height);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hovered = response.hovered();
    let visuals = tab_close_button_visuals(
        ui.visuals().dark_mode,
        enabled,
        hovered,
        is_active,
        accent_palette,
        ui.visuals().text_color(),
    );

    if hovered && enabled {
        ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
    }
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius::same(FlistWalkerApp::TAB_ROUNDING as u8),
        visuals.fill,
    );
    ui.painter().rect_stroke(
        rect,
        egui::CornerRadius::same(FlistWalkerApp::TAB_ROUNDING as u8),
        visuals.stroke,
        egui::StrokeKind::Inside,
    );
    let galley = ui.painter().layout_no_wrap(
        "×".to_owned(),
        egui::TextStyle::Button.resolve(ui.style()),
        visuals.text,
    );
    let origin = rect.center() - single_line_ink_bounds(&galley).center().to_vec2();
    ui.painter().galley(origin, galley, visuals.text);

    response
}

pub(super) fn paint_tab_accent_decoration(
    ui: &egui::Ui,
    rect: egui::Rect,
    accent_palette: Option<TabAccentPalette>,
    is_active: bool,
    is_drag_source: bool,
    is_drop_target: bool,
) {
    if is_drag_source || is_drop_target {
        return;
    }
    let Some(palette) = accent_palette else {
        return;
    };
    if is_active {
        return;
    }

    let glow_rect = egui::Rect::from_min_max(
        egui::pos2(
            rect.left() + 2.0,
            rect.bottom() - FlistWalkerApp::TAB_ACCENT_GLOW_HEIGHT,
        ),
        egui::pos2(rect.right() - 2.0, rect.bottom() - 1.0),
    );
    let line_rect = egui::Rect::from_min_max(
        egui::pos2(
            rect.left() + 4.0,
            rect.bottom() - FlistWalkerApp::TAB_ACCENT_LINE_HEIGHT - 1.0,
        ),
        egui::pos2(rect.right() - 4.0, rect.bottom() - 1.0),
    );
    ui.painter().rect_filled(
        glow_rect,
        egui::CornerRadius::same(FlistWalkerApp::TAB_ACCENT_LINE_HEIGHT as u8),
        palette
            .background
            .gamma_multiply(if ui.visuals().dark_mode { 0.72 } else { 0.62 }),
    );
    ui.painter().rect_filled(
        line_rect,
        egui::CornerRadius::same(FlistWalkerApp::TAB_ACCENT_LINE_HEIGHT as u8),
        palette.border,
    );
}

fn render_tab_accent_menu(
    app: &mut FlistWalkerApp,
    ui: &mut egui::Ui,
    tab_id: u64,
    protected: bool,
    current_accent: Option<TabAccentColor>,
) {
    let mut choices = [None; 9];
    choices[..8].copy_from_slice(&TabAccentColor::ALL.map(Some));
    let caption = |color: Option<TabAccentColor>| color.map_or("No color", TabAccentColor::label);
    let font = egui::TextStyle::Button.resolve(ui.style());
    // Reserve the check mark for the widest caption even when it is not selected.
    let widest = choices
        .iter()
        .map(|&color| {
            ui.painter()
                .layout_no_wrap(
                    caption(color).into(),
                    font.clone(),
                    egui::Color32::PLACEHOLDER,
                )
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    let cell = egui::vec2((widest.ceil() + 36.).max(90.), (font.size + 14.).max(32.));
    ui.spacing_mut().item_spacing = egui::vec2(6., 6.);
    let width = 3. * cell.x + 2. * ui.spacing().item_spacing.x;
    ui.set_width(width);
    let label = if protected {
        "Unprotect tab"
    } else {
        "Protect tab"
    };
    let icon_id = ui.id().with("lock");
    let protection = ui.add_sized([width, cell.y], |ui: &mut egui::Ui| {
        baseline_control(ui, |ui| {
            let out =
                egui::Button::new((egui::Atom::custom(icon_id, egui::Vec2::splat(16.)), label))
                    .gap(8.)
                    .atom_ui(ui);
            if let Some(icon) = out.rect(icon_id) {
                paint_tab_lock(
                    ui,
                    egui::pos2(icon.center().x, out.response.rect.center().y),
                    ui.style().interact(&out.response).text_color(),
                    protected,
                );
            }
            out.response
        })
    });
    if protection
        .on_hover_text(
            "Enable Restore previous tabs in Settings to keep protected tabs after restart.",
        )
        .clicked()
    {
        app.queue_render_command(RenderCommand::TabBar(
            RenderTabBarCommand::SetTabProtection {
                tab_id,
                protected: !protected,
            },
        ));
        ui.close();
        return;
    }
    ui.separator();
    ui.strong("Tab Color");
    let dark = ui.visuals().dark_mode;
    for row in choices.chunks(3) {
        ui.horizontal(|ui| {
            for &accent in row {
                let palette = accent.map_or_else(
                    || TabAccentPalette::clear_outline(dark),
                    |c| c.palette(dark),
                );
                let selected = current_accent == accent;
                let stroke = if selected {
                    egui::Stroke::new(2., palette.foreground)
                } else {
                    egui::Stroke::new(1., palette.border)
                };
                let label = egui::RichText::new(caption(accent)).color(palette.foreground);
                let button = egui::Button::new(label)
                    .selected(selected)
                    .fill(palette.background)
                    .stroke(stroke)
                    .corner_radius(egui::CornerRadius::same(6));
                let response = ui.add_sized(cell, baseline_button(button));
                if selected {
                    let pos = response.rect.left_center() + egui::vec2(11., 0.);
                    ui.painter().add(egui::Shape::line(
                        vec![
                            pos + egui::vec2(-4., 0.),
                            pos + egui::vec2(-1., 3.),
                            pos + egui::vec2(5., -3.),
                        ],
                        egui::Stroke::new(1.8, palette.foreground),
                    ));
                }
                if response.hovered() || response.has_focus() {
                    ui.painter().rect_stroke(
                        response.rect.expand(2.),
                        7.,
                        ui.visuals().selection.stroke,
                        egui::StrokeKind::Outside,
                    );
                }
                if response.clicked() {
                    app.queue_render_command(RenderCommand::TabBar(
                        RenderTabBarCommand::SetTabAccent { tab_id, accent },
                    ));
                    ui.close();
                }
            }
        });
    }
}

pub(super) fn tab_drop_index(tab_rects: &[egui::Rect], pointer_pos: egui::Pos2) -> Option<usize> {
    if tab_rects.is_empty() {
        return None;
    }
    for (index, rect) in tab_rects.iter().enumerate() {
        if pointer_pos.x < rect.center().x {
            return Some(index);
        }
    }
    Some(tab_rects.len().saturating_sub(1))
}

pub(super) fn update_tab_drag_state(
    app: &mut FlistWalkerApp,
    state: &mut TabDragState,
    tab_rects: &[egui::Rect],
    pointer_pos: Option<egui::Pos2>,
    primary_down: bool,
) -> Option<(usize, usize)> {
    if let Some(pointer_pos) = pointer_pos {
        // Returning to the press point cancels the drop even if an earlier
        // frame crossed another title.
        state.dragging =
            pointer_pos.distance(state.press_pos) >= FlistWalkerApp::TAB_DRAG_START_DISTANCE;
        if state.dragging {
            if let Some(target) = tab_drop_index(tab_rects, pointer_pos) {
                state.hover_index = target;
            }
        }
    }
    if primary_down {
        app.shell.ui.tab_drag_state = Some(*state);
        return None;
    }

    app.shell.ui.tab_drag_state = None;
    (pointer_pos.is_some() && state.dragging && state.source_index != state.hover_index)
        .then_some((state.source_index, state.hover_index))
}

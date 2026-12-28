use super::{render_dialogs, render_panels, render_theme, FlistWalkerApp, TabAccentColor};
use crate::path_utils::normalize_text_for_display;
use eframe::egui;
use std::borrow::Cow;

pub(super) fn single_line_display_text(text: &str) -> Cow<'_, str> {
    if !text.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\r' => escaped.push_str("\\r"),
            '\n' => escaped.push_str("\\n"),
            '\u{85}' => escaped.push_str("\\u{85}"),
            '\u{2028}' => escaped.push_str("\\u{2028}"),
            '\u{2029}' => escaped.push_str("\\u{2029}"),
            _ => escaped.push(character),
        }
    }
    Cow::Owned(escaped)
}

pub(super) fn single_line_text_bounds(galley: &egui::Galley) -> egui::Rect {
    // Platform fonts can draw accents/descenders outside their nominal line box.
    galley.rect.union(galley.mesh_bounds)
}

pub(super) fn single_line_ink_bounds(galley: &egui::Galley) -> egui::Rect {
    if galley.mesh_bounds.is_finite() && galley.mesh_bounds.is_positive() {
        galley.mesh_bounds
    } else {
        galley.rect
    }
}

pub(super) fn control_text_top(rect: egui::Rect, ink: egui::Rect, reference_y: f32) -> f32 {
    let min_y = rect.top() - ink.top();
    let max_y = rect.bottom() - ink.bottom();
    if min_y <= max_y {
        (rect.center().y - reference_y).clamp(min_y, max_y)
    } else {
        rect.center().y - ink.center().y
    }
}

/// Adjacent captions share a baseline even when only one has a descender.
pub(super) fn single_line_reference_center_y(
    ui: &egui::Ui,
    font: egui::FontId,
    sample: &str,
) -> f32 {
    let reference =
        ui.painter()
            .layout_no_wrap(sample.to_owned(), font, egui::Color32::PLACEHOLDER);
    single_line_ink_bounds(&reference).center().y
}

pub(super) fn single_line_editor<'a>(ui: &egui::Ui, text: &'a mut String) -> egui::TextEdit<'a> {
    let font = egui::FontSelection::Default.resolve(ui.style());
    let sample = ui
        .painter()
        .layout_no_wrap("Hg".to_owned(), font, egui::Color32::PLACEHOLDER);
    // Redistribute the editor's own vertical padding. Its hit testing, hint,
    // caret, selection and IME then all use the same content rectangle.
    let mut margin = egui::Margin::symmetric(4, 2);
    let shift = (sample.rect.center().y - single_line_ink_bounds(&sample).center().y)
        .round()
        .clamp(-f32::from(margin.top), f32::from(margin.bottom)) as i8;
    margin.top += shift;
    margin.bottom -= shift;
    egui::TextEdit::singleline(text).margin(margin)
}

pub(super) fn action_button<'a>(label: impl egui::IntoAtoms<'a>) -> impl egui::Widget + 'a {
    baseline_button(egui::Button::new(label))
}

pub(super) fn action_menu(button: &egui::Response) -> egui::Popup<'_> {
    // Keep compact rows but preserve the toolbar's theme-specific button states.
    egui::Popup::menu(button)
        .style(action_menu_style)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

pub(super) fn action_menu_style(style: &mut egui::Style) {
    style.spacing.button_padding.y = 0.;
}

pub(super) fn baseline_button(button: egui::Button<'_>) -> impl egui::Widget + '_ {
    aligned_button(button, CaptionAlignment::SharedBaseline)
}

pub(super) fn ink_centered_button(button: egui::Button<'_>) -> impl egui::Widget + '_ {
    aligned_button(button, CaptionAlignment::InkCenter)
}

fn aligned_button(button: egui::Button<'_>, alignment: CaptionAlignment) -> impl egui::Widget + '_ {
    move |ui: &mut egui::Ui| {
        align_control(ui, alignment, |ui| {
            if ui.is_enabled() || ui.visuals().dark_mode {
                ui.add(button)
            } else {
                draw_disabled_light_button(ui, button)
            }
        })
    }
}

fn draw_disabled_light_button(ui: &mut egui::Ui, button: egui::Button<'_>) -> egui::Response {
    let layer = ui.layer_id();
    let start = ui
        .ctx()
        .graphics(|layers| layers.get(layer).map_or(0, |list| list.next_idx().0));
    let response = ui.add(button.fill(ui.visuals().panel_fill));
    let outline = egui::Color32::from_gray(183).gamma_multiply(ui.visuals().disabled_alpha());
    // Add the outline after layout to preserve the button's size and any focus ring.
    ui.ctx().graphics_mut(|layers| {
        let list = layers.entry(layer);
        let frame = list
            .all_entries()
            .enumerate()
            .skip(start)
            .find_map(|(index, entry)| match &entry.shape {
                egui::Shape::Rect(rect) if rect.rect == response.rect && rect.stroke.is_empty() => {
                    Some(egui::layers::ShapeIdx(index))
                }
                _ => None,
            });
        if let Some(frame) = frame {
            list.mutate_shape(frame, |entry| {
                if let egui::Shape::Rect(rect) = &mut entry.shape {
                    rect.stroke = egui::Stroke::new(1.0, outline);
                    rect.stroke_kind = egui::StrokeKind::Inside;
                }
            });
        }
    });
    response
}

pub(super) fn baseline_selectable_value<'a, T: PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    value: T,
    label: impl egui::IntoAtoms<'a>,
) -> egui::Response {
    baseline_control(ui, |ui| ui.selectable_value(current, value, label))
}

pub(super) fn baseline_control(
    ui: &mut egui::Ui,
    draw: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    align_control(ui, CaptionAlignment::SharedBaseline, draw)
}

enum CaptionAlignment {
    InkCenter,
    SharedBaseline,
}

fn align_control(
    ui: &mut egui::Ui,
    alignment: CaptionAlignment,
    draw: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    let layer = ui.layer_id();
    let start = ui
        .ctx()
        .graphics(|layers| layers.get(layer).map_or(0, |list| list.next_idx().0));
    let response = draw(ui);
    // Only inspect the shapes appended by this control. Popup contents are on a
    // separate layer, and wrapped captions retain the widget's original layout.
    let painted = ui.ctx().graphics(|layers| {
        layers
            .get(layer)?
            .all_entries()
            .enumerate()
            .skip(start)
            .find_map(|(index, entry)| {
                let egui::Shape::Text(text) = &entry.shape else {
                    return None;
                };
                (text.galley.rows.len() == 1)
                    .then(|| (egui::layers::ShapeIdx(index), text.galley.clone()))
            })
    });
    let Some((index, galley)) = painted else {
        return response;
    };
    let ink = single_line_ink_bounds(&galley);
    let reference = match alignment {
        CaptionAlignment::InkCenter => ink.center().y,
        CaptionAlignment::SharedBaseline => {
            let Some(section) = galley.job.sections.first() else {
                return response;
            };
            single_line_reference_center_y(ui, section.format.font_id.clone(), "H")
        }
    };
    let y = control_text_top(response.rect, ink, reference);
    ui.ctx().graphics_mut(|layers| {
        layers.entry(layer).mutate_shape(index, |entry| {
            if let egui::Shape::Text(text) = &mut entry.shape {
                text.pos.y = y;
            }
        });
    });
    response
}

// Render command surface. Render.rs stays focused on drawing and input
// collection while FlistWalkerApp dispatches the resulting commands.
#[derive(Clone, Copy)]
pub(super) enum RenderTopActionCommand {
    ApplyHistory,
    CancelHistorySearch,
    ExecuteSelected,
    CopySelectedPaths,
    ClearPinned,
    CreateFileList,
    RefreshIndex,
    StopIndexing,
    StopAllIndexing,
    OpenPresetPicker,
    OpenHelp,
}

#[derive(Clone, Copy)]
pub(super) enum RenderHelpDialogCommand {
    Close,
}

#[derive(Clone, Copy)]
pub(super) enum RenderPresetPickerCommand {
    Apply,
    Add,
    StartEdit,
    StartDelete,
    ConfirmDelete,
    CancelDelete,
    BrowsePresetRoot,
    SaveEdit,
    CancelEdit,
    OpenNamedRoots,
    CloseNamedRoots,
    AddNamedRoot,
    EditNamedRoot,
    BrowseNamedRoot,
    SaveNamedRoot,
    CancelNamedRootEdit,
    StartDeleteNamedRoot,
    ConfirmDeleteNamedRoot,
    CancelDeleteNamedRoot,
    Close,
}

#[derive(Clone, Copy)]
pub(super) enum RenderFileListDialogCommand {
    ConfirmCacheOnly,
    ConfirmReplaceTextWithCache(u64),
    ConfirmOverwrite,
    CancelOverwrite,
    ConfirmAncestorPropagation,
    SkipAncestorPropagation,
    CancelAncestorConfirmation,
    ConfirmUseWalker,
    CancelUseWalker,
}

#[derive(Clone, Copy)]
pub(super) enum RenderUpdateDialogCommand {
    StartInstall,
    SkipPromptUntilNextVersion,
    DismissPrompt,
    SuppressCheckFailures,
    DismissCheckFailure,
}

#[derive(Clone, Copy)]
pub(super) enum RenderRootListDialogCommand {
    AddInput,
    BrowseAndAdd,
    StartEdit,
    SaveEdit,
    CancelEdit,
    EnterRemoveMode,
    RemoveSelected,
    CancelRemoveMode,
    Apply,
    Ok,
    Cancel,
}

#[derive(Clone, Copy)]
pub(super) enum RenderTabBarCommand {
    CreateNewTab,
    RestoreClosedTab,
    CloseActiveTab,
    NextTab,
    PreviousTab,
    NumberedTab(usize),
    CloseTab(usize),
    SetTabProtection {
        tab_id: u64,
        protected: bool,
    },
    MoveTab {
        from_index: usize,
        to_index: usize,
    },
    SwitchToTab(usize),
    RenameTab(u64),
    SetTabAccent {
        tab_id: u64,
        accent: Option<TabAccentColor>,
    },
}

#[derive(Clone)]
pub(super) enum RenderCommand {
    TopAction(RenderTopActionCommand),
    OpenSettingsDialog,
    OpenRuntimeConfig,
    HelpDialog(RenderHelpDialogCommand),
    PresetPicker(RenderPresetPickerCommand),
    FileListDialog(RenderFileListDialogCommand),
    UpdateDialog(RenderUpdateDialogCommand),
    RootListDialog(RenderRootListDialogCommand),
    TabBar(RenderTabBarCommand),
    FinishTabRename { tab_id: u64, draft: Option<String> },
    TabAfterEdit(RenderTabBarCommand, Vec<egui::Event>),
}

#[derive(Clone, Copy)]
pub(super) struct EmacsSinglelineOptions<'a> {
    id: Option<egui::Id>,
    desired_width: f32,
    hint_text: Option<&'a str>,
    frame: bool,
}

impl<'a> EmacsSinglelineOptions<'a> {
    pub(super) const fn new(
        id: Option<egui::Id>,
        desired_width: f32,
        hint_text: Option<&'a str>,
    ) -> Self {
        Self {
            id,
            desired_width,
            hint_text,
            frame: true,
        }
    }

    const fn without_frame(mut self) -> Self {
        self.frame = false;
        self
    }
}

enum IndexWake {
    Paced,
    OnArrival,
}

impl FlistWalkerApp {
    pub(super) const RESULT_SORT_SELECTOR_WIDTH: f32 = 132.0;
    pub(super) const RESULT_ROW_H_MARGIN: f32 = 3.0;
    pub(super) const RESULT_ROW_V_MARGIN: f32 = 2.0;
    pub(super) const RESULT_ROW_ROUNDING: f32 = 3.0;
    pub(super) const TAB_ROUNDING: f32 = 4.0;
    pub(super) const TAB_ACCENT_GLOW_HEIGHT: f32 = 8.0;
    pub(super) const TAB_ACCENT_LINE_HEIGHT: f32 = 3.0;
    pub(super) const TAB_ACTIVE_BORDER_WIDTH: f32 = 2.0;
    pub(super) const TAB_INACTIVE_BORDER_WIDTH: f32 = 1.0;
    pub(super) const MANAGE_ROOT_LIST_VIEWPORT_TITLE: &'static str = "Manage list";
    pub(super) const MANAGE_ROOT_LIST_VIEWPORT_SIZE: egui::Vec2 = egui::vec2(720.0, 460.0);
    pub(super) const MANAGE_ROOT_LIST_ACTION_BUTTON_WIDTH: f32 = 72.0;

    pub(super) fn manage_root_list_viewport_id() -> egui::ViewportId {
        egui::ViewportId::from_hash_of("flistwalker-manage-root-list")
    }

    pub(super) fn manage_root_list_viewport_builder(
        parent_rect: Option<egui::Rect>,
    ) -> egui::ViewportBuilder {
        let mut builder = egui::ViewportBuilder::default()
            .with_title(Self::MANAGE_ROOT_LIST_VIEWPORT_TITLE)
            .with_inner_size(Self::MANAGE_ROOT_LIST_VIEWPORT_SIZE)
            .with_min_inner_size(egui::vec2(520.0, 320.0))
            .with_resizable(true)
            .with_active(true);
        if let Some(parent_rect) = parent_rect {
            let position = parent_rect.center() - (Self::MANAGE_ROOT_LIST_VIEWPORT_SIZE * 0.5);
            builder = builder.with_position(position);
        }
        builder
    }

    pub(super) fn manage_root_list_action_button_rects(
        row_rect: egui::Rect,
        button_height: f32,
        spacing_x: f32,
    ) -> [egui::Rect; 3] {
        let button_size = egui::vec2(Self::MANAGE_ROOT_LIST_ACTION_BUTTON_WIDTH, button_height);
        let top = row_rect.top().round();
        let left =
            (row_rect.right() - 3.0 * Self::MANAGE_ROOT_LIST_ACTION_BUTTON_WIDTH - 2.0 * spacing_x)
                .round();
        let step = (Self::MANAGE_ROOT_LIST_ACTION_BUTTON_WIDTH + spacing_x).round();
        [
            egui::Rect::from_min_size(egui::pos2(left, top), button_size),
            egui::Rect::from_min_size(egui::pos2(left + step, top), button_size),
            egui::Rect::from_min_size(egui::pos2(left + (step * 2.0), top), button_size),
        ]
    }

    pub(super) fn selectable_row(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
        let font_id = egui::FontSelection::Default
            .resolve_with_fallback(ui.style(), egui::TextStyle::Button.into());
        let line_height = ui.fonts_mut(|fonts| fonts.row_height(&font_id));
        let padding = ui.spacing().button_padding;
        // A font-based row height stays stable as rows enter/leave the viewport.
        // Offscreen labels must not populate the text layout cache.
        let desired_size = egui::vec2(
            ui.available_width(),
            ui.spacing()
                .interact_size
                .y
                .max(line_height + 2.0 * padding.y),
        );
        let (rect, response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
        if ui.is_rect_visible(rect) {
            let label = single_line_display_text(label);
            let galley = egui::WidgetText::from(label.as_ref()).into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Button,
            );
            // Center the visible ink, including accents and font-specific offsets,
            // rather than centering a nominal line box that may exclude them.
            let bounds = single_line_ink_bounds(&galley);
            let visuals = ui.style().interact_selectable(&response, selected);
            if selected || response.hovered() || response.has_focus() {
                ui.painter().rect(
                    rect.expand(visuals.expansion),
                    visuals.corner_radius,
                    visuals.bg_fill,
                    visuals.bg_stroke,
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter()
                .with_clip_rect(rect.intersect(ui.clip_rect()))
                .galley(
                    egui::pos2(
                        rect.left() + padding.x - bounds.left(),
                        rect.center().y - bounds.center().y,
                    ),
                    galley,
                    visuals.text_color(),
                );
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        response
    }

    pub(super) fn manage_root_list_text_edit(
        ui: &mut egui::Ui,
        text: &mut String,
        kill_buffer: &mut String,
        emacs_enabled: bool,
        ime_composition_active: bool,
        error: bool,
        options: EmacsSinglelineOptions<'_>,
    ) -> egui::Response {
        if !error {
            return Self::emacs_singleline_text_edit(
                ui,
                text,
                kill_buffer,
                emacs_enabled,
                ime_composition_active,
                options,
            )
            .response
            .response;
        }
        let (fill, outline) = if ui.visuals().dark_mode {
            (
                egui::Color32::from_rgba_unmultiplied(160, 40, 40, 28),
                egui::Color32::from_rgb(224, 92, 92),
            )
        } else {
            let error_color = ui.visuals().error_fg_color;
            (error_color.gamma_multiply_u8(20), error_color)
        };
        egui::Frame::new()
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, outline))
            .corner_radius(3.0)
            .inner_margin(1.0)
            .show(ui, |ui| {
                Self::emacs_singleline_text_edit(
                    ui,
                    text,
                    kill_buffer,
                    emacs_enabled,
                    ime_composition_active,
                    options.without_frame(),
                )
                .response
                .response
            })
            .inner
    }

    pub(super) fn emacs_singleline_text_edit(
        ui: &mut egui::Ui,
        text: &mut String,
        kill_buffer: &mut String,
        emacs_enabled: bool,
        ime_composition_active: bool,
        options: EmacsSinglelineOptions<'_>,
    ) -> egui::text_edit::TextEditOutput {
        let input_focused = options
            .id
            .is_some_and(|id| ui.memory(|memory| memory.has_focus(id)));
        Self::prepare_emacs_text_edit_shortcuts(
            ui.ctx(),
            input_focused,
            emacs_enabled,
            ime_composition_active,
        );
        let text_before_widget = text.clone();
        let edit = single_line_editor(ui, text).desired_width(options.desired_width);
        let edit = if options.frame {
            edit
        } else {
            edit.frame(egui::Frame::NONE)
        };
        let edit = if let Some(id) = options.id {
            edit.id(id)
        } else {
            edit
        };
        let edit = if let Some(hint_text) = options.hint_text {
            edit.hint_text(hint_text)
        } else {
            edit
        };
        let mut output = edit.show(ui);
        Self::apply_emacs_text_edit_shortcuts(
            ui.ctx(),
            &mut output,
            text,
            kill_buffer,
            emacs_enabled,
            ime_composition_active,
            &text_before_widget,
        );
        output
    }

    pub(super) fn apply_manage_root_list_text_edit_focus(
        response: &egui::Response,
        text: &str,
        focus_requested: &mut bool,
        select_all_requested: &mut bool,
    ) {
        if *focus_requested {
            response.request_focus();
            *focus_requested = false;
        }
        if *select_all_requested {
            let mut state = egui::text_edit::TextEditState::load(&response.ctx, response.id)
                .unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(text.chars().count()),
                )));
            state.store(&response.ctx, response.id);
            *select_all_requested = false;
        }
    }

    pub(super) fn manage_root_list_error_label(ui: &mut egui::Ui, error: &str) {
        let color = if ui.visuals().dark_mode {
            egui::Color32::from_rgb(238, 105, 105)
        } else {
            ui.visuals().error_fg_color
        };
        ui.colored_label(
            color,
            format!("Error: {}", normalize_text_for_display(error)),
        );
    }

    pub(super) fn filelist_use_walker_dialog_lines() -> [&'static str; 2] {
        [
            "FileList is enabled. Create File List requires Walker indexing.",
            "Create the list with a temporary background Walker instead of the FileList index. Continue?",
        ]
    }

    pub(super) fn filelist_ancestor_dialog_lines(cache_only: bool) -> [&'static str; 3] {
        [
            if cache_only {
                "Add a reference to FileList.cache in existing parent FileLists?"
            } else {
                "Add a reference to the text list in existing parent FileLists?"
            },
            "Text and cache-only parents must have auto-update off to accept new references.",
            "Choose Current Root Only to save without changing parent lists.",
        ]
    }

    pub(super) fn dialog_button(
        &self,
        ui: &mut egui::Ui,
        label: &str,
        selected: bool,
    ) -> egui::Response {
        let mut button = egui::Button::new(label);
        if selected {
            button = button.fill(render_theme::selected_fill(ui.visuals().dark_mode));
        }
        ui.add(baseline_button(button))
    }

    pub(super) fn create_filelist_label(&self) -> &'static str {
        if self.shell.features.filelist.workflow.in_progress {
            "Create File List (Running...)"
        } else {
            "Create File List"
        }
    }

    pub(super) fn top_action_labels(&self) -> Vec<&'static str> {
        if self.shell.runtime.query_state.history_search_active {
            return vec!["Apply History", "Cancel History Search", "Help"];
        }

        vec![
            "Open / Execute",
            "Copy Path(s)",
            "Clear Selected",
            "File List...",
            "Index...",
            "Presets...",
            "Help",
        ]
    }

    pub(super) const INDEX_ACTIONS: [&'static str; 3] =
        ["Refresh Index", "Stop Indexing", "Stop All Indexing"];

    pub(super) fn queue_top_action(&mut self, label: &str) {
        if let Some(command) = Self::top_action_command(label) {
            self.queue_render_command(RenderCommand::TopAction(command));
        }
    }

    pub(super) fn top_action_command(label: &str) -> Option<RenderTopActionCommand> {
        match label {
            "Apply History" => Some(RenderTopActionCommand::ApplyHistory),
            "Cancel History Search" => Some(RenderTopActionCommand::CancelHistorySearch),
            "Open / Execute" => Some(RenderTopActionCommand::ExecuteSelected),
            "Copy Path(s)" => Some(RenderTopActionCommand::CopySelectedPaths),
            "Clear Selected" => Some(RenderTopActionCommand::ClearPinned),
            "Create File List" | "Create File List (Running...)" => {
                Some(RenderTopActionCommand::CreateFileList)
            }
            "Refresh Index" => Some(RenderTopActionCommand::RefreshIndex),
            "Stop Indexing" => Some(RenderTopActionCommand::StopIndexing),
            "Stop All Indexing" => Some(RenderTopActionCommand::StopAllIndexing),
            "Presets..." => Some(RenderTopActionCommand::OpenPresetPicker),
            "Help" => Some(RenderTopActionCommand::OpenHelp),
            _ => None,
        }
    }

    fn tab_has_stoppable_indexing(&self, tab: &super::AppTabState) -> bool {
        let tab_id = tab.id;
        if !self.shell.indexing.index_admitted(tab_id) {
            return false;
        }
        if self.shell.features.filelist.shared.running_for(tab_id) {
            return true;
        }
        let indexing = &self.shell.indexing;
        if indexing.pending_queue.iter().any(|request| {
            request.tab_id == tab_id
                && !indexing
                    .superseded_request_ids
                    .contains(&request.request_id)
        }) || indexing.inflight_requests.iter().any(|request| {
            indexing.request_tabs.get(request) == Some(&tab_id)
                && !indexing.superseded_request_ids.contains(request)
        }) {
            return true;
        }
        // The active tab's saved slot is not its live state.
        if self.current_tab_id() == Some(tab_id) {
            self.shell.indexing.in_progress
                || self.shell.indexing.pending_request_id.is_some()
                || self.shell.indexing.pending_entries_request_id.is_some()
                || self.shell.indexing.pending_finish.is_some()
                || self.shell.indexing.refresh_after_pending_finish.is_some()
                || self.shell.indexing.root_after_pending_finish.is_some()
        } else {
            tab.index_state.index_in_progress
                || tab.index_state.pending_index_request_id.is_some()
                || tab.index_state.pending_index_entries_request_id.is_some()
                || tab.index_state.pending_index_finish.is_some()
                || tab.index_state.refresh_after_pending_finish.is_some()
                || tab.index_state.root_after_pending_finish.is_some()
        }
    }

    pub(super) fn top_action_enabled(&self, label: &str) -> bool {
        match label {
            "Open / Execute" => self.selection_activation_enabled(),
            "Stop Indexing" => self
                .shell
                .tabs
                .get(self.shell.tabs.active_tab_index())
                .is_some_and(|tab| self.tab_has_stoppable_indexing(tab)),
            "Stop All Indexing" => self
                .shell
                .tabs
                .iter()
                .any(|tab| self.tab_has_stoppable_indexing(tab)),
            _ => true,
        }
    }

    pub(super) fn preset_top_action_tooltip() -> String {
        format!(
            "Open saved search presets ({}+Shift+P)",
            Self::primary_shortcut_label()
        )
    }

    fn schedule_index_progress(&self, ctx: &egui::Context) -> Option<IndexWake> {
        let indexing = &self.shell.indexing;
        let id = indexing.pending_request_id?;
        // Started is a mailbox publication too. Arm before the source is
        // known so a 16 ms poll cannot collapse to zero at 60 Hz.
        if indexing.build.filelist_reload
            || indexing.build.creation_only
            || self.active_entry_filter_pending()
        {
            return None;
        }
        let borrowed = indexing.build.search_prefix_in_use();
        if !indexing.in_progress {
            // Finished can precede the return of the search snapshot.
            return (borrowed
                && indexing
                    .pending_finish
                    .as_ref()
                    .is_some_and(|finish| finish.request_id == id))
            .then_some(IndexWake::Paced);
        }
        if !borrowed {
            let handoff = indexing.background_states.get(&id);
            if !indexing.build.pending_entries.is_empty()
                || handoff.is_some_and(|state| !state.entries.is_empty())
            {
                ctx.request_repaint();
                return None;
            }
            // An empty handoff still blocks newer batches until the reclaimer
            // accepts it. Keep the normal timer in that case.
            if handoff.is_some() {
                return None;
            }
        }
        let mailbox = indexing
            .response_mailboxes
            .lock()
            .ok()
            .and_then(|boxes| boxes.get(&id).cloned());
        if let Some(mailbox) = mailbox {
            if borrowed {
                // Pace the bounded tail, including a promoted tab. Search
                // results and terminal messages can still wake us immediately.
                mailbox.repaint_on_terminal(ctx);
            } else if matches!(
                indexing.build.index.source,
                crate::indexer::IndexSource::Walker
            ) {
                // Even a single batch may precede a long read_dir stall.
                // Arm once for the next arrival, including a raced refill.
                mailbox.repaint_on_progress(ctx, false);
                return Some(IndexWake::OnArrival);
            } else {
                mailbox.repaint_on_progress(ctx, indexing.build.live_len() != 0);
            }
            return Some(IndexWake::Paced);
        }
        borrowed.then_some(IndexWake::Paced)
    }

    pub(super) fn schedule_frame_repaint(&mut self, ctx: &egui::Context) {
        self.shell.search.repaint.attach(ctx);
        self.shell.worker_bus.sort.repaint.attach(ctx);
        self.shell.worker_bus.preview.repaint.attach(ctx);
        let index_wake = self.schedule_index_progress(ctx);
        let (background_poll, background_preview) = self.background_tab_polling();
        let memory_elapsed = self.shell.ui.last_memory_sample.elapsed();
        if memory_elapsed >= Self::MEMORY_SAMPLE_INTERVAL {
            self.refresh_status_line_with_memory_sample();
        } else {
            ctx.request_repaint_after(Self::MEMORY_SAMPLE_INTERVAL - memory_elapsed);
        }
        // egui subtracts predicted_dt. Keep a real fallback interval even
        // when a second operation (e.g. background indexing) also needs polling.
        let poll_after = |ms| {
            let predicted = ctx.input(|i| {
                std::time::Duration::try_from_secs_f32(i.predicted_dt).unwrap_or_default()
            });
            ctx.request_repaint_after(
                predicted.saturating_add(std::time::Duration::from_millis(ms)),
            );
        };
        // A pending path can advance this frame only if the resolver has room.
        // A full channel or outstanding I/O alone can use the slower poll.
        let resolving = self.shell.indexing.kind_resolution_in_progress;
        let can_dispatch_kind =
            resolving && !self.shell.indexing.build.pending_kind_paths.is_empty() && {
                let load = self.shell.worker_bus.kind.tx.load();
                load.queued < load.capacity
            };
        if background_poll || matches!(index_wake, Some(IndexWake::Paced)) {
            poll_after(8);
        } else if (index_wake.is_none() && self.shell.indexing.in_progress)
            || self.shell.indexing.pending_finish.is_some()
            || self.shell.worker_bus.action.in_progress
            || can_dispatch_kind
            || (resolving && index_wake.is_some())
            || self.shell.features.filelist.workflow.in_progress
            || self.shell.features.update.state.in_progress
            || self.shell.worker_bus.catalog.in_progress
            || self.shell.worker_bus.config_open.in_progress()
            || self.shell.worker_bus.config_settings.in_progress()
            || self
                .shell
                .features
                .root_browser
                .browse
                .service
                .as_ref()
                .is_some_and(|service| service.in_progress())
            || (self.paged_preview_view.busy && !self.shell.worker_bus.preview.in_progress)
            || self.settings_commit_in_progress()
            || (self.shell.ui.persistence.saving() && self.shell.ui.persistence.error().is_none())
            || self.active_entry_filter_pending()
        {
            if index_wake.is_some() {
                poll_after(8);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        } else if resolving
            || self.shell.search.in_progress()
            || background_preview
            || self.shell.worker_bus.preview.in_progress
            || self.shell.worker_bus.sort.in_progress
            || self.shell.tabs.has_pending_sort_routes()
        {
            poll_after(16);
        } else if index_wake.is_some() {
            // Keep the status and recovery controls current on a silent
            // Walker. Data, terminal messages and user input wake us sooner.
            poll_after(100);
        }
    }

    pub(super) fn update_choice_visible(&self) -> bool {
        let state = &self.shell.features.update.state;
        state.prompt.as_ref().is_some_and(|p| !p.install_started)
            && state.previous_update_failure.is_none()
            && state.install_failure.is_none()
            && state.check_failure.is_none()
    }

    pub(super) fn run_ui_frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.capture_window_geometry(&ctx);
        self.apply_stable_window_geometry(false);
        self.poll_ui_state_persistence();
        if self.shell.ui.painted_selection.is_none() {
            // A first-frame response has no previously visible current row.
            self.shell.ui.painted_selection = self.current_tab_id().map(|tab| (tab, None));
        }
        // Handle app shortcuts before widget rendering so Tab is not consumed by egui focus traversal.
        self.shell.ui.frame_pin_revision = self.shell.ui.pin_revision;
        // Preserve input ownership even if a shortcut closes its modal or commits IME.
        self.shell.ui.activation = Some(super::ui_state::ActivationFrame {
            source_tab: self.current_tab_id(),
            blocked: self.activation_input_reserved(&ctx),
            consumed: false,
        });
        self.handle_shortcuts(&ctx);
        self.reserve_activation_input(&ctx);
        // Register the modal layer before background widgets so first-frame input cannot leak.
        let previous_update_failure_visible = self
            .shell
            .features
            .update
            .state
            .previous_update_failure
            .is_some();
        let update_check_failure_visible = self.shell.features.update.state.check_failure.is_some();
        let update_install_failure_visible =
            self.shell.features.update.state.install_failure.is_some();
        render_dialogs::render_previous_update_failure_dialog(self, &ctx);
        let choosing_update = self.update_choice_visible();
        if choosing_update {
            render_dialogs::render_update_dialog(self, &ctx);
            // The first frame still uses the previous modal layer for hit
            // testing. Don't let focused controls behind the prompt act.
            ui.disable();
            ctx.input_mut(|i| {
                i.events.retain(|event| {
                    !matches!(
                        event,
                        egui::Event::Key { .. }
                            | egui::Event::Text(_)
                            | egui::Event::Ime(_)
                            | egui::Event::Paste(_)
                            | egui::Event::Cut
                            | egui::Event::Copy
                    )
                })
            });
        } else if !previous_update_failure_visible {
            render_dialogs::render_settings_dialog(self, &ctx);
            render_dialogs::render_update_check_failure_dialog(self, &ctx);
            render_dialogs::render_update_install_failure_dialog(self, &ctx);
            render_dialogs::render_help_dialog(self, &ctx);
            render_dialogs::render_preset_picker_dialog(self, &ctx);
            self.render_selection_inspector(&ctx);
            if !update_check_failure_visible
                && !update_install_failure_visible
                && self.current_filelist_dialog_kind().is_none()
            {
                self.render_tab_rename(&ctx);
            }
        }

        // Let selectable failure details see Copy, but never the query behind the modal.
        if previous_update_failure_visible
            || update_install_failure_visible
            || update_check_failure_visible
        {
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Copy)));
        }
        render_panels::render_top_panel(self, ui);
        render_panels::render_status_panel(self, ui);
        render_dialogs::update::render_progress(self, ui);
        if !choosing_update && !previous_update_failure_visible && !update_install_failure_visible {
            render_dialogs::render_filelist_dialogs(self, &ctx);
        }
        self.reserve_activation_input(&ctx);
        self.render_central_panel(ui);
        if !choosing_update && !previous_update_failure_visible && !update_install_failure_visible {
            render_dialogs::render_manage_root_list_dialog(self, &ctx);
        }
        self.dispatch_render_commands(&ctx);
        self.shell.ui.painted_preview_focus = self.paged_preview_view.controls_focused;
        self.shell.ui.activation = None;
        // egui resolves Tab traversal using the modal layer of the previous
        // pass. Only constrain focus while a popup is still open.
        if egui::Popup::is_any_open(&ctx) {
            if let Some(layer) = ctx.memory(|m| m.areas().top_layer_id(egui::Order::Foreground)) {
                if egui::Popup::is_id_open(&ctx, layer.id) {
                    ctx.memory_mut(|m| m.set_modal_layer(layer));
                }
            }
        }
        self.maybe_save_ui_state(false);
        self.resume_ready_filelist_search();
    }

    fn reserve_activation_input(&mut self, ctx: &egui::Context) {
        if self.activation_input_reserved(ctx) {
            if let Some(frame) = self.shell.ui.activation.as_mut() {
                frame.blocked = true;
            }
        }
    }

    pub(super) fn results_scroll_enabled(preview_resize_in_progress: bool) -> bool {
        !preview_resize_in_progress
    }

    pub(super) fn render_central_panel(&mut self, ui: &mut egui::Ui) {
        render_panels::render_central_panel(self, ui);
    }

    #[cfg(test)]
    pub(super) fn gui_surface_snapshot(&self) -> super::render_snapshot::GuiSurfaceSnapshot {
        super::render_snapshot::gui_surface_snapshot(self)
    }

    pub(super) fn queue_render_command(&mut self, command: RenderCommand) {
        self.shell.ui.pending_render_commands.push(command);
    }

    pub(super) fn dispatch_render_commands(&mut self, ctx: &egui::Context) {
        let source_tab = self.current_tab_id();
        let commands = std::mem::take(&mut self.shell.ui.pending_render_commands);
        for command in commands {
            match command {
                RenderCommand::OpenSettingsDialog => {
                    self.open_settings_dialog();
                    ctx.request_repaint();
                }
                RenderCommand::OpenRuntimeConfig => {
                    self.open_runtime_config_file();
                }
                RenderCommand::HelpDialog(RenderHelpDialogCommand::Close) => {
                    self.shell.ui.help_open = false;
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::Apply) => {
                    self.apply_selected_preset();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::Add) => {
                    self.start_add_preset();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::StartEdit) => {
                    self.start_selected_preset_edit();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::StartDelete) => {
                    self.start_selected_preset_delete();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::ConfirmDelete) => {
                    self.confirm_delete_preset();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::CancelDelete) => {
                    self.cancel_delete_preset();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::BrowsePresetRoot) => {
                    self.browse_for_preset_editor_root();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::SaveEdit) => {
                    self.request_save_preset_edit();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::CancelEdit) => {
                    self.cancel_preset_edit();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::OpenNamedRoots) => {
                    self.open_named_root_manager();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::CloseNamedRoots) => {
                    self.close_named_root_manager();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::AddNamedRoot) => {
                    self.start_add_named_root();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::EditNamedRoot) => {
                    self.start_selected_named_root_edit();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::BrowseNamedRoot) => {
                    self.browse_for_named_root_editor_path();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::SaveNamedRoot) => {
                    self.request_save_named_root();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::CancelNamedRootEdit) => {
                    self.cancel_named_root_edit();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::StartDeleteNamedRoot) => {
                    self.start_selected_named_root_delete();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::ConfirmDeleteNamedRoot) => {
                    self.confirm_delete_named_root();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::CancelDeleteNamedRoot) => {
                    self.cancel_delete_named_root();
                }
                RenderCommand::PresetPicker(RenderPresetPickerCommand::Close) => {
                    self.close_preset_picker();
                }
                RenderCommand::TopAction(RenderTopActionCommand::ApplyHistory) => {
                    self.accept_history_search();
                }
                RenderCommand::TopAction(RenderTopActionCommand::CancelHistorySearch) => {
                    self.cancel_history_search();
                }
                // A deferred tab change can precede a toolbar command in this
                // same queue. Revalidate again just before using the live row.
                RenderCommand::TopAction(RenderTopActionCommand::ExecuteSelected)
                    if source_tab != self.current_tab_id() =>
                {
                    continue
                }
                RenderCommand::TopAction(RenderTopActionCommand::CopySelectedPaths)
                    if source_tab != self.current_tab_id()
                        || self.shell.ui.frame_pin_revision != self.shell.ui.pin_revision
                        || !self.selection_matches_paint() =>
                {
                    continue
                }
                RenderCommand::TopAction(RenderTopActionCommand::ExecuteSelected) => {
                    self.reserve_activation_input(ctx);
                    self.execute_selected();
                }
                RenderCommand::TopAction(RenderTopActionCommand::CopySelectedPaths) => {
                    self.copy_selected_paths(ctx);
                }
                RenderCommand::TopAction(RenderTopActionCommand::ClearPinned) => {
                    self.clear_pinned();
                }
                RenderCommand::TopAction(RenderTopActionCommand::CreateFileList) => {
                    self.create_filelist();
                }
                RenderCommand::TopAction(RenderTopActionCommand::RefreshIndex) => {
                    self.shell.tabs.mark_active_tab_meaningfully_engaged();
                    self.restart_current_index();
                }
                RenderCommand::TopAction(RenderTopActionCommand::StopIndexing) => {
                    if self.top_action_enabled("Stop Indexing") {
                        self.stop_current_indexing();
                    }
                }
                RenderCommand::TopAction(RenderTopActionCommand::StopAllIndexing) => {
                    if self.top_action_enabled("Stop All Indexing") {
                        self.stop_all_indexing();
                    }
                }
                RenderCommand::TopAction(RenderTopActionCommand::OpenPresetPicker) => {
                    self.open_preset_picker(ctx);
                }
                RenderCommand::TopAction(RenderTopActionCommand::OpenHelp) => {
                    self.shell.ui.help_open = true;
                }
                RenderCommand::FileListDialog(RenderFileListDialogCommand::ConfirmCacheOnly) => {
                    self.confirm_pending_filelist_cache_only();
                }
                RenderCommand::FileListDialog(
                    RenderFileListDialogCommand::ConfirmReplaceTextWithCache(id),
                ) => {
                    self.confirm_replace_text_with_cache(id);
                }
                RenderCommand::FileListDialog(RenderFileListDialogCommand::ConfirmOverwrite) => {
                    self.confirm_pending_filelist_overwrite();
                }
                RenderCommand::FileListDialog(RenderFileListDialogCommand::CancelOverwrite) => {
                    self.cancel_pending_filelist_overwrite();
                }
                RenderCommand::FileListDialog(
                    RenderFileListDialogCommand::ConfirmAncestorPropagation,
                ) => {
                    self.confirm_pending_filelist_ancestor_propagation();
                }
                RenderCommand::FileListDialog(
                    RenderFileListDialogCommand::SkipAncestorPropagation,
                ) => {
                    self.skip_pending_filelist_ancestor_propagation();
                }
                RenderCommand::FileListDialog(
                    RenderFileListDialogCommand::CancelAncestorConfirmation,
                ) => {
                    self.cancel_pending_filelist_ancestor_confirmation();
                }
                RenderCommand::FileListDialog(RenderFileListDialogCommand::ConfirmUseWalker) => {
                    self.confirm_pending_filelist_use_walker();
                }
                RenderCommand::FileListDialog(RenderFileListDialogCommand::CancelUseWalker) => {
                    self.cancel_pending_filelist_use_walker();
                }
                RenderCommand::UpdateDialog(RenderUpdateDialogCommand::StartInstall) => {
                    self.start_update_install();
                    ctx.request_repaint();
                }
                RenderCommand::UpdateDialog(
                    RenderUpdateDialogCommand::SkipPromptUntilNextVersion,
                ) => {
                    self.skip_update_prompt_until_next_version();
                }
                RenderCommand::UpdateDialog(RenderUpdateDialogCommand::DismissPrompt) => {
                    self.dismiss_update_prompt();
                }
                RenderCommand::UpdateDialog(RenderUpdateDialogCommand::SuppressCheckFailures) => {
                    self.suppress_update_check_failures();
                }
                RenderCommand::UpdateDialog(RenderUpdateDialogCommand::DismissCheckFailure) => {
                    self.dismiss_update_check_failure();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::AddInput) => {
                    self.add_manage_root_list_input();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::BrowseAndAdd) => {
                    self.browse_for_manage_root_list();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::StartEdit) => {
                    self.start_editing_manage_root_list_item();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::SaveEdit) => {
                    self.save_manage_root_list_edit();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::CancelEdit) => {
                    self.cancel_manage_root_list_edit();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::EnterRemoveMode) => {
                    self.enter_manage_root_list_remove_mode();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::RemoveSelected) => {
                    self.remove_selected_manage_root_list_items();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::CancelRemoveMode) => {
                    self.cancel_manage_root_list_remove_mode();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::Apply) => {
                    self.apply_manage_root_list_changes();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::Ok) => {
                    self.confirm_manage_root_list_changes();
                }
                RenderCommand::RootListDialog(RenderRootListDialogCommand::Cancel) => {
                    self.cancel_manage_root_list();
                }
                RenderCommand::TabAfterEdit(command, edits) => {
                    let source = self.current_tab_id();
                    self.dispatch_tab_bar_command(command);
                    if let Some(tab) = self.current_tab_id().filter(|_| !edits.is_empty()) {
                        if Some(tab) != source {
                            // Do not apply the source cursor/selection to a different query.
                            egui::text_edit::TextEditState::default()
                                .store(ctx, self.shell.ui.query_input_id);
                        }
                        self.shell.ui.pending_tab_edits = Some((tab, edits));
                        ctx.request_repaint();
                    }
                }
                RenderCommand::FinishTabRename { tab_id, draft } => {
                    if self.current_tab_id() == Some(tab_id) {
                        if let Some(draft) = draft {
                            self.rename_tab(tab_id, &draft);
                        }
                        // Restore the query once the modal no longer owns its layer.
                        self.request_focus_query();
                        ctx.request_repaint();
                    }
                }
                RenderCommand::TabBar(command) => {
                    let source = self.current_tab_id();
                    let composing = self.query_composing(ctx);
                    self.dispatch_tab_bar_command(command);
                    if composing && self.current_tab_id() != source {
                        // The query widget ID is shared. The former preedit
                        // selection must not replace text on the next tab.
                        ctx.memory_mut(|m| m.interrupt_ime());
                        egui::text_edit::TextEditState::default()
                            .store(ctx, self.shell.ui.query_input_id);
                    }
                }
            }
        }
    }

    pub(super) fn dispatch_tab_bar_command(&mut self, command: RenderTabBarCommand) {
        use RenderTabBarCommand::*;
        match command {
            CreateNewTab => self.create_new_tab(),
            RestoreClosedTab => self.restore_recently_closed_tab(),
            CloseActiveTab => self.close_active_tab(),
            NextTab => self.activate_next_tab(),
            PreviousTab => self.activate_previous_tab(),
            NumberedTab(number) => self.activate_tab_shortcut(number),
            SetTabProtection { tab_id, protected } => self.set_tab_protected(tab_id, protected),
            CloseTab(index) => self.close_tab_index(index),
            MoveTab {
                from_index,
                to_index,
            } => self.move_tab(from_index, to_index),
            SwitchToTab(index) => self.switch_to_tab_index(index),
            RenameTab(tab_id) => self.start_tab_rename(tab_id),
            SetTabAccent { tab_id, accent } => {
                if let Some(index) = self.find_tab_index_by_id(tab_id) {
                    self.set_tab_accent(index, accent);
                }
            }
        }
    }
}

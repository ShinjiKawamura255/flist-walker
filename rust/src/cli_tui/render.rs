use super::state::{
    FileListConfirmation, HelpContext, HistoryOverlay, OptionsOverlay, RootPicker, SortPicker,
    TuiState, SORT_MODES,
};
use super::{preview_visible_for_size, tui_path_label};
use crate::query::{CompiledQuery, QueryOptions};
use crate::ui_model::display_path_with_mode;
use anyhow::Result;
use crossterm::cursor::MoveTo;
use crossterm::style::{Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor};
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use crossterm::{execute, queue};
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct HighlightCache {
    scope: Option<(String, QueryOptions, Option<CompiledQuery>)>,
}

impl HighlightCache {
    fn get(&mut self, query: &str, options: QueryOptions) -> Option<&CompiledQuery> {
        if query.trim().is_empty() {
            return None;
        }
        if self
            .scope
            .as_ref()
            .is_none_or(|(text, flags, _)| text != query || *flags != options)
        {
            self.scope = Some((
                query.to_owned(),
                options,
                CompiledQuery::compile(query, options).ok(),
            ));
        }
        self.scope.as_ref()?.2.as_ref()
    }
}

pub(super) fn normal_help_line(sort: crate::search::SearchSortMode, width: usize) -> String {
    clip_to_width(
        &format!(
            "F1 Help | Enter select | F7 Presets | F2 options | F3 {} | Alt+P preview | Esc cancel",
            sort.label()
        ),
        width,
    )
}

// A line is a complete, style-balanced payload. Columns count display cells,
// not UTF-8 bytes or ANSI commands.
#[derive(Default, PartialEq)]
struct Line {
    data: Vec<u8>,
    columns: usize,
}

pub(super) trait Rows {
    fn at(&mut self, x: u16, y: u16, columns: usize) -> io::Result<&mut Vec<u8>>;

    fn text(&mut self, y: u16, value: &str) -> io::Result<()> {
        self.at(0, y, cells(value))?
            .extend_from_slice(value.as_bytes());
        Ok(())
    }

    fn heading(&mut self, x: u16, y: u16, value: &str) -> io::Result<()> {
        let out = self.at(x, y, cells(value))?;
        queue!(
            out,
            SetAttribute(Attribute::Bold),
            Print(value),
            SetAttribute(Attribute::Reset)
        )
    }

    fn hint(&mut self, y: u16, value: &str, color: bool) -> io::Result<()> {
        if !color {
            return self.text(y, value);
        }
        let out = self.at(0, y, cells(value))?;
        queue!(
            out,
            SetForegroundColor(Color::DarkGrey),
            Print(value),
            ResetColor
        )
    }
}

fn cells(text: &str) -> usize {
    text.width()
}

// Standalone renderer tests inspect cursor coordinates and terminal styles.
#[cfg(test)]
impl Rows for Vec<u8> {
    fn at(&mut self, x: u16, y: u16, _: usize) -> io::Result<&mut Vec<u8>> {
        queue!(self, MoveTo(x, y))?;
        Ok(self)
    }
}

#[derive(Default)]
struct Frame {
    lines: Vec<[Line; 2]>,
    preview_x: Option<u16>,
    overlay: bool,
}

impl Rows for Frame {
    fn at(&mut self, x: u16, y: u16, columns: usize) -> io::Result<&mut Vec<u8>> {
        if x != 0 {
            self.preview_x = Some(x);
        }
        let line = &mut self.lines[y as usize][usize::from(x != 0)];
        line.columns = columns;
        Ok(&mut line.data)
    }
}

#[derive(Default)]
pub(super) struct DisplayCache {
    size: Option<(u16, u16)>,
    previous: Frame,
    next: Frame,
    payload: Vec<u8>,
}

impl DisplayCache {
    pub(super) fn invalidate(&mut self) {
        self.size = None;
    }

    pub(super) fn draw_at<W: Write>(
        &mut self,
        output: &mut W,
        state: &mut TuiState,
        color: bool,
        width: u16,
        height: u16,
    ) -> Result<()> {
        if width == 0 || height == 0 {
            self.invalidate();
            return Ok(());
        }
        self.next
            .lines
            .resize_with(height as usize, Default::default);
        self.next.preview_x = None;
        self.next.overlay = state.filelist_failure.is_some()
            || state.preset_modal.is_some()
            || state.help.is_some()
            || state.options_overlay.is_some()
            || state.sort_picker.is_some()
            || state.root_picker.is_some()
            || state.filelist_confirmation.is_some()
            || state.history.is_some();
        for line in self.next.lines.iter_mut().flatten() {
            line.data.clear();
            line.columns = 0;
        }
        render_at(&mut self.next, state, color, width, height)?;
        let full = self.size != Some((width, height))
            || self.next.preview_x != self.previous.preview_x
            || (self.next.overlay && !self.previous.overlay);
        self.payload.clear();
        queue!(self.payload, BeginSynchronizedUpdate)?;
        let start = self.payload.len();
        if full {
            queue!(self.payload, Clear(ClearType::All))?;
        }
        let blank = Line::default();
        for (y, panes) in self.next.lines.iter().enumerate() {
            for (pane, line) in panes.iter().enumerate() {
                let old = if full {
                    &blank
                } else {
                    &self.previous.lines[y][pane]
                };
                if line == old {
                    continue;
                }
                let x = if pane == 0 {
                    0
                } else {
                    self.next.preview_x.expect("preview origin")
                };
                queue!(self.payload, MoveTo(x, y as u16))?;
                self.payload.extend_from_slice(&line.data);
                let tail = old.columns.saturating_sub(line.columns);
                self.payload.resize(self.payload.len() + tail, b' ');
            }
        }
        if self.payload.len() == start {
            return Ok(());
        }
        queue!(self.payload, EndSynchronizedUpdate)?;
        // A short write or failed flush makes the actual screen unknown.
        self.invalidate();
        if let Err(error) = output.write_all(&self.payload) {
            let _ = execute!(output, EndSynchronizedUpdate);
            return Err(error.into());
        }
        output.flush()?;
        std::mem::swap(&mut self.previous, &mut self.next);
        self.size = Some((width, height));
        Ok(())
    }
}

pub(super) fn render_at<W: Rows>(
    terminal_output: &mut W,
    state: &mut TuiState,
    color_enabled: bool,
    width: u16,
    height: u16,
) -> Result<()> {
    if let Some(error) = &state.filelist_failure {
        state.filelist_failure_scroll =
            render_filelist_failure(terminal_output, state, error, width, height)?;
        return Ok(());
    }
    let preview_visible = preview_visible_for_size(state.preview_preferred, width, height);
    state.preview_visible = preview_visible;
    if !preview_visible {
        state.clear_preview();
    }
    let list_width = if preview_visible {
        width.saturating_mul(3).saturating_div(5).max(1)
    } else {
        width
    };
    let visible = if state.history.is_some() {
        height.saturating_sub(3) as usize
    } else {
        height.saturating_sub(4) as usize
    };
    // Reserve two markers, an ellipsis and a full-width path character.
    state.viewport_rows = if list_width < 5 { 0 } else { visible };
    state.ensure_selection_visible();
    if let Some(modal) = &state.preset_modal {
        super::presets::render_presets(
            terminal_output,
            modal,
            state.pending_preset.is_some(),
            state.emacs_keybindings_enabled,
            width,
            height,
        )?;
    } else if let Some(context) = state.help {
        render_help_overlay(
            terminal_output,
            context,
            state.emacs_keybindings_enabled,
            state.history_enabled,
            width,
            height,
            &mut state.help_scroll,
        )?;
    } else if let Some(options_overlay) = state.options_overlay.as_ref() {
        render_options_overlay(
            terminal_output,
            options_overlay,
            state.emacs_keybindings_enabled,
            width,
            height,
        )?;
    } else if let Some(sort_picker) = state.sort_picker.as_ref() {
        render_sort_picker(
            terminal_output,
            sort_picker,
            state.emacs_keybindings_enabled,
            width,
            height,
        )?;
    } else if let Some(root_picker) = state.root_picker.as_ref() {
        render_root_picker(
            terminal_output,
            root_picker,
            &state.saved_roots,
            state.emacs_keybindings_enabled,
            width,
            height,
        )?;
    } else if let Some(confirmation) = state.filelist_confirmation.as_ref() {
        render_filelist_confirmation(
            terminal_output,
            confirmation,
            state.emacs_keybindings_enabled,
            width,
            height,
        )?;
    } else if let Some(history) = state.history.as_ref() {
        render_history_overlay(
            terminal_output,
            history,
            state.emacs_keybindings_enabled,
            width,
            height,
            color_enabled,
        )?;
    } else {
        let start = state.offset.min(state.results.len());
        let title = if state.pinned.is_empty() {
            "FlistWalker CLI".to_owned()
        } else {
            let total = state.pinned.len();
            let hidden = state.hidden_pins;
            let full = format!("Enter: {total} pins ({hidden} hidden)");
            if full.len() <= list_width as usize {
                full
            } else {
                format!("Enter {total} / {hidden} hidden")
            }
        };
        let title = if list_width < 5 {
            "↔5"
        } else if state.viewport_rows == 0 {
            "Enlarge terminal to show results"
        } else {
            &title
        };
        terminal_output.heading(0, 0, &clip_to_width(title, list_width as usize))?;
        if height > 1 {
            terminal_output.text(1, &query_line_for_width(state, list_width as usize))?;
        }
        if height > 2 {
            let status = state.status_for_width(list_width as usize);
            terminal_output.hint(2, &status, color_enabled)?;
        }
        if height > 3 {
            let help = normal_help_line(state.sort_mode, list_width as usize);
            terminal_output.hint(3, &help, color_enabled)?;
        }
        let compiled = if color_enabled {
            state.highlight.get(
                &state.query,
                QueryOptions {
                    use_regex: state.runtime_options.regex,
                    ignore_case: state.runtime_options.ignore_case,
                },
            )
        } else {
            None
        };
        let rows = &state.results[start..state.results.len().min(start + state.viewport_rows)];
        let labels =
            visible_result_labels(rows, &state.root, list_width.saturating_sub(2) as usize);
        for (row, ((path, _score), label)) in rows.iter().zip(labels).enumerate() {
            let is_selected = start + row == state.selected;
            let is_pinned = state.pinned.contains(path);
            let marker = match (is_selected, is_pinned) {
                (true, true) => "*>",
                (true, false) => "> ",
                (false, true) => "* ",
                (false, false) => "  ",
            };
            let positions = compiled
                .map(|query| {
                    crate::ui_model::match_positions_with_kind(
                        path,
                        &state.root,
                        query,
                        true,
                        state
                            .results
                            .row_directories
                            .get(start + row)
                            .copied()
                            .flatten(),
                    )
                })
                .unwrap_or_default();
            print_result_label(
                terminal_output,
                (row + 4) as u16,
                marker,
                label,
                &positions,
                list_width,
                color_enabled,
            )?;
        }
        if preview_visible {
            render_preview_pane(terminal_output, state, list_width, width, height)?;
        }
    }
    Ok(())
}

pub(super) fn render_filelist_failure<W: Rows>(
    output: &mut W,
    state: &TuiState,
    error: &str,
    width: u16,
    height: u16,
) -> Result<usize> {
    use super::state::PendingFileListIntent;
    let retry = match &state.pending_filelist_intent {
        Some(PendingFileListIntent::SwitchRoot(path)) => {
            format!("Enter: switch root to {}", tui_path_label(path))
        }
        Some(PendingFileListIntent::SelectOutput(output)) if output.pinned => {
            format!("Enter: accept {} pinned paths", output.paths.len())
        }
        Some(PendingFileListIntent::SelectOutput(output)) => output
            .paths
            .first()
            .map(|path| format!("Enter: accept {}", tui_path_label(path)))
            .unwrap_or_else(|| "No selection".into()),
        _ => "Enter: return to search".into(),
    };
    let mut rows = Vec::new();
    for line in [
        "FileList creation failed",
        "Up/Down: scroll | Esc: discard | Ctrl+C: exit",
    ]
    .into_iter()
    .chain(error.lines())
    .chain([retry.as_str()])
    {
        let mut rest = line;
        while !rest.is_empty() {
            let part = clip_to_width(rest, width as usize);
            if part.is_empty() {
                break;
            }
            rest = rest
                .char_indices()
                .nth(part.chars().count())
                .map_or("", |(i, _)| &rest[i..]);
            rows.push(part);
        }
    }
    let start = state
        .filelist_failure_scroll
        .min(rows.len().saturating_sub(height as usize));
    for (row, text) in rows.iter().skip(start).take(height as usize).enumerate() {
        output.text(row as u16, text)?;
    }
    Ok(start)
}

pub(super) fn render_filelist_confirmation<W: Rows>(
    terminal_output: &mut W,
    confirmation: &FileListConfirmation,
    emacs_keybindings_enabled: bool,
    width: u16,
    height: u16,
) -> Result<()> {
    let cancel_keys = overlay_cancel_keys(emacs_keybindings_enabled);
    let lines = match confirmation {
        FileListConfirmation::Mode {
            propagate_to_ancestors,
        } => vec![
            "Create FileList".to_string(),
            format!(
                "Up/Down/Space choose scope | Enter continue | {cancel_keys} cancel | Ctrl+C exit"
            ),
            format!(
                "> Scope: {}",
                if *propagate_to_ancestors {
                    "root and ancestors"
                } else {
                    "root only"
                }
            ),
            "No files are written until this confirmation is accepted.".to_string(),
        ],
        FileListConfirmation::Overwrite {
            propagate_to_ancestors,
            target,
        } => {
            let mut lines = Vec::new();
            let mut action = |verb: &str, name: &str| {
                let line = format!("{verb} {name}");
                if line.len() <= width as usize {
                    lines.push(line);
                } else {
                    lines.push(verb.to_owned());
                    if name.len() > width as usize {
                        if let Some((stem, extension)) = name.rsplit_once('.') {
                            lines.push(stem.to_owned());
                            lines.push(format!(".{extension}"));
                            return;
                        }
                    }
                    lines.push(name.to_owned());
                }
            };
            match target {
                super::protocol::RootFileList::Text(name) => {
                    action("Overwrite", &tui_path_label(name.as_ref()));
                }
                super::protocol::RootFileList::Cache => {
                    let prompt = "Overwrite FileList.cache and create FileList.txt?";
                    if prompt.len() <= width as usize {
                        lines.push(prompt.to_owned());
                    } else {
                        action("Overwrite", "FileList.cache");
                        action("Create", "FileList.txt");
                    }
                }
            }
            lines.push(if width < 16 {
                "Enter/Esc".to_string()
            } else if width < 30 {
                "Enter yes Esc no".to_string()
            } else {
                format!("Enter overwrite | {cancel_keys} cancel | Ctrl+C exit")
            });
            lines.push(format!(
                "Scope: {}",
                if *propagate_to_ancestors {
                    "root and ancestors"
                } else {
                    "root only"
                }
            ));
            lines.push("This is the final write confirmation.".to_string());
            lines
        }
    };
    for (row, line) in lines.into_iter().take(height as usize).enumerate() {
        terminal_output.text(row as u16, &clip_to_width(&line, width as usize))?;
    }
    Ok(())
}

pub(super) fn render_root_picker<W: Rows>(
    terminal_output: &mut W,
    picker: &RootPicker,
    roots: &[PathBuf],
    emacs_keybindings_enabled: bool,
    width: u16,
    height: u16,
) -> Result<()> {
    let cancel_keys = overlay_cancel_keys(emacs_keybindings_enabled);
    let lines = [
        "Saved roots".to_string(),
        format!("Enter switch | {cancel_keys} cancel | Ctrl+C exit | arrows/Page move"),
    ];
    for (row, line) in lines.iter().enumerate().take(height as usize) {
        terminal_output.text(row as u16, &clip_to_width(line, width as usize))?;
    }
    if roots.is_empty() {
        if height > 2 {
            terminal_output.text(
                2,
                &clip_to_width("No saved roots are available.", width as usize),
            )?;
        }
        return Ok(());
    }
    let visible = height.saturating_sub(2) as usize;
    let start = overlay_window_start(picker.selected, roots.len(), visible);
    for (row, (index, root)) in roots
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .enumerate()
    {
        let marker = if index == picker.selected { "> " } else { "  " };
        terminal_output.text(
            (row + 2) as u16,
            &clip_to_width(&format!("{marker}{}", tui_path_label(root)), width as usize),
        )?;
    }
    Ok(())
}

pub(super) fn render_options_overlay<W: Rows>(
    terminal_output: &mut W,
    overlay: &OptionsOverlay,
    emacs_keybindings_enabled: bool,
    width: u16,
    height: u16,
) -> Result<()> {
    let on_off = |value| if value { "on" } else { "off" };
    let cancel_keys = overlay_cancel_keys(emacs_keybindings_enabled);
    let lines = [
        "Options".to_string(),
        format!("Enter apply | {cancel_keys} cancel | Ctrl+C exit | arrows + Space change"),
        format!("Files: {}", on_off(overlay.draft.include_files)),
        format!("Folders: {}", on_off(overlay.draft.include_dirs)),
        format!("Regex: {}", on_off(overlay.draft.regex)),
        format!("Ignore Case: {}", on_off(overlay.draft.ignore_case)),
        format!("Ignore: {}", on_off(overlay.draft.ignore_enabled)),
        format!("Source: {}", overlay.draft.source.label()),
    ];
    for (row, line) in lines.iter().take(2).enumerate().take(height as usize) {
        terminal_output.text(row as u16, &clip_to_width(line, width as usize))?;
    }
    let option_rows = &lines[2..];
    let visible = height.saturating_sub(2) as usize;
    let start = overlay_window_start(overlay.selected, option_rows.len(), visible);
    for (row, (index, line)) in option_rows
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .enumerate()
    {
        let marker = if index == overlay.selected {
            "> "
        } else {
            "  "
        };
        terminal_output.text(
            (row + 2) as u16,
            &clip_to_width(&format!("{marker}{line}"), width as usize),
        )?;
    }
    Ok(())
}

pub(super) fn render_sort_picker<W: Rows>(
    terminal_output: &mut W,
    picker: &SortPicker,
    emacs_keybindings_enabled: bool,
    width: u16,
    height: u16,
) -> Result<()> {
    let cancel_keys = overlay_cancel_keys(emacs_keybindings_enabled);
    let heading = [
        "Sort results".to_string(),
        format!("Enter apply | {cancel_keys} cancel | Ctrl+C exit | arrows move"),
    ];
    for (row, line) in heading.into_iter().enumerate() {
        if row < height as usize {
            terminal_output.text(row as u16, &clip_to_width(&line, width as usize))?;
        }
    }
    let visible = height.saturating_sub(2) as usize;
    let start = overlay_window_start(picker.selected, SORT_MODES.len(), visible);
    for (row, (index, mode)) in SORT_MODES
        .iter()
        .enumerate()
        .skip(start)
        .take(visible)
        .enumerate()
    {
        let marker = if index == picker.selected { "> " } else { "  " };
        terminal_output.text(
            (row + 2) as u16,
            &clip_to_width(&format!("{marker}{}", mode.label()), width as usize),
        )?;
    }
    Ok(())
}

pub(super) fn overlay_window_start(selected: usize, total: usize, visible: usize) -> usize {
    if visible >= total {
        return 0;
    }
    let visible = visible.max(1);
    let before = visible / 2;
    selected
        .saturating_sub(before)
        .min(total.saturating_sub(visible))
}

pub(super) fn render_history_overlay<W: Rows>(
    terminal_output: &mut W,
    history: &HistoryOverlay,
    emacs_keybindings_enabled: bool,
    width: u16,
    height: u16,
    color_enabled: bool,
) -> Result<()> {
    terminal_output.heading(0, 0, &clip_to_width("History", width as usize))?;
    if height > 1 {
        terminal_output.text(
            1,
            &clip_to_width(&format!("Filter: {}", history.filter), width as usize),
        )?;
    }
    if height > 2 {
        let help = clip_to_width(
            &format!(
                "Enter apply | {} cancel | Ctrl+C exit | arrows/Page move",
                overlay_cancel_keys(emacs_keybindings_enabled)
            ),
            width as usize,
        );
        terminal_output.hint(2, &help, color_enabled)?;
    }
    let visible = height.saturating_sub(3) as usize;
    for (row, entry) in history
        .results
        .iter()
        .skip(history.offset)
        .take(visible)
        .enumerate()
    {
        let marker = if history.offset + row == history.selected {
            "> "
        } else {
            "  "
        };
        terminal_output.text(
            (row + 3) as u16,
            &clip_to_width(&format!("{marker}{entry}"), width as usize),
        )?;
    }
    Ok(())
}

pub(super) fn overlay_cancel_keys(emacs_keybindings_enabled: bool) -> &'static str {
    if emacs_keybindings_enabled {
        "Esc/Ctrl+G"
    } else {
        "Esc"
    }
}

pub(super) fn render_help_overlay<W: Rows>(
    terminal_output: &mut W,
    context: HelpContext,
    emacs_keybindings_enabled: bool,
    history_enabled: bool,
    width: u16,
    height: u16,
    scroll: &mut usize,
) -> Result<()> {
    let close_help = if emacs_keybindings_enabled {
        "Enter / Esc / Ctrl+G close help | Ctrl+C exit"
    } else {
        "Enter / Esc close help | Ctrl+C exit"
    };
    let lines: &[&str] = match context {
        HelpContext::Normal if emacs_keybindings_enabled => &[
            "Enter/Ctrl+J/Ctrl+M output | Tab/Shift+Tab/Ctrl+I pin",
            "arrows/Ctrl+P/Ctrl+N move | PageUp/Alt+V and PageDown/Ctrl+V",
            "Ctrl+O open current | Shift+Enter reveal current",
            if history_enabled {
                "Ctrl+G clear query and pins | Ctrl+R search history"
            } else {
                "Ctrl+G clear query and pins"
            },
            "F2 options | F3 sort | F4 roots | F5 refresh | F6 FileList | F7 presets | Alt+P preview | F1 help",
        ],
        HelpContext::Normal => &[
            "Enter output selection | Tab/Shift+Tab pin | arrows/Page move",
            "Emacs shortcuts disabled by runtime config",
            "Ctrl+O open current | Shift+Enter reveal current",
            "F2 options | F3 sort | F4 roots | F5 refresh | F6 FileList | F7 presets | Alt+P preview | F1 help",
        ],
        HelpContext::History => &[
            "History search is paused while help is open.",
            if emacs_keybindings_enabled {
                "Close help to use Enter, Esc/Ctrl+G, edit, or navigation."
            } else {
                "Close help to use Enter, Esc, edit, or navigation."
            },
        ],
        HelpContext::FileList => &[
            "FileList creation is settling; no result is accepted before it finishes.",
            if emacs_keybindings_enabled {
                "Enter selects after cancellation, F4 chooses a root, Esc/Ctrl+G/Ctrl+C exits after settlement."
            } else {
                "Enter selects after cancellation, F4 chooses a root, Esc/Ctrl+C exits after settlement."
            },
        ],
    };
    let width = usize::from(width).max(1);
    let height = usize::from(height);
    let mut rows = Vec::new();
    for line in std::iter::once(close_help).chain(lines.iter().copied()) {
        // Keep each shortcut with its description when it fits. These are
        // static ASCII help strings, never paths or user input.
        let mut rest = line;
        while rest.len() > width {
            let prefix = &rest[..width];
            let end = prefix
                .rfind(" |")
                .or_else(|| prefix.rfind(' '))
                .unwrap_or(width);
            rows.push(&rest[..end]);
            rest = rest[end..].trim_start_matches([' ', '|']);
        }
        rows.push(rest);
    }
    let visible = height.saturating_sub(1);
    let last = rows.len().saturating_sub(visible);
    *scroll = (*scroll).min(last);
    if height > 0 {
        let title = if last > 0 {
            "Help | Up/Down scroll | Esc close"
        } else {
            "Help"
        };
        terminal_output.text(0, &clip_to_width(title, width))?;
    }
    for (row, line) in rows.into_iter().skip(*scroll).take(visible).enumerate() {
        terminal_output.text(row as u16 + 1, line)?;
    }
    Ok(())
}

pub(super) fn render_preview_pane<W: Rows>(
    terminal_output: &mut W,
    state: &TuiState,
    list_width: u16,
    terminal_width: u16,
    terminal_height: u16,
) -> Result<()> {
    let x = list_width.saturating_add(1);
    let pane_width = terminal_width.saturating_sub(x);
    if pane_width == 0 {
        return Ok(());
    }
    terminal_output.heading(x, 0, &clip_to_width("Preview", pane_width as usize))?;
    for (index, line) in state
        .preview
        .lines()
        .take(terminal_height.saturating_sub(1) as usize)
        .enumerate()
    {
        let text = clip_to_width(line, pane_width as usize);
        terminal_output
            .at(x, (index + 1) as u16, cells(&text))?
            .extend_from_slice(text.as_bytes());
    }
    Ok(())
}

struct ResultLabel {
    text: String,
    gap: Option<(usize, usize)>,
    skipped: usize,
    inner_gaps: Vec<(usize, usize)>,
}

// Compare only visible labels. When clipping hides the difference, start
// just before the distinguishing grapheme and keep the filename at the end.
fn visible_result_labels(
    rows: &[(PathBuf, f64)],
    root: &std::path::Path,
    width: usize,
) -> Vec<ResultLabel> {
    let mut labels = Vec::with_capacity(rows.len());
    let mut clipped = Vec::new();
    for (index, (path, _)) in rows.iter().enumerate() {
        let display = display_path_with_mode(path, root, true);
        let (text, gap) = result_label(&display, width);
        if gap.is_some() {
            clipped.push((index, display));
        }
        labels.push(ResultLabel {
            text,
            gap,
            skipped: 0,
            inner_gaps: Vec::new(),
        });
    }
    if width < 5 {
        return labels;
    }
    clipped.sort_unstable_by(|(i, a), (j, b)| {
        labels[*i].text.cmp(&labels[*j].text).then_with(|| a.cmp(b))
    });
    let mut remaining = clipped.as_slice();
    while let Some((i, _)) = remaining.first() {
        let count = remaining
            .iter()
            .take_while(|(j, _)| labels[*j].text == labels[*i].text)
            .count();
        let (group, rest) = remaining.split_at(count);
        remaining = rest;
        if count > 1 {
            distinguish_group(group, &mut labels, width);
        }
    }
    labels
}

// The shortest adjacent common prefix splits a sorted group into branches.
// Find their offsets before losing earlier distinctions to clipping.
fn distinguish_group(group: &[(usize, String)], labels: &mut [ResultLabel], width: usize) {
    let prefixes: Vec<_> = group
        .windows(2)
        .map(|pair| {
            let (a, b) = (&pair[0].1, &pair[1].1);
            if a == b {
                return usize::MAX;
            }
            a.graphemes(true)
                .zip(b.graphemes(true))
                .take_while(|(a, b)| a == b)
                .map(|(g, _)| g.len())
                .sum::<usize>()
        })
        .collect();
    let mut offsets = vec![Vec::new(); group.len()];
    let mut pending = Vec::with_capacity(group.len());
    pending.push(0..group.len());
    while let Some(range) = pending.pop() {
        let splits = &prefixes[range.start..range.end - 1];
        let first = *splits.iter().min().expect("two or more paths");
        if first == usize::MAX || offsets[range.start].len() >= width {
            continue;
        }
        for row in &mut offsets[range.clone()] {
            row.push(first);
        }
        let mut start = range.start;
        for (i, &shared) in splits.iter().enumerate() {
            if shared == first {
                let end = range.start + i + 1;
                if end - start > 1 {
                    pending.push(start..end);
                }
                start = end;
            }
        }
        if range.end - start > 1 {
            pending.push(start..range.end);
        }
    }
    for ((index, path), diffs) in group.iter().zip(offsets) {
        if let Some((&first, later)) = diffs.split_first() {
            labels[*index] = focus_differences(path, first, later, width);
        }
    }
}

fn focus_differences(path: &str, first: usize, later: &[usize], width: usize) -> ResultLabel {
    // Retain some context within the component and reserve a wide character.
    let mut budget = ((width - 2) / 3).saturating_sub(2).min(4);
    let start = path[..first]
        .grapheme_indices(true)
        .rev()
        .take_while(|(_, g)| !matches!(*g, "/" | "\\"))
        .map_while(|(byte, g)| {
            budget = budget.checked_sub(cluster_width(g))?;
            Some(byte)
        })
        .last()
        .unwrap_or(first);
    let skipped = path[..start].chars().count();
    let mut available = width - usize::from(skipped > 0);
    let mut text = String::new();
    let mut inner_gaps = Vec::new();
    let mut offset = 0;
    let mut cursor = start;
    for &next in later {
        let segment = &path[cursor..next];
        let mut keep = clip_to_width(segment, 9);
        if let Some(separator) = keep.find(['/', '\\']) {
            keep.truncate(separator + 1);
        }
        let chars = segment.chars().count();
        let omitted = keep.chars().count() < chars;
        let used = cells(&keep) + usize::from(omitted);
        // Leave room for the next distinction and the filename.
        if used + 10 > available {
            break;
        }
        text.push_str(&keep);
        offset += chars;
        if omitted {
            inner_gaps.push((text.len(), offset));
            text.push('…');
        }
        cursor = next;
        available -= used;
    }
    let (tail, gap) = result_label(&path[cursor..], available);
    let gap = gap.map(|(byte, resume)| (text.len() + byte, offset + resume));
    text.push_str(&tail);
    ResultLabel {
        text,
        gap,
        skipped,
        inner_gaps,
    }
}

#[cfg(test)]
pub(super) fn print_highlighted<W: Rows>(
    terminal_output: &mut W,
    row: u16,
    marker: &str,
    text: &str,
    positions: &HashSet<usize>,
    width: u16,
    color_enabled: bool,
) -> Result<()> {
    let (text, gap) = result_label(text, width.saturating_sub(2) as usize);
    print_result_label(
        terminal_output,
        row,
        marker,
        ResultLabel {
            text,
            gap,
            skipped: 0,
            inner_gaps: Vec::new(),
        },
        positions,
        width,
        color_enabled,
    )
}

fn print_result_label<W: Rows>(
    terminal_output: &mut W,
    row: u16,
    marker: &str,
    label: ResultLabel,
    positions: &HashSet<usize>,
    width: u16,
    color_enabled: bool,
) -> Result<()> {
    let marker = clip_to_width(marker, width as usize);
    let ResultLabel {
        text,
        gap,
        skipped,
        inner_gaps,
    } = label;
    let terminal_output = terminal_output.at(
        0,
        row,
        cells(&marker) + cells(&text) + usize::from(skipped > 0),
    )?;
    terminal_output.extend_from_slice(marker.as_bytes());
    if skipped > 0 {
        terminal_output.extend_from_slice("…".as_bytes());
    }
    if !color_enabled || positions.is_empty() {
        terminal_output.extend_from_slice(text.as_bytes());
        return Ok(());
    }
    let mut highlighted = false;
    let mut offset = skipped;
    let mut gaps = inner_gaps.into_iter().chain(gap).peekable();
    for (byte, cluster) in text.grapheme_indices(true) {
        let end = offset + cluster.chars().count();
        let next = if let Some((_, resume)) = gaps.next_if(|(at, _)| *at == byte) {
            offset = skipped + resume;
            false
        } else {
            let hit = (offset..end).any(|i| positions.contains(&i));
            offset = end;
            hit
        };
        if next != highlighted {
            if next {
                queue!(terminal_output, SetForegroundColor(Color::Yellow))?;
            } else {
                queue!(terminal_output, ResetColor)?;
            }
            highlighted = next;
        }
        terminal_output.extend_from_slice(cluster.as_bytes());
    }
    if highlighted {
        queue!(terminal_output, ResetColor)?;
    }
    Ok(())
}

// The gap maps the ellipsis byte in the rendered label to the original
// character offset of the suffix used by the query highlighter.
fn result_label(path: &str, width: usize) -> (String, Option<(usize, usize)>) {
    if width < 2 || path.len() <= width {
        return (clip_to_width(path, width), None);
    }
    let safe;
    let path = if path.chars().any(char::is_control) {
        safe = path.chars().map(terminal_safe_char).collect::<String>();
        safe.as_str()
    } else {
        path
    };
    if !path.is_ascii() && cells(path) <= width {
        return (path.to_owned(), None);
    }
    let mut label = clip_to_width(path, (width - 1) / 3);
    let mut budget = width - 1 - cells(&label);
    let mut start = path.len();
    for (byte, cluster) in path.grapheme_indices(true).rev() {
        let Some(left) = budget.checked_sub(cluster_width(cluster)) else {
            break;
        };
        start = byte;
        budget = left;
    }
    let gap = (label.len(), path[..start].chars().count());
    label.push('…');
    label.push_str(&path[start..]);
    (label, Some(gap))
}

// Count control replacements as printed cells, including both halves of CRLF.
fn cluster_width(cluster: &str) -> usize {
    if cluster.starts_with(char::is_control) {
        cluster.chars().count()
    } else {
        cells(cluster)
    }
}

pub(super) fn clip_to_width(text: &str, width: usize) -> String {
    // UTF-8 byte length bounds the printed width of control-free text.
    // Most visible paths fit without scanning for grapheme boundaries.
    if text.len() <= width && !text.chars().any(char::is_control) {
        return text.to_owned();
    }
    if text.is_ascii() {
        return text[..text.len().min(width)]
            .chars()
            .map(terminal_safe_char)
            .collect();
    }
    let mut remaining = width;
    let mut result = String::new();
    for cluster in text.graphemes(true) {
        let Some(rest) = remaining.checked_sub(cluster_width(cluster)) else {
            break;
        };
        result.extend(cluster.chars().map(terminal_safe_char));
        remaining = rest;
    }
    result
}

pub(super) fn terminal_safe_char(ch: char) -> char {
    if ch.is_control() {
        '�'
    } else {
        ch
    }
}

pub(super) fn query_line_for_width(state: &TuiState, width: usize) -> String {
    let mut line = clip_to_width("> ", width);
    let Some(mut budget) = width.checked_sub(cells(&line) + 1) else {
        return line;
    };
    let cursor = crate::text_editing::char_to_byte_index(&state.query, state.query_cursor);
    let (left, right) = state.query.split_at(cursor);
    let mut start = left.len();
    for (index, cluster) in left.grapheme_indices(true).rev() {
        let Some(rest) = budget.checked_sub(cluster_width(cluster)) else {
            break;
        };
        start = index;
        budget = rest;
    }
    line.extend(left[start..].chars().map(terminal_safe_char));
    line.push('│');
    line.push_str(&clip_to_width(right, budget));
    line
}

use super::super::FlistWalkerApp;
use crate::text_editing::{char_count, insert_at_char, remove_char_range, selected_char_range};
use eframe::egui;

impl FlistWalkerApp {
    // TextEdit puts preedit text directly into the live search buffer. Keep
    // the last committed text until a commit or an explicit empty preedit.
    pub(in crate::app) fn finish_query_ime_frame(
        &mut self,
        before_widget: &str,
        dirty_before: Option<std::time::Instant>,
        output: &mut egui::text_edit::TextEditOutput,
        events: &[egui::Event],
    ) {
        use egui::{
            text::{CCursor, CCursorRange},
            Event, ImeEvent,
        };
        if !output.response.has_focus() {
            if let Some(cursor) = self.cancel_query_preedit() {
                // egui keeps the cursor's IME purpose private. Restore a
                // normal selection so a delayed empty commit cannot erase it.
                let undoer = output.state.undoer();
                output.state = egui::text_edit::TextEditState::default();
                output.state.set_undoer(undoer);
                output.state.cursor.set_char_range(Some(cursor));
                output
                    .state
                    .clone()
                    .store(&output.response.ctx, output.response.id);
            }
            return;
        }
        if !self.shell.ui.ime_composition_active {
            self.shell.ui.query_preedit = None;
            return;
        }
        let tab_id = self.current_tab_id();
        if self
            .shell
            .ui
            .query_preedit
            .as_ref()
            .is_some_and(|draft| draft.tab_id != tab_id || draft.displayed != before_widget)
        {
            self.shell.ui.query_preedit = None;
            self.shell.ui.ime_composition_active = false;
            return;
        }
        let Some((last, preedit)) =
            events
                .iter()
                .enumerate()
                .rev()
                .find_map(|(i, event)| match event {
                    Event::Ime(ImeEvent::Preedit { text, .. }) => Some((i, text)),
                    _ => None,
                })
        else {
            return;
        };
        // egui selects just the final preedit in character coordinates.
        // An earlier commit or text entry in the same pass is already part
        // of the new committed query, even in the middle of a selection.
        let displayed = &self.shell.runtime.query_state.query;
        let Some(range) = output
            .state
            .cursor
            .char_range()
            .filter(|r| r.slice_str(displayed) == preedit)
        else {
            return;
        };
        let span = range.as_sorted_char_range();
        let accepted = events[..last].iter().any(|event| {
            matches!(event,
            Event::Ime(ImeEvent::Commit(t)) | Event::Text(t) | Event::Paste(t) if !t.is_empty())
        });
        if accepted {
            let mut committed = displayed.clone();
            remove_char_range(&mut committed, span.start.0, span.end.0);
            self.shell.ui.query_preedit = Some(super::super::ui_state::QueryPreedit {
                tab_id,
                committed,
                cursor: CCursorRange::one(CCursor::new(span.start.0)),
                displayed: displayed.clone(),
                history_dirty_since: self.shell.runtime.query_state.query_history_dirty_since,
            });
        } else if let Some(draft) = &mut self.shell.ui.query_preedit {
            draft.displayed.clone_from(displayed);
        } else {
            let suffix_len = char_count(displayed).saturating_sub(span.end.0);
            let end = char_count(before_widget).saturating_sub(suffix_len);
            self.shell.ui.query_preedit = Some(super::super::ui_state::QueryPreedit {
                tab_id,
                committed: before_widget.to_owned(),
                cursor: CCursorRange::two(CCursor::new(span.start.0), CCursor::new(end)),
                displayed: displayed.clone(),
                history_dirty_since: dirty_before,
            });
        }
    }

    pub(in crate::app) fn cancel_query_preedit(&mut self) -> Option<egui::text::CCursorRange> {
        self.shell.ui.ime_composition_active = false;
        let draft = self.shell.ui.query_preedit.take()?;
        if draft.tab_id != self.current_tab_id()
            || draft.displayed != self.shell.runtime.query_state.query
        {
            return None;
        }
        self.shell.runtime.query_state.query = draft.committed;
        self.mark_query_edited();
        self.set_query_history_dirty_since(draft.history_dirty_since);
        self.update_results();
        Some(draft.cursor)
    }

    pub(in crate::app) fn process_query_input_events(
        &mut self,
        ctx: &egui::Context,
        events: &[egui::Event],
        query_focused: bool,
        text_changed_by_widget: bool,
        cursor_range: Option<egui::text::CCursorRange>,
    ) -> (bool, Option<usize>) {
        let mut changed = false;
        let mut saw_text_space = false;
        let mut saw_composition_update = false;
        let mut fallback_space: Option<char> = None;
        let mut saw_space_key = false;
        let mut composition_commit_text: Option<String> = None;
        let mut requested_full_space = false;
        let mut cursor_changed = false;
        let initial_cursor = cursor_range
            .map(|range| range.primary.index.0)
            .unwrap_or_else(|| char_count(&self.shell.runtime.query_state.query));
        let initial_anchor = cursor_range
            .map(|range| range.secondary.index.0)
            .unwrap_or(initial_cursor);
        let mut cursor = initial_cursor.min(char_count(&self.shell.runtime.query_state.query));
        let mut anchor = initial_anchor.min(char_count(&self.shell.runtime.query_state.query));

        for event in events {
            match event {
                egui::Event::Ime(_) if !query_focused => {}
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    let was_active = self.shell.ui.ime_composition_active;
                    self.shell.ui.ime_composition_active = !text.is_empty();
                    if !text.is_empty() {
                        if !was_active {
                            Self::append_window_trace("ime_composition_start", "active=true");
                        }
                        saw_composition_update = true;
                        Self::append_window_trace(
                            "ime_composition_update",
                            &format!("chars={}", text.chars().count()),
                        );
                    } else if was_active {
                        Self::append_window_trace("ime_composition_disabled", "active=false");
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    self.shell.ui.ime_composition_active = false;
                    Self::append_window_trace(
                        "ime_composition_end",
                        &format!(
                            "chars={} has_half={} has_full={}",
                            text.chars().count(),
                            text.contains(' '),
                            text.contains('\u{3000}')
                        ),
                    );
                    if !text.is_empty() {
                        composition_commit_text = Some(text.clone());
                        if text.contains(' ') || text.contains('\u{3000}') {
                            saw_text_space = true;
                        }
                    }
                }
                egui::Event::Text(text) if text.contains(' ') || text.contains('\u{3000}') => {
                    saw_text_space = true;
                    Self::append_window_trace(
                        "ime_text_space_seen",
                        &format!(
                            "has_half={} has_full={} chars={}",
                            text.contains(' '),
                            text.contains('\u{3000}'),
                            text.chars().count()
                        ),
                    );
                }
                egui::Event::Text(_) => {}
                egui::Event::Key {
                    key: egui::Key::Space,
                    pressed: true,
                    modifiers,
                    ..
                } if query_focused
                    && !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.command
                    && !modifiers.mac_cmd =>
                {
                    saw_space_key = true;
                    requested_full_space = modifiers.shift;
                    fallback_space = Some(' ');
                }
                _ => {}
            }
        }

        let space_down_now = ctx.input(|i| i.key_down(egui::Key::Space));
        let shift_down_now = ctx.input(|i| i.modifiers.shift);
        if query_focused
            && space_down_now
            && !self.shell.ui.prev_space_down
            && fallback_space.is_none()
        {
            requested_full_space = shift_down_now;
            fallback_space = Some(' ');
            saw_space_key = true;
            Self::append_window_trace(
                "ime_space_keydown_edge",
                &format!("shift={}", shift_down_now),
            );
        }
        self.shell.ui.prev_space_down = space_down_now;

        if let Some(commit_text) = composition_commit_text {
            if query_focused && !text_changed_by_widget {
                if let Some((start, end)) = selected_char_range(cursor, anchor) {
                    remove_char_range(&mut self.shell.runtime.query_state.query, start, end);
                    cursor = start;
                }
                insert_at_char(
                    &mut self.shell.runtime.query_state.query,
                    cursor,
                    &commit_text,
                );
                cursor += char_count(&commit_text);
                anchor = cursor;
                changed = true;
                cursor_changed = true;
                Self::append_window_trace(
                    "ime_composition_commit_fallback",
                    &format!(
                        "chars={} query_chars_after={}",
                        commit_text.chars().count(),
                        self.shell.runtime.query_state.query.chars().count()
                    ),
                );
            }
        } else if query_focused && text_changed_by_widget {
            Self::append_window_trace(
                "ime_composition_commit_widget_owned",
                &format!(
                    "query_chars_after={}",
                    self.shell.runtime.query_state.query.chars().count()
                ),
            );
        }

        if query_focused && !saw_text_space && !saw_composition_update {
            if let Some(space) = fallback_space {
                if let Some((start, end)) = selected_char_range(cursor, anchor) {
                    remove_char_range(&mut self.shell.runtime.query_state.query, start, end);
                    cursor = start;
                }
                // Keep IME fallback insertion at the caret instead of forcing tail append.
                insert_at_char(
                    &mut self.shell.runtime.query_state.query,
                    cursor,
                    &space.to_string(),
                );
                cursor += 1;
                changed = true;
                cursor_changed = true;
                Self::append_window_trace(
                    "ime_space_fallback_inserted",
                    &format!("kind={}", if space == '\u{3000}' { "full" } else { "half" }),
                );
            }
        } else if saw_space_key {
            Self::append_window_trace(
                "ime_space_fallback_skipped",
                &format!(
                    "focused={} widget_changed={} comp_active={} text_space={} comp_update={} requested_full={} fallback_present={}",
                    query_focused,
                    text_changed_by_widget,
                    self.shell.ui.ime_composition_active,
                    saw_text_space,
                    saw_composition_update,
                    requested_full_space,
                    fallback_space.is_some()
                ),
            );
        }

        (changed, cursor_changed.then_some(cursor))
    }
}

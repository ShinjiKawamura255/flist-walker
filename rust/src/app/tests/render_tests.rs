use super::*;

#[path = "text_geometry.rs"]
mod text_geometry;

#[path = "ctrl_a.rs"]
mod ctrl_a;

#[test]
fn query_search_hints_tooltip_uses_english_application_copy() {
    for tooltip in [
        FlistWalkerApp::SEARCH_HINTS_TOOLTIP,
        FlistWalkerApp::QUERY_HISTORY_SEARCH_TOOLTIP,
    ] {
        assert!(
            !tooltip
                .chars()
                .any(|character| ('\u{3040}'..='\u{30ff}').contains(&character)),
            "application tooltip copy must be English; file-derived text is rendered elsewhere"
        );
    }
}

#[test]
fn filelist_dialog_copy_uses_english_application_copy() {
    for line in FlistWalkerApp::filelist_use_walker_dialog_lines()
        .into_iter()
        .chain(FlistWalkerApp::filelist_ancestor_dialog_lines(false))
        .chain(FlistWalkerApp::filelist_ancestor_dialog_lines(true))
    {
        assert!(
            !line.chars().any(|character| {
                ('\u{3040}'..='\u{30ff}').contains(&character)
                    || ('\u{4e00}'..='\u{9fff}').contains(&character)
            }),
            "application dialog copy must be English; file-derived text is rendered elsewhere"
        );
    }
}

#[test]
fn tc202_regression_gui_renderers_never_use_raw_os_path_strings() {
    let app_source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/app");
    let mut production_sources = vec![
        app_source.join("render.rs"),
        app_source.join("render_panels.rs"),
        app_source.join("render_snapshot.rs"),
    ];
    for directory in ["render_dialogs", "render_panels"] {
        production_sources.extend(
            fs::read_dir(app_source.join(directory))
                .expect("read GUI renderer directory")
                .map(|entry| entry.expect("read GUI renderer entry").path())
                .filter(|path| path.extension().is_some_and(|extension| extension == "rs")),
        );
    }

    for path in production_sources {
        let source = fs::read_to_string(&path).expect("read production GUI renderer source");
        assert!(
            !source.contains(".display()") && !source.contains("to_string_lossy()"),
            "{} bypasses the shared GUI path display boundary",
            path.display()
        );
    }
}
use crate::updater::AutoUpdateAssets;

#[test]
fn regression_modal_singleline_fields_cannot_bypass_the_shared_emacs_adapter() {
    for (dialog, source) in [
        ("preset", include_str!("../render_dialogs/preset_picker.rs")),
        ("root list", include_str!("../render_dialogs/root_list.rs")),
        ("settings", include_str!("../render_dialogs/settings.rs")),
    ] {
        let compact = source.split_whitespace().collect::<String>();
        for bypass in ["TextEdit::singleline", "EmacsSinglelineOptions::new(None"] {
            assert!(
                !compact.contains(bypass),
                "{dialog} bypasses the adapter with {bypass}"
            );
        }
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_opted_in_ctrl_w_deletes_query_word_without_closing_tab() {
    let root = test_root("regression-ctrl-w-query-word-delete");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell.runtime.query_state.query = "alpha beta".to_string();
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.ctrl_w_deletes_word_in_query = true;
    let ctx = egui::Context::default();
    let query_input_id = app.shell.ui.query_input_id;

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(query_input_id));
        app.run_ui_frame(ui);
    });
    assert_eq!(app.shell.runtime.query_state.query, "alpha beta");
    let mut text_state = egui::widgets::text_edit::TextEditState::load(&ctx, query_input_id)
        .expect("query text edit state");
    text_state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new("alpha beta".chars().count()),
        )));
    text_state.store(&ctx, query_input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert_eq!(app.shell.runtime.query_state.query, "alpha ");
    assert_eq!(app.shell.runtime.query_state.kill_buffer, "beta");
    assert_eq!(app.shell.tabs.len(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_opted_in_ctrl_w_deletes_history_filter_word_without_closing_tab() {
    let root = test_root("regression-ctrl-w-history-filter-word-delete");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.ctrl_w_deletes_word_in_query = true;
    app.start_history_search();
    app.shell.runtime.query_state.history_search_query = "alpha beta".to_string();
    let ctx = egui::Context::default();
    let query_input_id = app.shell.ui.query_input_id;

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(query_input_id));
        app.run_ui_frame(ui);
    });
    let mut text_state = egui::widgets::text_edit::TextEditState::load(&ctx, query_input_id)
        .expect("history filter text edit state");
    text_state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new("alpha beta".chars().count()),
        )));
    text_state.store(&ctx, query_input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert_eq!(app.shell.runtime.query_state.history_search_query, "alpha ");
    assert_eq!(app.shell.runtime.query_state.kill_buffer, "beta");
    assert_eq!(app.shell.tabs.len(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn regression_opted_in_ctrl_w_during_ime_changes_neither_query_nor_tabs() {
    let root = test_root("regression-ctrl-w-ime-full-frame");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell.runtime.query_state.query = "変換 中".to_string();
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.ctrl_w_deletes_word_in_query = true;
    app.shell.ui.ime_composition_active = true;
    let ctx = egui::Context::default();
    let query_input_id = app.shell.ui.query_input_id;

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(query_input_id));
        app.run_ui_frame(ui);
    });
    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert_eq!(app.shell.runtime.query_state.query, "変換 中");
    assert_eq!(app.shell.tabs.len(), 2);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn results_renderer_processes_only_visible_rows_regression() {
    let root = test_root("visible-result-rows");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 20_000, String::new());
    app.shell.runtime.committed_for_test_mut().results = (0..10_000)
        .map(|index| (root.join(format!("item-{index:05}.txt")), 0.0))
        .collect();
    app.shell.runtime.committed_for_test_mut().total_match_count = app.shell.runtime.results.len();
    app.shell.runtime.committed_for_test_mut().current_row = Some(9_999);
    app.request_scroll_to_current();
    let ctx = egui::Context::default();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };

    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let first_frame = render_panels::take_result_render_probe();
    assert!(first_frame.rendered_rows.len() < 100);

    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let second_frame = render_panels::take_result_render_probe();
    assert!(!second_frame.rendered_rows.is_empty());
    assert!(second_frame.rendered_rows.len() < 100);
    assert!(
        second_frame.rendered_rows.contains(&9_999),
        "offscreen current row must be rendered after the scroll frame: {:?}",
        second_frame.rendered_rows
    );

    let visible_absolute_index = second_frame.rendered_rows[0];
    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::Click(
        visible_absolute_index,
    ));
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let click_frame = render_panels::take_result_render_probe();
    assert_eq!(app.shell.runtime.current_row, Some(visible_absolute_index));
    assert!(click_frame.action_rows.is_empty());

    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::DoubleClick(
        visible_absolute_index,
    ));
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let double_click_frame = render_panels::take_result_render_probe();
    assert_eq!(double_click_frame.action_rows, vec![visible_absolute_index]);
    assert_eq!(app.shell.runtime.current_row, Some(visible_absolute_index));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_single_step_selection_does_not_pin_current_row_to_viewport_top() {
    let root = test_root("regression-selection-keeps-viewport");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 20_000, String::new());
    app.shell.runtime.committed_for_test_mut().results = (0..10_000)
        .map(|index| (root.join(format!("item-{index:05}.txt")), 0.0))
        .collect();
    app.shell.runtime.committed_for_test_mut().total_match_count = app.shell.runtime.results.len();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let ctx = egui::Context::default();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        )),
        ..Default::default()
    };

    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let initial_frame = render_panels::take_result_render_probe();
    app.clear_scroll_to_current();
    assert!(initial_frame.rendered_rows.contains(&0));
    assert!(initial_frame.rendered_rows.contains(&1));

    app.move_row(1);
    render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
    let _ = ctx.run_ui(input(), |ui| {
        render_panels::render_results_list(&mut app, ui)
    });
    let moved_frame = render_panels::take_result_render_probe();

    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert!(
        moved_frame.rendered_rows.contains(&0),
        "a visible neighboring row must remain visible after one selection step: {:?}",
        moved_frame.rendered_rows
    );
    assert!(moved_frame.rendered_rows.contains(&1));
    let _ = fs::remove_dir_all(&root);
}

struct ResultsNavigationHarness {
    app: FlistWalkerApp,
    ctx: egui::Context,
    root: PathBuf,
    size: egui::Vec2,
    time: f64,
}

impl ResultsNavigationHarness {
    fn new(query_focused: bool) -> Self {
        let root = test_root("regression-results-cursor");
        fs::create_dir_all(&root).expect("create dir");
        let mut app = FlistWalkerApp::new(root.clone(), 20_000, String::new());
        app.shell.runtime.committed_for_test_mut().results = (0..10_000)
            .map(|index| (root.join(format!("item-{index:05}.txt")), 0.0))
            .collect();
        app.shell.runtime.committed_for_test_mut().total_match_count =
            app.shell.runtime.results.len();
        app.shell.runtime.committed_for_test_mut().current_row = Some(0);
        app.shell.runtime.emacs_keybindings_enabled = true;
        app.shell.ui.set_show_preview(false);
        app.clear_focus_query_request();
        let ctx = egui::Context::default();
        if query_focused {
            ctx.memory_mut(|memory| memory.request_focus(app.shell.ui.query_input_id));
        }
        Self {
            app,
            ctx,
            root,
            size: egui::vec2(1000.0, 700.0),
            time: 0.0,
        }
    }

    fn frame(
        &mut self,
        key: Option<(egui::Key, egui::Modifiers, bool)>,
    ) -> render_panels::ResultRenderProbe {
        self.time += 1.0 / 60.0;
        let modifiers = key.map_or(egui::Modifiers::NONE, |(_, modifiers, _)| modifiers);
        let events = key.map_or_else(Vec::new, |(key, modifiers, repeat)| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            }]
        });
        render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
        let _ = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                time: Some(self.time),
                modifiers,
                events,
                ..Default::default()
            },
            |ui| self.app.run_ui_frame(ui),
        );
        let probe = render_panels::take_result_render_probe();
        assert!(
            probe.rendered_rows.len() < 100,
            "navigation must keep rendering bounded"
        );
        assert!(
            !self.app.shell.ui.scroll_to_current(),
            "full frame must consume scroll request"
        );
        probe
    }

    fn settle(&mut self) -> render_panels::ResultRenderProbe {
        self.frame(None);
        self.frame(None);
        self.frame(None)
    }

    fn step(
        &mut self,
        before: &render_panels::ResultRenderProbe,
        down: bool,
        emacs: bool,
        repeat: bool,
    ) -> render_panels::ResultRenderProbe {
        let row = self.app.shell.runtime.current_row.expect("current row");
        let next = if down {
            (row + 1).min(9_999)
        } else {
            row.saturating_sub(1)
        };
        let current_rect = before
            .row_rects
            .iter()
            .find(|(index, _)| *index == row)
            .expect("current row rendered")
            .1;
        // Measure actual allocated rectangles, independently of the production offset formula.
        let stride = before.row_rects[1].1.top() - before.row_rects[0].1.top();
        let target = current_rect.translate(egui::vec2(0.0, (next as f32 - row as f32) * stride));
        let (id, offset, viewport) = before.scroll.expect("ScrollArea output");
        let required_delta = if target.top() < viewport.top() {
            target.top() - viewport.top()
        } else if target.bottom() > viewport.bottom() {
            target.bottom() - viewport.bottom()
        } else {
            0.0
        };
        let key = match (down, emacs) {
            (true, false) => egui::Key::ArrowDown,
            (false, false) => egui::Key::ArrowUp,
            (true, true) => egui::Key::N,
            (false, true) => egui::Key::P,
        };
        let modifiers = if emacs {
            emacs_shortcut_modifiers(false)
        } else {
            egui::Modifiers::NONE
        };
        let after = self.frame(Some((key, modifiers, repeat)));
        assert_eq!(
            self.app.shell.runtime.current_row,
            Some(next),
            "key={key:?}"
        );
        let (after_id, after_offset, after_viewport) = after.scroll.expect("ScrollArea output");
        assert_eq!(
            id, after_id,
            "Results ScrollArea identity must persist across frames"
        );
        // egui rounds widget coordinates to physical pixels.
        let pixel = 1.0 / self.ctx.pixels_per_point();
        assert!((after_offset.y - offset.y - required_delta).abs() <= pixel,
            "row={row}->{next}, key={key:?}, before={offset:?}, after={after_offset:?}, required_delta={required_delta}");
        let rect = after
            .row_rects
            .iter()
            .find(|(index, _)| *index == next)
            .expect("current row materialized")
            .1;
        assert!(rect.top() >= after_viewport.top() - pixel && rect.bottom() <= after_viewport.bottom() + pixel,
            "current row must be fully visible: row={next}, rect={rect:?}, viewport={after_viewport:?}");
        let idle = self.frame(None);
        assert_eq!(
            idle.scroll.expect("idle scroll").1,
            after_offset,
            "idle frame must not roll back navigation"
        );
        idle
    }
}

impl Drop for ResultsNavigationHarness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn tc_151_filelist_progress_does_not_animate_the_results_bar_on_every_frame() {
    let mut measure = ResultsNavigationHarness::new(false);
    let layout = measure.frame(None);
    let height = layout.scroll.unwrap().2.height().ceil();
    let stride = layout.row_rects[1].1.top() - layout.row_rects[0].1.top();
    let spacing = measure.ctx.global_style().spacing.item_spacing.y;
    let fit = ((height + spacing) / stride).floor() as usize;
    drop(measure);
    for total in [10_000, fit + 1] {
        let mut h = ResultsNavigationHarness::new(false);
        let page = h.app.shell.runtime.committed_for_test_mut();
        page.results.truncate(total);
        page.total_match_count = total;
        h.app.shell.indexing.in_progress = true;
        h.app.shell.indexing.build.index.source =
            IndexSource::FileList(h.root.join("FileList.txt"));
        // Let the layout measure the new rows, then advance only a fraction of
        // the normal fade. A live scrollbar should no longer request frames.
        h.ctx.global_style_mut(|style| style.animation_time = 0.5);
        let first = h.frame(None).scroll.unwrap();
        for _ in 0..3 {
            let next = h.frame(None).scroll.unwrap();
            assert_eq!((next.0, next.1), (first.0, first.1));
        }
        let causes = h.ctx.repaint_causes();
        assert!(
            !causes.iter().any(|c| c.file.ends_with("scroll_area.rs")),
            "rows={total}: {causes:?}"
        );
        assert_eq!(h.ctx.global_style().animation_time, 0.5);
        let frame = h.frame(None);
        h.step(&frame, true, false, false);
    }
}

#[test]
fn regression_results_cursor_round_trip_tracks_both_viewport_edges() {
    for query_focused in [false, true] {
        for emacs in [false, true] {
            let mut harness = ResultsNavigationHarness::new(query_focused);
            harness.app.shell.ui.set_show_preview(emacs);
            let mut frame = harness.settle();
            for step in 0..80 {
                frame = harness.step(&frame, true, emacs, step > 0);
            }
            assert!(frame.scroll.expect("scrolled").1.y > 0.0);
            for step in 0..80 {
                frame = harness.step(&frame, false, emacs, step > 0);
            }
            assert_eq!(frame.scroll.expect("top").1.y, 0.0);
            harness.step(&frame, false, emacs, true);
            assert_eq!(
                harness
                    .ctx
                    .memory(|memory| memory.has_focus(harness.app.shell.ui.query_input_id)),
                query_focused
            );
        }
    }
}

#[test]
fn regression_results_cursor_preserves_partial_scroll_after_resize() {
    let mut harness = ResultsNavigationHarness::new(true);
    let mut frame = harness.settle();
    for _ in 0..80 {
        frame = harness.step(&frame, true, false, true);
    }
    let (id, _, _) = frame.scroll.expect("scroll");
    let stride = frame.row_rects[1].1.top() - frame.row_rects[0].1.top();
    let mut state = egui::scroll_area::State::load(&harness.ctx, id)
        .expect("persisted actual ScrollArea state");
    state.offset.y += stride / 3.0;
    state.store(&harness.ctx, id);
    // A fractional wheel/scrollbar position followed by a taller viewport must survive reversal.
    harness.size = egui::vec2(1100.0, 800.0);
    frame = harness.settle();
    for _ in 0..40 {
        frame = harness.step(&frame, false, false, true);
    }
    harness.size = egui::vec2(900.0, 600.0);
    frame = harness.settle();
    for _ in 0..40 {
        frame = harness.step(&frame, true, false, true);
    }
}

#[test]
fn regression_results_cursor_clamps_at_list_ends_after_offscreen_jump() {
    let mut harness = ResultsNavigationHarness::new(false);
    harness.settle();
    let mut frame = harness.frame(Some((egui::Key::End, egui::Modifiers::NONE, false)));
    assert_eq!(harness.app.shell.runtime.current_row, Some(9_999));
    frame = harness.step(&frame, true, false, true);
    for _ in 0..40 {
        frame = harness.step(&frame, false, false, true);
    }
    frame = harness.frame(Some((egui::Key::Home, egui::Modifiers::NONE, false)));
    assert_eq!(harness.app.shell.runtime.current_row, Some(0));
    frame = harness.step(&frame, false, false, true);
    assert_eq!(frame.scroll.expect("top").1.y, 0.0);
}

fn test_render_update_candidate() -> UpdateCandidate {
    UpdateCandidate {
        current_version: "0.16.1".to_string(),
        target_version: "0.16.2".to_string(),
        release_url: "https://example.invalid/release".to_string(),
        support: UpdateSupport::Auto,
        auto_assets: Some(AutoUpdateAssets {
            asset_name: "flistwalker".to_string(),
            asset_url: "https://example.invalid/bin".to_string(),
            readme_asset_name: "README.txt".to_string(),
            readme_asset_url: "https://example.invalid/readme".to_string(),
            license_asset_name: "LICENSE.txt".to_string(),
            license_asset_url: "https://example.invalid/license".to_string(),
            notices_asset_name: "THIRD_PARTY_NOTICES.txt".to_string(),
            notices_asset_url: "https://example.invalid/notices".to_string(),
            checksum_url: "https://example.invalid/sums".to_string(),
            checksum_signature_url: "https://example.invalid/sums.sig".to_string(),
        }),
    }
}
use crate::app::render::{
    RenderCommand, RenderFileListDialogCommand, RenderHelpDialogCommand,
    RenderRootListDialogCommand, RenderTabBarCommand, RenderTopActionCommand,
    RenderUpdateDialogCommand,
};
use crate::app::render_theme;
use crate::app::{render_dialogs, render_panels};
use crate::entry::EntryDisplayKind;
use crate::search_catalog::{PresetEntryType, PresetSortMode, PresetSource, SearchPreset};
use crate::updater::UpdateCandidate;
use serde_json::json;
use std::collections::BTreeMap;

fn unmodified_key_event(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn filelist_use_walker_dialog_lines_are_stable() {
    let lines = FlistWalkerApp::filelist_use_walker_dialog_lines();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].contains("Walker indexing"));
    assert!(lines[1].contains("background Walker"));
}

#[test]
fn light_theme_root_list_validation_uses_the_error_color_for_text_and_outline() {
    let ctx = egui::Context::default();
    render_theme::apply_theme(&ctx, crate::runtime_config::ThemeMode::Light);
    let expected = ctx.style_of(egui::Theme::Light).visuals.error_fg_color;
    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        FlistWalkerApp::manage_root_list_text_edit(
            ui,
            &mut String::from("missing"),
            &mut String::new(),
            false,
            false,
            true,
            crate::app::render::EmacsSinglelineOptions::new(None, 160.0, None),
        );
        FlistWalkerApp::manage_root_list_error_label(ui, "Missing folder");
    });
    assert!(output.shapes.iter().any(|clipped| matches!(
        &clipped.shape,
        egui::Shape::Text(text) if text.galley.text() == "Error: Missing folder"
            && text.galley.job.sections[0].format.color == expected
    )));
    assert!(output.shapes.iter().any(|clipped| matches!(
        &clipped.shape, egui::Shape::Rect(rect) if rect.stroke.color == expected
    )));
}

#[test]
fn manage_root_list_action_button_rects_share_same_axis() {
    let row = egui::Rect::from_min_size(egui::pos2(8.4, 467.6), egui::vec2(700.0, 22.0));
    let rects = FlistWalkerApp::manage_root_list_action_button_rects(row, 22.0, 8.0);

    for rect in rects {
        assert_eq!(rect.top(), 468.0);
        assert_eq!(rect.bottom(), 490.0);
        assert_eq!(rect.height(), 22.0);
    }
    assert!(
        (rects[2].right() - row.right()).abs() <= 1.0,
        "Cancel anchors to the right edge"
    );
    assert_eq!(rects[1].left() - rects[0].left(), 80.0);
    assert_eq!(rects[2].left() - rects[1].left(), 80.0);
}

#[test]
fn tc_110_ignore_list_checkbox_click_requests_refresh_without_replacing_visible_snapshot() {
    let root = test_root("ignore-list-checkbox-refresh");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["ignored".to_string()].into());
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![
        file_entry(root.join("keep.txt")),
        file_entry(root.join("ignored.txt")),
    ]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);
    let visible_before = Arc::clone(&app.shell.runtime.entries);
    let ctx = egui::Context::default();
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2_000.0, 900.0));

    render_panels::force_ignore_list_checkbox_click();
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        },
        |ui| render_panels::render_top_panel(&mut app, ui),
    );

    assert!(app.shell.ui.ignore_list_enabled);
    rx.try_recv().expect("index request should be sent");
    assert!(Arc::ptr_eq(&app.shell.runtime.entries, &visible_before));
    assert!(app.shell.indexing.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_208_pending_index_finish_requests_next_frame_within_16ms() {
    let root = test_root("pending-index-finish-repaint");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.last_memory_sample = Instant::now();
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id: 77,
        source: IndexSource::Walker,
    });
    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |_| {});

    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.schedule_frame_repaint(ui.ctx());
    });
    let repaint_delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;

    assert!(
        repaint_delay <= Duration::from_millis(16),
        "pending terminal drain must keep rendering responsive: {repaint_delay:?}"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_180_unlimited_toggle_restores_all_and_reenables_at_depth_one() {
    let mut draft = 4;

    render_panels::update_max_depth_draft_for_unlimited(&mut draft, true);
    assert_eq!(draft, 0, "Unlimited must keep the all-depth sentinel");
    assert!(crate::indexer::MaxDepth::limited(draft)
        .unwrap_or_default()
        .is_unlimited());

    render_panels::update_max_depth_draft_for_unlimited(&mut draft, false);
    assert_eq!(draft, 1, "leaving Unlimited starts at the minimum depth");
}

#[test]
fn selectable_row_uses_full_available_width() {
    let ctx = egui::Context::default();
    let mut measured = None;

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        let available_width = ui.available_width();
        let response = FlistWalkerApp::selectable_row(ui, false, "C:\\saved-root");
        measured = Some((response.rect.width(), available_width));
    });

    let (row_width, available_width) = measured.expect("row measurement");
    assert!((row_width - available_width).abs() < f32::EPSILON);
}

#[test]
fn top_action_labels_show_history_actions_while_history_search_is_active() {
    let root = test_root("render-history-actions");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.query_state.history_search_active = true;

    assert_eq!(
        app.top_action_labels(),
        vec!["Apply History", "Cancel History Search", "Help"]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn top_action_labels_group_list_and_index_commands_when_idle() {
    let root = test_root("render-default-actions");
    fs::create_dir_all(&root).expect("create dir");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());

    assert_eq!(
        app.top_action_labels(),
        vec![
            "Open / Execute",
            "Copy Path(s)",
            "Clear Selected",
            "File List...",
            "Index...",
            "Presets...",
            "Help",
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn top_action_labels_show_running_create_label_when_filelist_is_in_progress() {
    let root = test_root("render-running-actions");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.filelist.workflow.in_progress = true;

    assert_eq!(app.create_filelist_label(), "Create File List (Running...)");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn preset_top_action_maps_to_the_existing_picker_command() {
    assert!(matches!(
        FlistWalkerApp::top_action_command("Presets..."),
        Some(RenderTopActionCommand::OpenPresetPicker)
    ));
    assert_eq!(
        FlistWalkerApp::preset_top_action_tooltip(),
        format!(
            "Open saved search presets ({}+Shift+P)",
            FlistWalkerApp::primary_shortcut_label()
        )
    );
}

#[test]
fn dispatch_render_commands_opens_preset_picker_from_top_action() {
    let root = test_root("render-command-open-presets");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::TopAction(
        RenderTopActionCommand::OpenPresetPicker,
    ));
    app.dispatch_render_commands(&ctx);

    assert!(app.shell.features.presets.picker.open);
    assert!(app.shell.features.presets.picker.focus_requested);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn dispatch_render_commands_consumes_top_action_queue() {
    let root = test_root("render-command-top-action");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.pinned_paths.insert(root.join("keep.txt"));
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::TopAction(
        RenderTopActionCommand::ClearPinned,
    ));
    app.dispatch_render_commands(&ctx);

    assert!(app.shell.runtime.pinned_paths.is_empty());
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dispatch_render_commands_opens_and_closes_help() {
    let root = test_root("render-command-help");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::TopAction(RenderTopActionCommand::OpenHelp));
    app.dispatch_render_commands(&ctx);
    assert!(app.shell.ui.help_open);

    app.queue_render_command(RenderCommand::HelpDialog(RenderHelpDialogCommand::Close));
    app.dispatch_render_commands(&ctx);
    assert!(!app.shell.ui.help_open);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dispatch_render_commands_consumes_filelist_dialog_queue() {
    let root = test_root("render-command-filelist-dialog");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListRequest>();
    app.shell.worker_bus.filelist.tx = filelist_tx;
    let tab_id = app.current_tab_id().expect("active tab id");
    app.shell.features.filelist.workflow.pending_confirmation = Some(PendingFileListConfirmation {
        tab_id,
        root: root.clone(),
        prepared_request_id: 91,
        existing_path: Some(root.join("FileList.txt")),
        ancestor_confirmation_needed: false,
    });
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::FileListDialog(
        RenderFileListDialogCommand::CancelOverwrite,
    ));
    app.dispatch_render_commands(&ctx);

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .is_none());
    assert_eq!(app.shell.runtime.notice, "Create File List canceled");
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let discard = filelist_rx
        .try_recv()
        .expect("cancel should discard the worker-owned snapshot");
    assert_eq!(discard.phase, FileListRequestPhase::Discard);
    assert_eq!(discard.prepared_request_id, Some(91));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dispatch_render_commands_consumes_update_dialog_queue() {
    let root = test_root("render-command-update-dialog");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::UpdateDialog(
        RenderUpdateDialogCommand::DismissCheckFailure,
    ));
    app.dispatch_render_commands(&ctx);

    assert!(app.shell.features.update.state.check_failure.is_none());
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_update_check_failure_enter_closes_without_executing_selection() {
    let root = test_root("update-failure-enter-owns-input");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("selected.txt");
    fs::write(&selected, "fixture").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected, 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![unmodified_key_event(egui::Key::Enter)],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        ui.ctx()
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        app.run_ui_frame(ui);
    });

    assert!(app.shell.features.update.state.check_failure.is_none());
    assert_eq!(app.shell.worker_bus.action.pending_request_id, None);
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc189_previous_update_failure_enter_closes_without_executing_selection() {
    let root = test_root("previous-update-failure-enter-owns-input");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("selected.txt");
    fs::write(&selected, "fixture").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected, 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_previous_update_failure("helper restart failed".to_string());

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![unmodified_key_event(egui::Key::Enter)],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| app.run_ui_frame(ui));

    assert!(app
        .shell
        .features
        .update
        .state
        .previous_update_failure
        .is_none());
    assert_eq!(app.shell.worker_bus.action.pending_request_id, None);
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_update_check_failure_escape_closes_without_clearing_query() {
    let root = test_root("update-failure-escape-owns-input");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "draft query".to_string());
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![unmodified_key_event(egui::Key::Escape)],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        ui.ctx()
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        app.run_ui_frame(ui);
    });

    assert!(app.shell.features.update.state.check_failure.is_none());
    assert_eq!(app.shell.runtime.query_state.query, "draft query");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_update_check_failure_blocks_text_input_to_query() {
    let root = test_root("update-failure-text-owns-input");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "draft query".to_string());
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![egui::Event::Text("leaked text".to_string())],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        ui.ctx()
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        app.run_ui_frame(ui);
    });

    assert!(app.shell.features.update.state.check_failure.is_some());
    assert_eq!(app.shell.runtime.query_state.query, "draft query");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_update_check_failure_blocks_background_selection_shortcuts() {
    let root = test_root("update-failure-selection-owns-input");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results =
        vec![(root.join("a.txt"), 0.0), (root.join("b.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });

    let ctx = egui::Context::default();
    let input = egui::RawInput {
        events: vec![unmodified_key_event(egui::Key::ArrowDown)],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| app.run_ui_frame(ui));

    assert!(app.shell.features.update.state.check_failure.is_some());
    assert_eq!(app.shell.runtime.current_row, Some(0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_update_install_failure_owns_shortcuts_and_closes_without_background_action() {
    let root = test_root("update-install-failure-owns-shortcuts");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("selected.txt");
    fs::write(&selected, "fixture").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected, 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let original_tab_count = app.shell.tabs.len();
    app.shell.features.update.state.install_failure = Some(UpdateInstallFailureState {
        candidate: Some(test_render_update_candidate()),
        error: "Update failed: checksum mismatch".to_string(),
    });

    let ctx = egui::Context::default();
    let modifiers = gui_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::T,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert_eq!(app.shell.tabs.len(), original_tab_count);
    assert!(app.shell.features.update.state.install_failure.is_some());

    let _ = ctx.run_ui(
        egui::RawInput {
            events: vec![unmodified_key_event(egui::Key::Enter)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert!(app.shell.features.update.state.install_failure.is_none());
    assert_eq!(app.shell.worker_bus.action.pending_request_id, None);
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_dialog_command_selection_preserves_button_precedence() {
    assert!(matches!(
        render_dialogs::filelist::overwrite_command(true, true),
        Some(RenderFileListDialogCommand::ConfirmOverwrite)
    ));
    assert!(matches!(
        render_dialogs::filelist::ancestor_command(true, true, true),
        Some(RenderFileListDialogCommand::ConfirmAncestorPropagation)
    ));
    assert!(matches!(
        render_dialogs::filelist::ancestor_command(false, true, true),
        Some(RenderFileListDialogCommand::SkipAncestorPropagation)
    ));
    assert!(matches!(
        render_dialogs::filelist::use_walker_command(false, true),
        Some(RenderFileListDialogCommand::CancelUseWalker)
    ));
}

#[test]
fn update_dialog_command_selection_preserves_skip_and_suppress_state() {
    assert!(matches!(
        render_dialogs::update::prompt_command(true, true, true),
        Some(RenderUpdateDialogCommand::StartInstall)
    ));
    assert!(matches!(
        render_dialogs::update::prompt_command(false, true, true),
        Some(RenderUpdateDialogCommand::SkipPromptUntilNextVersion)
    ));
    assert!(matches!(
        render_dialogs::update::prompt_command(false, true, false),
        Some(RenderUpdateDialogCommand::DismissPrompt)
    ));
    assert!(matches!(
        render_dialogs::update::check_failure_command(true, true),
        Some(RenderUpdateDialogCommand::SuppressCheckFailures)
    ));
    assert!(matches!(
        render_dialogs::update::check_failure_command(true, false),
        Some(RenderUpdateDialogCommand::DismissCheckFailure)
    ));
}

#[test]
fn dispatch_render_commands_consumes_root_list_cancel_queue() {
    let root = test_root("render-command-root-list-dialog");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let ctx = egui::Context::default();
    app.open_manage_root_list();
    assert!(app.shell.features.root_browser.manage_list.open);

    app.queue_render_command(RenderCommand::RootListDialog(
        RenderRootListDialogCommand::Cancel,
    ));
    app.dispatch_render_commands(&ctx);

    assert!(!app.shell.features.root_browser.manage_list.open);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn root_list_native_viewport_close_cancels_without_committing_draft() {
    let root = test_root("render-root-list-native-close");
    fs::create_dir_all(&root).expect("create dir");
    let original = root.join("original");
    let unsaved = root.join("unsaved");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.root_browser.saved_roots = vec![original.clone()];
    app.open_manage_root_list();
    app.shell
        .features
        .root_browser
        .manage_list
        .draft_roots
        .push(unsaved);

    let ctx = egui::Context::default();
    let mut input = egui::RawInput::default();
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .expect("root viewport input")
        .events
        .push(egui::ViewportEvent::Close);
    let _ = ctx.run_ui(input, |ui| app.run_ui_frame(ui));

    assert!(!app.shell.features.root_browser.manage_list.open);
    assert_eq!(app.shell.features.root_browser.saved_roots, vec![original]);
    assert!(app
        .shell
        .features
        .root_browser
        .manage_list
        .draft_roots
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn root_list_render_actions_map_every_ui_intent_to_one_command() {
    use crate::app::render_dialogs::root_list::{root_list_commands, RootListRenderActions};

    let commands = root_list_commands(RootListRenderActions {
        add_input: true,
        browse_and_add: true,
        start_edit: true,
        save_edit: true,
        cancel_edit: true,
        enter_remove_mode: true,
        remove_selected: true,
        cancel_remove_mode: true,
        apply: true,
        ok: true,
        cancel: true,
    });

    assert_eq!(commands.len(), 11);
    assert!(matches!(
        commands[0],
        RenderRootListDialogCommand::BrowseAndAdd
    ));
    assert!(matches!(commands[1], RenderRootListDialogCommand::AddInput));
    assert!(matches!(
        commands[2],
        RenderRootListDialogCommand::StartEdit
    ));
    assert!(matches!(commands[3], RenderRootListDialogCommand::SaveEdit));
    assert!(matches!(
        commands[4],
        RenderRootListDialogCommand::CancelEdit
    ));
    assert!(matches!(
        commands[5],
        RenderRootListDialogCommand::EnterRemoveMode
    ));
    assert!(matches!(
        commands[6],
        RenderRootListDialogCommand::RemoveSelected
    ));
    assert!(matches!(
        commands[7],
        RenderRootListDialogCommand::CancelRemoveMode
    ));
    assert!(matches!(commands[8], RenderRootListDialogCommand::Apply));
    assert!(matches!(commands[9], RenderRootListDialogCommand::Ok));
    assert!(matches!(commands[10], RenderRootListDialogCommand::Cancel));

    let commands = root_list_commands(RootListRenderActions {
        cancel: true,
        ..RootListRenderActions::default()
    });
    assert_eq!(commands.len(), 1);
    assert!(matches!(commands[0], RenderRootListDialogCommand::Cancel));
}

#[test]
fn root_list_control_state_gates_mode_actions_and_pending_commit() {
    use crate::app::render_dialogs::root_list::root_list_control_state;

    let normal = root_list_control_state(false, false, true, true, false, false);
    assert_eq!(normal.heading, "Saved roots");
    assert!(!normal.show_remove_mode_actions);
    assert!(normal.enter_remove_enabled);
    assert!(normal.edit_enabled);
    assert!(normal.commit_enabled);

    let no_draft = root_list_control_state(false, false, false, true, false, false);
    assert!(!no_draft.enter_remove_enabled);

    let no_selected_root = root_list_control_state(false, false, true, false, false, false);
    assert!(!no_selected_root.edit_enabled);

    let editing = root_list_control_state(false, true, true, true, false, false);
    assert!(!editing.enter_remove_enabled);
    assert!(!editing.edit_enabled);

    let remove_mode = root_list_control_state(true, false, true, true, true, false);
    assert_eq!(remove_mode.heading, "Select roots to remove");
    assert!(remove_mode.show_remove_mode_actions);
    assert!(remove_mode.remove_selected_enabled);
    assert!(!remove_mode.enter_remove_enabled);
    assert!(!remove_mode.edit_enabled);

    let remove_mode_without_selection =
        root_list_control_state(true, false, true, true, false, false);
    assert!(!remove_mode_without_selection.remove_selected_enabled);

    let pending = root_list_control_state(false, false, true, true, false, true);
    assert!(!pending.commit_enabled);
}

#[test]
fn dispatch_render_commands_consumes_tab_bar_close_queue() {
    let root = test_root("render-command-tab-bar-close");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::CloseTab(0)));
    app.dispatch_render_commands(&ctx);

    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dispatch_render_commands_consumes_tab_bar_move_queue() {
    let root = test_root("render-command-tab-bar-move");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    let active_root = app.shell.runtime.root.clone();
    let middle_root = app.shell.tabs.get(1).expect("tab 1").root.clone();
    let last_root = app.shell.tabs.get(2).expect("tab 2").root.clone();
    let ctx = egui::Context::default();

    app.queue_render_command(RenderCommand::TabBar(RenderTabBarCommand::MoveTab {
        from_index: 2,
        to_index: 0,
    }));
    app.dispatch_render_commands(&ctx);

    assert_eq!(app.shell.tabs.get(0).expect("tab 0").root, active_root);
    assert_eq!(app.shell.tabs.get(1).expect("tab 1").root, middle_root);
    assert_eq!(app.shell.tabs.get(2).expect("tab 2").root, last_root);
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn results_scroll_enabled_is_true_when_preview_resize_is_inactive() {
    assert!(FlistWalkerApp::results_scroll_enabled(false));
}

#[test]
fn results_scroll_enabled_is_false_when_preview_resize_is_active() {
    assert!(!FlistWalkerApp::results_scroll_enabled(true));
}

#[test]
fn preview_uses_proportional_text_style_for_cjk_baseline() {
    assert_eq!(
        render_panels::preview_text_style(),
        egui::TextStyle::Body,
        "preview must use the CJK-primary proportional family so mixed Japanese/Latin lines share font metrics"
    );
}

#[test]
fn render_theme_selected_fill_preserves_light_and_dark_rgb_contract() {
    assert_eq!(
        render_theme::selected_fill(true),
        egui::Color32::from_rgb(48, 53, 62)
    );
    assert_eq!(
        render_theme::selected_fill(false),
        egui::Color32::from_rgb(195, 207, 224)
    );
}

#[test]
fn render_theme_entry_kind_colors_preserve_rgb_contract() {
    assert_eq!(
        render_theme::entry_kind_color(EntryDisplayKind::Dir, true),
        egui::Color32::from_rgb(52, 211, 153)
    );
    assert_eq!(
        render_theme::entry_kind_color(EntryDisplayKind::File, true),
        egui::Color32::from_rgb(96, 165, 250)
    );
    assert_eq!(
        render_theme::entry_kind_color(EntryDisplayKind::Link, true),
        egui::Color32::from_rgb(250, 204, 21)
    );
}

#[test]
fn render_theme_highlight_color_preserves_rgb_contract() {
    assert_eq!(
        render_theme::highlight_text_color(true),
        egui::Color32::from_rgb(245, 158, 11)
    );
}

#[test]
fn gui_surface_snapshot_for_idle_app_is_stable() {
    let root = test_root("render-snapshot-idle");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.status_line = "idle status".to_string();

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot,
        json!({
            "root": root.display().to_string(),
            "query": "",
            "use_filelist": true,
            "use_regex": false,
            "ignore_case": true,
            "ignore_list_enabled": true,
            "include_files": true,
            "include_dirs": true,
            "max_depth": "Depth: All",
            "follow_links": false,
            "result_sort_mode": "Score",
            "result_sort_scope": "Shown results",
            "result_count": 0,
            "total_match_count": 0,
            "current_result": null,
            "pinned_count": 0,
            "tab_count": 1,
            "active_tab": 0,
            "history_search_active": false,
            "show_preview": true,
            "preview_panel_width": 440,
            "top_actions": [
                "Open / Execute",
                "Copy Path(s)",
                "Clear Selected",
                "File List...",
                "Index...",
                "Presets...",
                "Help"
            ],
            "status_line": "idle status",
            "disabled_top_actions": [],
            "help_dialogs": [],
            "preset_picker_dialogs": [],
            "filelist_dialogs": [],
            "update_dialogs": [],
        })
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_180_gui_surface_snapshot_exposes_active_tab_max_depth() {
    let root = test_root("render-snapshot-max-depth");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.max_depth = crate::indexer::MaxDepth::limited(4).expect("valid depth");

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(snapshot["max_depth"], json!("Depth: ≤ 4"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn gui_surface_snapshot_exposes_only_the_preset_launcher_until_picker_opens() {
    let root = test_root("render-snapshot-no-presets");
    fs::create_dir_all(&root).expect("create dir");
    let app = FlistWalkerApp::new(root.clone(), 50, String::new());

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(snapshot["preset_picker_dialogs"], json!([]));
    for key in [
        "preset_names",
        "selected_preset",
        "preset_name_input",
        "root_name_input",
        "preset_actions",
    ] {
        assert!(snapshot.get(key).is_none(), "GUI still exposes {key}");
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gui_surface_snapshot_exposes_preset_picker_only_while_open() {
    let root = test_root("render-snapshot-preset-picker");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(SearchPreset {
            name: "Rust sources".to_string(),
            search_text: String::new(),
            root_name: None,
            root_path: root.clone(),
            query: "ext:rs".to_string(),
            entry_type: PresetEntryType::File,
            source: PresetSource::Walker,
            regex: false,
            ignore_case: true,
            ignore_enabled: true,
            sort: PresetSortMode::Score,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            extra: BTreeMap::new(),
        })
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["title"],
        json!("Presets")
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["lines"],
        json!(["Rust sources"])
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["buttons"],
        json!(["Manage named roots...", "Add", "Edit", "Delete", "Close"])
    );
    assert_eq!(
        snapshot["top_actions"],
        json!([
            "Open / Execute",
            "Copy Path(s)",
            "Clear Selected",
            "File List...",
            "Index...",
            "Presets...",
            "Help"
        ])
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gui_surface_snapshot_exposes_preset_editor_as_contextual_picker_state() {
    let root = test_root("render-snapshot-preset-editor");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(SearchPreset {
            name: "Rust sources".to_string(),
            search_text: String::new(),
            root_name: None,
            root_path: root.clone(),
            query: "ext:rs".to_string(),
            entry_type: PresetEntryType::File,
            source: PresetSource::Walker,
            regex: false,
            ignore_case: true,
            ignore_enabled: true,
            sort: PresetSortMode::Score,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            extra: BTreeMap::new(),
        })
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["title"],
        json!("Edit preset")
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["lines"],
        json!([
            "Name: Rust sources",
            "Search text: ",
            "Query: ext:rs",
            "Max depth: All"
        ])
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["buttons"],
        json!(["Browse...", "Save", "Cancel"])
    );
    assert_eq!(app.shell.runtime.query_state.query, "current");

    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    assert!(app.shell.features.presets.picker.editor.open);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn gui_surface_snapshot_exposes_preset_add_and_delete_confirmation_states() {
    let root = test_root("render-snapshot-preset-add-delete");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "ext:rs".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(SearchPreset {
            name: "Rust sources".to_string(),
            search_text: String::new(),
            root_name: None,
            root_path: root.clone(),
            query: "ext:rs".to_string(),
            entry_type: PresetEntryType::File,
            source: PresetSource::Walker,
            regex: false,
            ignore_case: true,
            ignore_enabled: true,
            sort: PresetSortMode::Score,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            extra: BTreeMap::new(),
        })
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    app.start_add_preset();
    let add_snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("add snapshot");
    assert_eq!(
        add_snapshot["preset_picker_dialogs"][0]["title"],
        json!("Add preset")
    );
    app.cancel_preset_edit();

    app.start_selected_preset_delete();
    let delete_snapshot =
        serde_json::to_value(app.gui_surface_snapshot()).expect("delete snapshot");
    assert_eq!(
        delete_snapshot["preset_picker_dialogs"][0]["title"],
        json!("Delete preset?")
    );
    assert_eq!(
        delete_snapshot["preset_picker_dialogs"][0]["buttons"],
        json!(["Delete preset", "Cancel"])
    );
    assert_eq!(app.shell.runtime.query_state.query, "ext:rs");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn gui_surface_snapshot_exposes_named_root_manager_and_editor() {
    let root = test_root("render-snapshot-named-root-manager");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .add_named_root("work", root.join("workspace"))
        .expect("add named root");
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["title"],
        json!("Named roots")
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["lines"],
        json!([format!("work — {}", root.join("workspace").display())])
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["buttons"],
        json!(["Add", "Edit", "Delete", "Back"])
    );

    app.start_selected_named_root_edit();
    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["title"],
        json!("Edit named root")
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["lines"],
        json!([
            "Name: work",
            format!("Path: {}", root.join("workspace").display())
        ])
    );
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["buttons"],
        json!(["Browse...", "Use current root", "Save", "Cancel"])
    );

    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    assert!(app.shell.features.presets.picker.named_roots.editor.open);
    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn preset_picker_layout_uses_responsive_width_and_separate_management_copy() {
    use crate::app::render_dialogs::preset_picker::{
        preset_picker_modal_width, MANAGE_NAMED_ROOTS_LABEL, PRESET_PICKER_FOOTER_HINT,
    };

    assert_eq!(preset_picker_modal_width(634.0), 610.0);
    assert_eq!(preset_picker_modal_width(1000.0), 720.0);
    assert_eq!(preset_picker_modal_width(500.0), 600.0);
    assert_eq!(MANAGE_NAMED_ROOTS_LABEL, "Manage named roots...");
    assert_eq!(
        PRESET_PICKER_FOOTER_HINT,
        "Type to filter · Up/Down to select · Enter to apply · F2 to edit · Esc to close"
    );
}

#[test]
fn preset_editor_controls_fit_after_opening_narrow_and_after_shrinking() {
    fn find_text<'a>(shape: &'a egui::Shape, label: &str) -> Option<&'a egui::epaint::TextShape> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, label)),
            _ => None,
        }
    }

    let root = test_root("preset-editor-viewport");
    fs::create_dir_all(&root).expect("fixture root");
    for widths in [[640.0, 1200.0, 640.0], [1200.0, 640.0, 1200.0]] {
        let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
        let picker = &mut app.shell.features.presets.picker;
        picker.open = true;
        picker.editor.open = true;
        picker.editor.name = "Unsaved preset draft".into();
        picker.editor.search_text = "syashin".into();
        picker.editor.root_path = root.display().to_string();
        let ctx = egui::Context::default();
        for (index, width) in widths.into_iter().enumerate() {
            let screen = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, if width == 640.0 { 400.0 } else { 800.0 }),
            );
            let mut output = egui::FullOutput::default();
            for _ in 0..4 {
                output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| app.run_ui_frame(ui),
                );
            }
            let mut cancel_center = None;
            for label in [
                "Add preset",
                "Search text",
                "syashin",
                "Browse...",
                "Cancel",
                "Save",
            ] {
                let (text, clip) = output
                    .shapes
                    .iter()
                    .rev()
                    .find_map(|shape| {
                        find_text(&shape.shape, label).map(|text| (text, shape.clip_rect))
                    })
                    .unwrap_or_else(|| panic!("missing {label} at {screen:?}"));
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                assert!(
                    screen.intersect(clip).expand(1.0).contains_rect(bounds),
                    "{label} is clipped: screen={screen:?}, clip={clip:?}, bounds={bounds:?}"
                );
                if label == "Cancel" {
                    cancel_center = Some(bounds.center());
                }
            }
            if index == 2 && width == 640.0 {
                let pos = cancel_center.expect("Cancel label");
                for pressed in [true, false] {
                    let _ = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            events: vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                            ..Default::default()
                        },
                        |ui| app.run_ui_frame(ui),
                    );
                }
                assert!(!app.shell.features.presets.picker.editor.open);
                assert!(app.shell.features.presets.picker.open);
                assert!(app.shell.features.presets.catalog.presets.is_empty());
                assert!(!app.shell.worker_bus.catalog.in_progress);
            }
        }
    }
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn preset_picker_option_labels_cover_every_persisted_variant() {
    use crate::app::render_dialogs::preset_picker::{entry_type_label, sort_label, source_label};

    assert_eq!(entry_type_label(PresetEntryType::All), "Files and folders");
    assert_eq!(entry_type_label(PresetEntryType::File), "Files");
    assert_eq!(entry_type_label(PresetEntryType::Folder), "Folders");
    assert_eq!(source_label(PresetSource::Auto), "Auto");
    assert_eq!(source_label(PresetSource::Filelist), "FileList");
    assert_eq!(source_label(PresetSource::Walker), "Walker");

    let labels = [
        (PresetSortMode::Score, "Score"),
        (PresetSortMode::NameAsc, "Name ascending"),
        (PresetSortMode::NameDesc, "Name descending"),
        (PresetSortMode::PathAsc, "Path ascending"),
        (PresetSortMode::PathDesc, "Path descending"),
        (PresetSortMode::ModifiedDesc, "Modified newest"),
        (PresetSortMode::ModifiedAsc, "Modified oldest"),
        (PresetSortMode::CreatedDesc, "Created newest"),
        (PresetSortMode::CreatedAsc, "Created oldest"),
        (PresetSortMode::SizeDesc, "Size largest"),
        (PresetSortMode::SizeAsc, "Size smallest"),
    ];
    for (value, expected) in labels {
        assert_eq!(sort_label(value), expected);
    }
}

#[test]
fn gui_surface_snapshot_covers_query_results_filters_and_tabs() {
    let root = test_root("render-snapshot-rich-state");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("docs").join("alpha.txt");
    let other = root.join("beta.txt");
    fs::create_dir_all(selected.parent().expect("selected parent")).expect("create docs");
    fs::write(&selected, "alpha").expect("write selected");
    fs::write(&other, "beta").expect("write other");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell.runtime.query_state.query = "alpha".to_string();
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.use_regex = true;
    app.shell.runtime.ignore_case = false;
    app.shell.ui.set_ignore_list_enabled(false);
    app.shell.runtime.include_dirs = false;
    app.shell.runtime.result_sort_mode = ResultSortMode::NameAsc;
    app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;
    app.shell.runtime.committed_for_test_mut().results =
        vec![(selected.clone(), 9.0), (other, 3.0)];
    app.shell.runtime.committed_for_test_mut().total_match_count = 12;
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.pinned_paths.insert(selected.clone());

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(snapshot["root"], json!(root.display().to_string()));
    assert_eq!(snapshot["query"], json!("alpha"));
    assert_eq!(snapshot["use_filelist"], json!(false));
    assert_eq!(snapshot["use_regex"], json!(true));
    assert_eq!(snapshot["ignore_case"], json!(false));
    assert_eq!(snapshot["ignore_list_enabled"], json!(false));
    assert_eq!(snapshot["include_files"], json!(true));
    assert_eq!(snapshot["include_dirs"], json!(false));
    assert_eq!(snapshot["result_sort_mode"], json!("Name (A-Z)"));
    assert_eq!(snapshot["result_sort_scope"], json!("All matches"));
    assert_eq!(snapshot["result_count"], json!(2));
    assert_eq!(snapshot["total_match_count"], json!(12));
    assert_eq!(
        snapshot["current_result"],
        json!(selected.display().to_string())
    );
    assert_eq!(snapshot["pinned_count"], json!(1));
    assert_eq!(snapshot["tab_count"], json!(2));
    assert_eq!(snapshot["active_tab"], json!(1));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gui_surface_snapshot_for_dialog_state_is_stable() {
    let root = test_root("render-snapshot-dialogs");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.status_line = "dialog status".to_string();

    let tab_id = app.current_tab_id().expect("tab id");
    app.shell.features.filelist.workflow.pending_confirmation = Some(PendingFileListConfirmation {
        tab_id,
        root: root.clone(),
        prepared_request_id: 92,
        existing_path: Some(root.join("FileList.txt")),
        ancestor_confirmation_needed: false,
    });
    app.shell.features.update.state.prompt = Some(UpdatePromptState {
        candidate: test_render_update_candidate(),
        skip_until_next_version: false,
        install_started: false,
    });

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot,
        json!({
            "root": root.display().to_string(),
            "query": "",
            "use_filelist": true,
            "use_regex": false,
            "ignore_case": true,
            "ignore_list_enabled": true,
            "include_files": true,
            "include_dirs": true,
            "max_depth": "Depth: All",
            "follow_links": false,
            "result_sort_mode": "Score",
            "result_sort_scope": "Shown results",
            "result_count": 0,
            "total_match_count": 0,
            "current_result": null,
            "pinned_count": 0,
            "tab_count": 1,
            "active_tab": 0,
            "history_search_active": false,
            "show_preview": true,
            "preview_panel_width": 440,
            "top_actions": [
                "Open / Execute",
                "Copy Path(s)",
                "Clear Selected",
                "File List...",
                "Index...",
                "Presets...",
                "Help"
            ],
            "status_line": "dialog status",
            "disabled_top_actions": [],
            "help_dialogs": [],
            "preset_picker_dialogs": [],
            "filelist_dialogs": [
                {
                    "title": "Overwrite FileList?",
                    "lines": [
                        format!("{} already exists. Overwrite it?", root.join("FileList.txt").display())
                    ],
                    "buttons": ["Overwrite", "Cache only...", "Cancel"]
                }
            ],
            "update_dialogs": [
                {
                    "title": "Update Available",
                    "lines": [
                        "FlistWalker 0.16.2 is available. Current version is 0.16.1.",
                        "Download the new release, replace the current binary, and restart?"
                    ],
                    "buttons": ["Download and Restart", "Later"]
                }
            ]
        })
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_200_gui_surface_snapshot_exposes_install_failure_recovery() {
    let root = test_root("render-snapshot-install-failure");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.update.state.install_failure = Some(UpdateInstallFailureState {
        candidate: Some(test_render_update_candidate()),
        error: "Update failed: invalid checksum manifest".to_string(),
    });

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["update_dialogs"],
        json!([
            {
                "title": "Update Installation Failed",
                "lines": [
                    "Automatic update could not be completed.",
                    "Your current installation was not changed.",
                    "Manual recovery",
                    "Do not replace the executable if signature, manifest or checksum verification failed. Retry later. For other failures, verify the signed SHA256SUMS and the matching binary variant before manual replacement.",
                    "Release: v0.16.2",
                    "Open release page: https://example.invalid/release",
                    "Details",
                    "Update failed: invalid checksum manifest"
                ],
                "buttons": ["Close"]
            }
        ])
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn render_panels_and_dialogs_execute_in_headless_frame() {
    let root = test_root("render-headless-frame");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("FileList.txt"), "existing").expect("write filelist");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.query_state.query = "abc".to_string();
    app.shell.runtime.query_state.history_search_active = true;
    app.shell.runtime.query_state.history_search_query = "history".to_string();
    app.shell.runtime.query_state.history_search_results = vec!["history".to_string()];
    app.shell.runtime.status_line = "headless status".to_string();
    app.shell.runtime.committed_for_test_mut().results = vec![(root.join("entry.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.committed_for_test_mut().preview = "preview".to_string();
    app.shell.ui.set_show_preview(true);
    let tab_id = app.current_tab_id().expect("tab id");
    app.shell.features.filelist.workflow.pending_confirmation = Some(PendingFileListConfirmation {
        tab_id,
        root: root.clone(),
        prepared_request_id: 93,
        existing_path: Some(root.join("FileList.txt")),
        ancestor_confirmation_needed: false,
    });
    app.shell
        .features
        .filelist
        .workflow
        .pending_ancestor_confirmation = Some(PendingFileListAncestorConfirmation {
        cache_only: false,
        tab_id,
        root: root.clone(),
        prepared_request_id: 94,
    });
    app.shell
        .features
        .filelist
        .workflow
        .pending_use_walker_confirmation = Some(PendingFileListUseWalkerConfirmation {
        source_tab_id: tab_id,
        root: root.clone(),
    });
    app.shell.features.update.state.prompt = Some(UpdatePromptState {
        candidate: test_render_update_candidate(),
        skip_until_next_version: false,
        install_started: false,
    });
    app.shell.features.update.state.check_failure = Some(UpdateCheckFailureState {
        error: "network timeout".to_string(),
        suppress_future_errors: false,
    });

    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        let ctx = ui.ctx().clone();
        render_panels::render_top_panel(&mut app, ui);
        render_panels::render_status_panel(&mut app, ui);
        render_panels::render_central_panel(&mut app, ui);
        render_dialogs::render_filelist_dialogs(&mut app, &ctx);
        render_dialogs::render_update_dialog(&mut app, &ctx);
    });

    assert!(app.shell.ui.pending_render_commands.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gui_surface_snapshot_exposes_contextual_help_dialog() {
    let root = test_root("render-snapshot-help");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.help_open = true;

    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(snapshot["help_dialogs"][0]["title"], json!("Help"));
    assert_eq!(snapshot["help_dialogs"][0]["buttons"], json!(["Close"]));
    let lines = snapshot["help_dialogs"][0]["lines"]
        .as_array()
        .expect("help lines");
    assert!(lines
        .iter()
        .any(|line| line == "Ctrl+N / Ctrl+P — Move the current selection in lists and pickers"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn disabled_emacs_keybindings_prevent_textedit_ctrl_k_from_editing_query() {
    let root = test_root("render-disabled-ctrl-k");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.emacs_keybindings_enabled = false;
    app.shell.runtime.query_state.query = "alpha beta".to_string();
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        modifiers: egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        },
        events: vec![egui::Event::Key {
            key: egui::Key::K,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    let _ = ctx.run_ui(input, |ui| {
        ui.ctx()
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        render_panels::render_top_panel(&mut app, ui);
    });

    assert_eq!(app.shell.runtime.query_state.query, "alpha beta");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn run_ui_frame_executes_render_facade_in_headless_frame() {
    let root = test_root("render-run-ui-frame");
    fs::create_dir_all(&root).expect("create dir");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.query_state.query = "entry".to_string();
    app.shell.runtime.status_line = "facade status".to_string();
    app.shell.runtime.committed_for_test_mut().results = vec![(root.join("entry.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.committed_for_test_mut().preview = "preview".to_string();
    app.shell.ui.set_show_preview(true);

    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));

    assert!(app.shell.ui.pending_render_commands.is_empty());
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_drop_index_returns_none_for_empty_tabs() {
    assert_eq!(
        super::render_tabs::tab_drop_index(&[], egui::pos2(10.0, 10.0)),
        None
    );
}

#[test]
fn tab_drop_index_chooses_first_tab_before_first_center() {
    let rects = vec![
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 24.0)),
        egui::Rect::from_min_max(egui::pos2(110.0, 0.0), egui::pos2(210.0, 24.0)),
    ];

    assert_eq!(
        super::render_tabs::tab_drop_index(&rects, egui::pos2(20.0, 12.0)),
        Some(0)
    );
}

#[test]
fn tab_drop_index_chooses_middle_tab_when_pointer_is_between_centers() {
    let rects = vec![
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 24.0)),
        egui::Rect::from_min_max(egui::pos2(110.0, 0.0), egui::pos2(210.0, 24.0)),
        egui::Rect::from_min_max(egui::pos2(220.0, 0.0), egui::pos2(320.0, 24.0)),
    ];

    assert_eq!(
        super::render_tabs::tab_drop_index(&rects, egui::pos2(170.0, 12.0)),
        Some(2)
    );
}

#[test]
fn tab_drop_index_returns_last_tab_after_all_centers() {
    let rects = vec![
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 24.0)),
        egui::Rect::from_min_max(egui::pos2(110.0, 0.0), egui::pos2(210.0, 24.0)),
    ];

    assert_eq!(
        super::render_tabs::tab_drop_index(&rects, egui::pos2(260.0, 12.0)),
        Some(1)
    );
}

#[test]
fn light_theme_inactive_tab_close_uses_the_accent_text_color() {
    for accent in TabAccentColor::ALL {
        let palette = accent.palette(false);
        let close = super::render_tabs::tab_close_button_visuals(
            false,
            true,
            false,
            false,
            Some(palette),
            egui::Color32::BLACK,
        );
        assert_eq!(close.text, palette.foreground, "{accent:?}");
    }
}

#[test]
fn tab_close_button_hover_visuals_make_close_hit_area_visible() {
    let fallback = egui::Color32::from_rgb(220, 220, 220);
    let palette = TabAccentColor::Teal.palette(false);

    let idle = super::render_tabs::tab_close_button_visuals(
        false,
        true,
        false,
        true,
        Some(palette),
        fallback,
    );
    assert_eq!(idle.fill, egui::Color32::TRANSPARENT);
    assert_eq!(idle.stroke, egui::Stroke::NONE);

    let hovered = super::render_tabs::tab_close_button_visuals(
        false,
        true,
        true,
        true,
        Some(palette),
        fallback,
    );
    assert_ne!(hovered.fill, egui::Color32::TRANSPARENT);
    assert!(hovered.stroke.width > 0.0);
    assert!(hovered.stroke.width < 0.8);
    assert_eq!(hovered.stroke.color, palette.border);
    assert_eq!(hovered.text, palette.foreground);

    let disabled = super::render_tabs::tab_close_button_visuals(
        false,
        false,
        true,
        true,
        Some(palette),
        fallback,
    );
    assert_eq!(disabled.fill, egui::Color32::TRANSPARENT);
    assert_eq!(disabled.stroke, egui::Stroke::NONE);
    assert!(disabled.text.r() < palette.foreground.r());
}

#[test]
fn regression_gui_list_history_selection_scrolls_and_manual_offset_is_preserved() {
    let mut app = FlistWalkerApp::new(test_root("history-scroll"), 100, String::new());
    app.shell.runtime.query_state.history_search_active = true;
    app.shell.runtime.query_state.history_search_results =
        (0..100).map(|i| format!("history {i}")).collect();
    app.shell.runtime.query_state.history_search_current = Some(0);
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
    let frame = |app: &mut FlistWalkerApp| {
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 300.0),
                )),
                ..Default::default()
            },
            |ui| render_panels::render_history_search_results(app, ui),
        );
        ctx.data(|data| {
            data.get_temp::<render_panels::ListScrollProbe>(egui::Id::new("history-search-results"))
        })
        .unwrap()
    };
    frame(&mut app);
    app.move_history_search_selection(90);
    frame(&mut app);
    let moved = frame(&mut app);
    assert!(moved.offset.y > 0.0);
    assert!(
        moved.viewport.intersects(moved.selected.unwrap()),
        "{moved:?}"
    );
    let mut state = egui::scroll_area::State::load(&ctx, moved.id).unwrap();
    state.offset.y = 0.0;
    state.store(&ctx, moved.id);
    let manual = frame(&mut app);
    assert_eq!(
        manual.offset.y, 0.0,
        "unchanged selection must not undo manual scroll"
    );
}

#[test]
fn follow_links_gui_surface_snapshot_exposes_active_tab_setting() {
    let root = test_root("follow-links-render-snapshot");
    fs::create_dir_all(&root).expect("root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    assert!(!app.gui_surface_snapshot().follow_links);
    app.shell.runtime.follow_links = true;
    assert!(app.gui_surface_snapshot().follow_links);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_narrow_results_header_and_rows_stay_inside_client_area() {
    for size in [
        egui::vec2(760.0, 560.0),
        egui::vec2(640.0, 400.0),
        egui::vec2(1200.0, 800.0),
    ] {
        for preview in [true, false] {
            for count in [8, 1, 10_000] {
                let mut harness = ResultsNavigationHarness::new(false);
                harness.size = size;
                harness
                    .app
                    .shell
                    .runtime
                    .committed_for_test_mut()
                    .results
                    .truncate(count);
                harness
                    .app
                    .shell
                    .runtime
                    .committed_for_test_mut()
                    .total_match_count = count;
                harness.app.shell.ui.set_show_preview(preview);
                let probe = harness.settle();
                let (_, _, viewport) = probe.scroll.expect("result viewport");
                let bounds = probe.header_bounds.expect("Results pane bounds");
                assert_eq!(probe.header_controls.len(), 2);
                let rightmost = probe
                    .header_controls
                    .iter()
                    .map(|(_, rect)| rect.right())
                    .fold(f32::NEG_INFINITY, f32::max);
                assert!((bounds.right() - rightmost).abs() <= 2.0,
                    "sort controls must end at the Results pane edge: bounds={bounds:?}, controls={:?}", probe.header_controls);
                for (label, rect) in &probe.header_controls {
                    assert!(rect.left() >= bounds.left() && rect.right() <= bounds.right(),
                    "header control must stay in Results pane: size={size:?}, preview={preview}, label={label}, rect={rect:?}, bounds={bounds:?}");
                }
                assert!(viewport.left() >= 0.0 && viewport.right() <= size.x,
                "results viewport must remain inside client area: size={size:?}, preview={preview}, viewport={viewport:?}");
                for (_, rect) in probe.row_rects {
                    assert!(
                        rect.left() >= viewport.left() - 1.0,
                        "row prefix must remain visible: rect={rect:?}, viewport={viewport:?}"
                    );
                }
                fs::remove_dir_all(&harness.root).expect("cleanup");
            }
        }
    }
}

#[test]
fn regression_long_root_text_does_not_cover_controls_at_minimum_width() {
    fn text_shape<'a>(shape: &'a egui::Shape, label: &str) -> Option<&'a egui::epaint::TextShape> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_shape(shape, label)),
            _ => None,
        }
    }
    let root = test_root(&format!("narrow-root-{}", "long-root-".repeat(12)));
    fs::create_dir_all(&root).expect("fixture root");
    let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
    let ctx = egui::Context::default();
    for size in [egui::vec2(640.0, 400.0), egui::vec2(760.0, 560.0)] {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut output = egui::FullOutput::default();
        for _ in 0..4 {
            output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.run_ui_frame(ui),
            );
        }
        let browse = output
            .shapes
            .iter()
            .find_map(|shape| text_shape(&shape.shape, "Browse..."))
            .expect("Browse button");
        let root_shape = output
            .shapes
            .iter()
            .find(|shape| text_shape(&shape.shape, &app.root_display_text()).is_some())
            .expect("selected root");
        assert!(
            root_shape.clip_rect.right() < browse.pos.x,
            "long selected root must be clipped before adjacent actions: clip={:?}, browse={:?}",
            root_shape.clip_rect,
            browse.pos
        );
        let preview = output
            .shapes
            .iter()
            .find_map(|shape| text_shape(&shape.shape, "Preview"))
            .expect("Preview toggle");
        assert!(
            screen.contains_rect(egui::Rect::from_min_size(
                preview.pos,
                preview.galley.size()
            )),
            "Preview toggle must fit"
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn dialog_footer_does_not_consume_unused_window_height() {
    let ctx = egui::Context::default();
    for _ in 0..3 {
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::Window::new("Footer sizing")
                .default_size(egui::vec2(400.0, 300.0))
                .show(ui.ctx(), |ui| {
                    let body = ui.label("Confirmation message").rect;
                    let button = render_dialogs::right_actions(ui, |ui| ui.button("Close")).rect;
                    assert!(button.top() - body.bottom() < 12.0,
                        "footer must follow content without stretching vertically: {body:?} {button:?}");
                });
        });
    }
}

#[test]
fn saved_theme_preference_overrides_system_and_system_mode_tracks_os() {
    use crate::runtime_config::ThemeMode;
    for (mode, preference) in [
        (ThemeMode::System, egui::ThemePreference::System),
        (ThemeMode::Dark, egui::ThemePreference::Dark),
        (ThemeMode::Light, egui::ThemePreference::Light),
    ] {
        let ctx = egui::Context::default();
        render_theme::apply_theme(&ctx, mode);
        assert_eq!(ctx.options(|options| options.theme_preference), preference);
        for system_theme in [egui::Theme::Light, egui::Theme::Dark] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    system_theme: Some(system_theme),
                    ..Default::default()
                },
                |_| {},
            );
            let expected = match mode {
                ThemeMode::System => system_theme,
                ThemeMode::Dark => egui::Theme::Dark,
                ThemeMode::Light => egui::Theme::Light,
            };
            assert_eq!(ctx.theme(), expected);
            let active = &ctx.global_style().visuals;
            if expected == egui::Theme::Light {
                assert_eq!(active.panel_fill, egui::Color32::from_gray(247));
                assert_eq!(active.extreme_bg_color, egui::Color32::WHITE);
                let glyph_edge = active.text_options.color_transfer_function;
                let half_covered = glyph_edge.alpha_from_coverage(0.5);
                assert!(
                    (0.53..=0.57).contains(&half_covered),
                    "light text should slightly strengthen partially covered pixels: {half_covered}"
                );
            } else {
                assert_eq!(active, &egui::Visuals::dark());
            }
        }
    }
}

#[test]
fn light_theme_chrome_and_body_text_are_neutral_gray() {
    let ctx = egui::Context::default();
    render_theme::apply_theme(&ctx, crate::runtime_config::ThemeMode::Light);
    let style = ctx.style_of(egui::Theme::Light);
    let visuals = &style.visuals;
    for color in [
        visuals.panel_fill,
        visuals.window_fill,
        visuals.text_edit_bg_color(),
        visuals.code_bg_color,
        visuals.window_stroke.color,
        visuals.widgets.inactive.bg_stroke.color,
        visuals.text_color(),
        visuals.weak_text_color(),
        visuals.strong_text_color(),
    ] {
        assert_eq!(color, egui::Color32::from_gray(color.r()), "{color:?}");
    }
}

#[test]
fn light_theme_buttons_use_rounded_neutral_fills_with_interaction_outlines() {
    use egui::widget_style::WidgetState;

    let ctx = egui::Context::default();
    render_theme::apply_theme(&ctx, crate::runtime_config::ThemeMode::Light);
    let style = ctx.style_of(egui::Theme::Light);
    let frame = |state| style.button_style(&Default::default(), state).frame;
    let idle = frame(WidgetState::Inactive);
    let hovered = frame(WidgetState::Hovered);
    let active = frame(WidgetState::Active);
    assert!(idle.fill.r() > hovered.fill.r() && hovered.fill.r() > active.fill.r());
    assert!(idle.stroke.is_empty());
    assert!(idle.corner_radius.nw >= 5);
    let backgrounds = [
        style.visuals.panel_fill,
        style.visuals.window_fill,
        style.visuals.extreme_bg_color,
    ];
    for surface in backgrounds {
        assert!(text_contrast(idle.fill, surface) >= 1.3);
    }
    for fill in [idle.fill, hovered.fill, active.fill] {
        assert_eq!(fill, egui::Color32::from_gray(fill.r()));
    }
    for (fill, stroke) in [
        (hovered.fill, hovered.stroke),
        (active.fill, active.stroke),
        (
            style.visuals.widgets.open.bg_fill,
            style.visuals.widgets.open.bg_stroke,
        ),
    ] {
        for color in [fill, stroke.color] {
            assert_eq!(color, egui::Color32::from_gray(color.r()), "{color:?}");
        }
        assert!(!stroke.is_empty());
        assert!(text_contrast(stroke.color, fill) >= 3.0);
        for surface in backgrounds {
            assert!(text_contrast(stroke.color, surface) >= 3.0);
        }
    }
}

#[test]
fn light_theme_button_paint_distinguishes_enabled_and_disabled_actions() {
    use crate::app::render::action_button;

    let ctx = egui::Context::default();
    render_theme::apply_theme(&ctx, crate::runtime_config::ThemeMode::Light);
    let background = ctx.style_of(egui::Theme::Light).visuals.panel_fill;
    let mut buttons = [egui::Rect::NOTHING; 2];
    let output = ctx.run_ui(egui::RawInput::default(), |ui| {
        buttons[0] = ui.add(action_button("Stop Indexing")).rect;
        let disabled = ui.add_enabled(false, action_button("Stop Indexing"));
        assert!(!disabled.enabled());
        buttons[1] = disabled.rect;
    });
    assert_eq!(buttons[0].size(), buttons[1].size());
    let [enabled, disabled] = buttons.map(|button| {
        output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                egui::Shape::Rect(rect) if rect.rect == button => Some(rect),
                _ => None,
            })
            .expect("painted button frame")
    });
    assert!(enabled.stroke.is_empty());
    assert!(
        !disabled.stroke.is_empty(),
        "disabled button needs a visible outline"
    );
    assert!((1.3..2.0).contains(&text_contrast(disabled.stroke.color, background)));
    let enabled_fill = background.blend(enabled.fill);
    let disabled_fill = background.blend(disabled.fill);
    assert!(text_contrast(enabled_fill, background) >= 1.3);
    assert!(text_contrast(disabled_fill, background) <= 1.05);
    assert!(text_contrast(enabled_fill, disabled_fill) >= 1.3);
}

#[test]
fn light_theme_secondary_text_and_controls_remain_readable() {
    let ctx = egui::Context::default();
    render_theme::apply_theme(&ctx, crate::runtime_config::ThemeMode::Light);
    let style = ctx.style_of(egui::Theme::Light);
    let visuals = &style.visuals;
    for surface in [
        visuals.panel_fill,
        visuals.window_fill,
        visuals.text_edit_bg_color(),
    ] {
        for ink in [
            visuals.text_color(),
            visuals.weak_text_color(),
            visuals.hyperlink_color,
            visuals.warn_fg_color,
            visuals.error_fg_color,
        ] {
            assert!(text_contrast(ink, surface) >= 4.5, "{ink:?} on {surface:?}");
        }
    }
    for widget in [
        &visuals.widgets.inactive,
        &visuals.widgets.hovered,
        &visuals.widgets.active,
        &visuals.widgets.open,
    ] {
        assert!(text_contrast(widget.text_color(), widget.weak_bg_fill) >= 4.5);
    }
    assert!(text_contrast(visuals.selection.stroke.color, visuals.selection.bg_fill) >= 4.5);
}

#[test]
fn native_titlebar_theme_follows_app_preference_and_releases_system_override() {
    use crate::runtime_config::ThemeMode;
    let ctx = egui::Context::default();
    // Reuse one context to catch a stale explicit override when returning to System.
    for (mode, expected) in [
        (ThemeMode::Dark, egui::SystemTheme::Dark),
        (ThemeMode::Light, egui::SystemTheme::Light),
        (ThemeMode::System, egui::SystemTheme::SystemDefault),
    ] {
        render_theme::apply_theme(&ctx, mode);
        let output = ctx.run_ui(egui::RawInput::default(), |_| {});
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.iter().any(|command| matches!(
                command, egui::ViewportCommand::SetTheme(theme) if *theme == expected
            )),
            "native titlebar theme must match {mode:?}: {commands:?}"
        );
        for system_theme in [egui::Theme::Dark, egui::Theme::Light] {
            let output = ctx.run_ui(
                egui::RawInput {
                    system_theme: Some(system_theme),
                    ..Default::default()
                },
                |_| {},
            );
            let expected_body = match mode {
                ThemeMode::Dark => egui::Theme::Dark,
                ThemeMode::Light => egui::Theme::Light,
                ThemeMode::System => system_theme,
            };
            assert_eq!(ctx.theme(), expected_body);
            assert!(
                !output.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .iter()
                    .any(|command| matches!(command, egui::ViewportCommand::SetTheme(_))),
                "idle frames must leave native System tracking in place"
            );
        }
    }
}

#[test]
fn modifier_click_uses_existing_pins_and_preserves_other_clicks() {
    let root = test_root("modifier-click");
    let mut app = FlistWalkerApp::new(root.clone(), 20, String::new());
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    app.shell.runtime.committed_for_test_mut().results = vec![(a.clone(), 0.0), (b.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.ui.show_preview = false;
    app.shell.runtime.tab_pin_moves_to_next_row = true;
    let ctx = egui::Context::default();
    let click = |app: &mut FlistWalkerApp, row, enabled, primary, shift, double| {
        app.shell.runtime.modifier_click_pins_enabled = enabled;
        render_panels::begin_result_render_probe(if double {
            render_panels::TestResultRowInteraction::DoubleClick(row)
        } else {
            render_panels::TestResultRowInteraction::Click(row)
        });
        let _ = ctx.run_ui(
            egui::RawInput {
                modifiers: egui::Modifiers {
                    command: primary,
                    ctrl: primary && !cfg!(target_os = "macos"),
                    mac_cmd: primary && cfg!(target_os = "macos"),
                    shift,
                    ..Default::default()
                },
                ..Default::default()
            },
            |ui| render_panels::render_results_list(app, ui),
        );
        render_panels::take_result_render_probe()
    };
    click(&mut app, 1, true, true, false, false);
    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert!(app.shell.runtime.pinned_paths.contains(&b));
    assert!(click(&mut app, 1, true, true, false, true)
        .action_rows
        .is_empty());
    assert!(app.shell.runtime.pinned_paths.contains(&b));
    click(&mut app, 1, true, true, false, false);
    assert!(app.shell.runtime.pinned_paths.is_empty());
    click(&mut app, 0, false, true, false, false);
    click(&mut app, 1, true, false, false, false);
    assert!(app.shell.runtime.pinned_paths.is_empty());
    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert_eq!(
        click(&mut app, 0, true, true, true, true).action_rows,
        vec![0]
    );
    assert!(app.shell.runtime.pinned_paths.is_empty());
}

#[test]
fn modifier_click_rejects_a_row_replaced_between_press_and_release() {
    let root = test_root("modifier-index-identity");
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    let mut app = FlistWalkerApp::new(root, 20, String::new());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().results = vec![(a.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let ctx = egui::Context::default();
    let modifiers = egui::Modifiers {
        command: true,
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        ..Default::default()
    };
    let clock = std::cell::Cell::new(0.0);
    let frame = |app: &mut FlistWalkerApp, events| {
        render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
        clock.set(clock.get() + 0.05);
        let _ = ctx.run_ui(
            egui::RawInput {
                time: Some(clock.get()),
                modifiers,
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| render_panels::render_results_list(app, ui),
        );
        render_panels::take_result_render_probe()
    };
    let probe = frame(&mut app, vec![]);
    let pos = probe.row_rects[0].1.center();
    frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
    frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        }],
    );
    app.replace_results_snapshot(vec![(b.clone(), 0.0)], true);
    frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        }],
    );
    assert!(
        app.shell.runtime.pinned_paths.is_empty(),
        "index replacement must not pin the new row"
    );
    // A complete fast click can arrive in one frame; press identity still comes from the previous painted snapshot.
    clock.set(clock.get() + 1.0);
    frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ],
    );
    assert!(app.shell.runtime.pinned_paths.contains(&b));
    frame(
        &mut app,
        vec![
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ],
    );
    assert!(
        app.shell.runtime.pinned_paths.contains(&b),
        "fast double click must toggle only once"
    );
    app.shell.runtime.pinned_paths.clear();
    // A full gesture on the new snapshot must still pin the clicked path.
    clock.set(clock.get() + 1.0);
    frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers,
        }],
    );
    frame(
        &mut app,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        }],
    );
    assert!(!app.shell.runtime.pinned_paths.contains(&a));
    assert!(app.shell.runtime.pinned_paths.contains(&b));
}

struct ModifierPointerHarness {
    app: FlistWalkerApp,
    ctx: egui::Context,
    time: f64,
    focused: bool,
    pos: egui::Pos2,
}

impl ModifierPointerHarness {
    fn new(focused: bool) -> Self {
        let root = test_root("pointer-event-modifiers");
        let mut app = FlistWalkerApp::new(root.clone(), 20, String::new());
        app.shell.runtime.committed_for_test_mut().results =
            vec![(root.join("a.txt"), 0.0), (root.join("b.txt"), 0.0)];
        app.shell.runtime.committed_for_test_mut().current_row = Some(0);
        app.shell.ui.show_preview = false;
        let mut harness = Self {
            app,
            ctx: egui::Context::default(),
            time: 0.0,
            focused,
            pos: egui::Pos2::ZERO,
        };
        harness.frame(egui::Modifiers::NONE, focused, vec![]);
        let probe = harness.frame(egui::Modifiers::NONE, focused, vec![]);
        harness.pos = probe.row_rects[1].1.center();
        harness
    }

    fn frame(
        &mut self,
        modifiers: egui::Modifiers,
        focused: bool,
        mut events: Vec<egui::Event>,
    ) -> render_panels::ResultRenderProbe {
        if focused != self.focused {
            events.insert(0, egui::Event::WindowFocused(focused));
        }
        self.focused = focused;
        self.time += 0.05;
        render_panels::begin_result_render_probe(render_panels::TestResultRowInteraction::None);
        let _ = self.ctx.run_ui(
            egui::RawInput {
                time: Some(self.time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                modifiers,
                focused,
                events,
                ..Default::default()
            },
            |ui| render_panels::render_results_list(&mut self.app, ui),
        );
        render_panels::take_result_render_probe()
    }

    fn click(
        &mut self,
        event_modifiers: egui::Modifiers,
        frame_modifiers: egui::Modifiers,
    ) -> render_panels::ResultRenderProbe {
        let mut events = vec![egui::Event::PointerMoved(self.pos)];
        for pressed in [true, false] {
            events.push(egui::Event::PointerButton {
                pos: self.pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: event_modifiers,
            });
        }
        self.frame(frame_modifiers, true, events)
    }

    fn primary() -> egui::Modifiers {
        egui::Modifiers {
            command: true,
            ctrl: !cfg!(target_os = "macos"),
            mac_cmd: cfg!(target_os = "macos"),
            ..Default::default()
        }
    }
}

#[test]
fn modifier_click_uses_event_modifiers_after_key_release_before_frame() {
    for initially_focused in [true, false] {
        let mut h = ModifierPointerHarness::new(initially_focused);
        h.click(ModifierPointerHarness::primary(), egui::Modifiers::NONE);
        assert_eq!(
            h.app.shell.runtime.current_row,
            Some(1),
            "click was delivered"
        );
        assert!(h.app.shell.runtime.pinned_paths.contains(&h.app.shell.runtime.results[1].0), "click-time modifier must survive release before render (initially_focused={initially_focused})");
    }
}

#[test]
fn modifier_click_activation_with_held_key_keeps_painted_target() {
    let mut h = ModifierPointerHarness::new(false);
    h.click(
        ModifierPointerHarness::primary(),
        ModifierPointerHarness::primary(),
    );
    assert_eq!(h.app.shell.runtime.current_row, Some(1));
    assert_eq!(h.app.shell.runtime.pinned_paths.len(), 1);
}

#[test]
fn ordinary_click_does_not_use_modifier_pressed_after_the_click() {
    let mut h = ModifierPointerHarness::new(true);
    h.click(egui::Modifiers::NONE, ModifierPointerHarness::primary());
    assert_eq!(h.app.shell.runtime.current_row, Some(1));
    assert!(h.app.shell.runtime.pinned_paths.is_empty());
}

#[test]
fn modifier_double_click_after_key_release_never_activates() {
    let mut h = ModifierPointerHarness::new(true);
    h.click(
        ModifierPointerHarness::primary(),
        ModifierPointerHarness::primary(),
    );
    assert_eq!(h.app.shell.runtime.pinned_paths.len(), 1);
    let second = h.click(ModifierPointerHarness::primary(), egui::Modifiers::NONE);
    assert!(
        second.action_rows.is_empty(),
        "modifier release must not turn the second click into activation"
    );
    assert_eq!(h.app.shell.runtime.pinned_paths.len(), 1);
}

#[test]
fn shift_double_click_keeps_event_modifier_after_key_release() {
    let mut h = ModifierPointerHarness::new(true);
    let shift = egui::Modifiers {
        shift: true,
        ..Default::default()
    };
    h.click(shift, egui::Modifiers::NONE);
    let second = h.click(shift, egui::Modifiers::NONE);
    assert_eq!(second.action_rows, vec![1]);
    assert_eq!(second.action_parent_rows, vec![1]);
    assert!(h.app.shell.runtime.pinned_paths.is_empty());
}

#[test]
fn modifier_click_uses_event_modifiers_across_press_and_release_frames() {
    let mut h = ModifierPointerHarness::new(true);
    let primary = ModifierPointerHarness::primary();
    h.frame(
        egui::Modifiers::NONE,
        true,
        vec![
            egui::Event::PointerMoved(h.pos),
            egui::Event::PointerButton {
                pos: h.pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: primary,
            },
        ],
    );
    h.frame(
        egui::Modifiers::NONE,
        true,
        vec![egui::Event::PointerButton {
            pos: h.pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: primary,
        }],
    );
    assert_eq!(h.app.shell.runtime.current_row, Some(1));
    assert_eq!(h.app.shell.runtime.pinned_paths.len(), 1);
}

#[test]
fn modifier_click_without_painted_target_remains_fail_closed() {
    let mut h = ModifierPointerHarness::new(true);
    h.app.shell.ui.painted_rows.clear();
    h.click(
        ModifierPointerHarness::primary(),
        ModifierPointerHarness::primary(),
    );
    assert_eq!(
        h.app.shell.runtime.current_row,
        Some(1),
        "ordinary selection is still allowed"
    );
    assert!(
        h.app.shell.runtime.pinned_paths.is_empty(),
        "an unverified painted target cannot be pinned"
    );
}

#[test]
fn double_click_rejects_a_row_replaced_during_the_gesture() {
    for after_press in [true, false] {
        let mut h = ModifierPointerHarness::new(true);
        let plain = egui::Modifiers::NONE;
        h.click(plain, plain);
        let pos = h.pos;
        let button = move |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: plain,
        };
        if after_press {
            h.frame(plain, true, vec![button(true)]);
        }
        h.app
            .shell
            .runtime
            .committed_for_test_mut()
            .results
            .swap(0, 1);
        if !after_press {
            h.frame(plain, true, vec![]);
            h.frame(plain, true, vec![button(true)]);
        }
        let result = h.frame(plain, true, vec![button(false)]);
        assert!(result.action_rows.is_empty(), "replacement executed");
    }
}

fn result_repaint_fixture(
    label: &str,
) -> (
    FlistWalkerApp,
    egui::Context,
    mpsc::Receiver<egui::ViewportId>,
) {
    let root = test_root(label);
    let mut app = FlistWalkerApp::new(root, 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    let ctx = egui::Context::default();
    // Finish egui's startup passes. Only a new immediate request can wake us.
    for _ in 0..4 {
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.schedule_frame_repaint(ui.ctx())
        });
    }
    let (tx, rx) = mpsc::channel();
    ctx.set_request_repaint_callback(move |event| {
        if event.delay.is_zero() {
            let _ = tx.send(event.viewport_id);
        }
    });
    (app, ctx, rx)
}

#[test]
fn result_repaint_search_wakes_root_after_publication() {
    let (mut app, _ctx, wake) = result_repaint_fixture("search-result-wake");
    let path = app.shell.runtime.root.join("selected.txt");
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![file_entry(path.clone())]);
    app.shell.runtime.query_state.query = "selected".into();
    app.enqueue_search_request();
    assert_eq!(
        wake.recv_timeout(Duration::from_secs(2))
            .expect("search completed without repaint"),
        egui::ViewportId::ROOT
    );
    assert!(app.shell.search.in_progress());
    app.poll_search_response();
    assert!(!app.shell.search.in_progress());
    assert_eq!(app.shell.runtime.results[0].0, path);
}

#[test]
fn result_repaint_shown_sort_wakes_root_after_publication() {
    let (mut app, _ctx, wake) = result_repaint_fixture("metadata-result-wake");
    let root = app.shell.runtime.root.clone();
    fs::create_dir_all(&root).unwrap();
    let small = root.join("a.txt");
    let large = root.join("b.txt");
    fs::write(&small, "a").unwrap();
    fs::write(&large, "longer").unwrap();
    app.replace_results_snapshot(vec![(small, 2.0), (large.clone(), 1.0)], false);
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    assert!(app.shell.worker_bus.sort.in_progress);
    assert_eq!(
        wake.recv_timeout(Duration::from_secs(2))
            .expect("metadata completed without repaint"),
        egui::ViewportId::ROOT
    );
    app.poll_sort_response();
    assert!(!app.shell.worker_bus.sort.in_progress);
    assert_eq!(app.shell.runtime.results[0].0, large);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn result_repaint_ignores_superseded_and_inactive_ids_and_coalesces_completions() {
    let (mut app, _ctx, wake) = result_repaint_fixture("result-wake-ownership");
    let tab = app.current_tab_id();
    let (old, _) = app.shell.search.begin_active_request(tab);
    let (search, _) = app.shell.search.begin_active_request(tab);
    let old_sort = app.shell.worker_bus.sort.begin_request();
    let stale = app.bind_sort_request_to_tab(old_sort, tab.unwrap());
    let sort = app.shell.worker_bus.sort.begin_request();
    let route = app.bind_sort_request_to_tab(sort, tab.unwrap());
    app.shell.search.repaint.published(old);
    assert!(wake.try_recv().is_err());

    app.create_new_tab();
    assert_ne!(app.current_tab_id(), tab);
    app.shell.search.repaint.published(search);
    app.shell.worker_bus.sort.repaint.sort_published(&stale);
    assert!(wake.try_recv().is_err());

    app.switch_to_tab_index(0);
    assert_eq!(app.current_tab_id(), tab);
    assert_eq!(app.shell.search.pending_request_id(), Some(search));
    assert_eq!(app.shell.worker_bus.sort.pending_request_id, Some(sort));
    app.shell.search.repaint.published(search);
    app.shell.worker_bus.sort.repaint.sort_published(&route);
    assert_eq!(wake.try_recv().unwrap(), egui::ViewportId::ROOT);
    assert!(wake.try_recv().is_err());
}

#[test]
fn result_repaint_keeps_a_fallback_timer_without_spinning_at_60_hz() {
    let (mut app, ctx, wake) = result_repaint_fixture("result-wake-timer");
    app.shell.search.begin_active_request(app.current_tab_id());
    let output = ctx.run_ui(
        egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        },
        |ui| {
            app.schedule_frame_repaint(ui.ctx());
        },
    );
    assert_eq!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::from_millis(16)
    );
    assert!(wake.try_recv().is_err());
    let id = app.shell.search.pending_request_id().unwrap();
    app.shell.search.clear_active_request_state();
    app.shell.search.repaint.published(id);
    assert!(wake.try_recv().is_err());
}

#[test]
fn result_repaint_background_sort_wakes_root_and_keeps_active_selection() {
    let (mut app, _ctx, wake) = result_repaint_fixture("background-sort-wake");
    let bg = app.current_tab_id().unwrap();
    app.create_new_tab();
    let active = app.current_tab_id();
    let path = app.shell.runtime.root.join("visible");
    app.replace_results_snapshot(vec![(path.clone(), 1.0)], false);
    let other = app.shell.runtime.root.join("other");
    let state = &mut app.shell.tabs.get_mut(0).unwrap().result_state;
    state.committed.base_results = vec![(other.clone(), 1.0)];
    state.result_sort_mode = ResultSortMode::SizeDesc;
    assert!(
        crate::app::result_reducer::request_background_sort_metadata(
            &mut app,
            bg,
            ResultSortMode::SizeDesc,
            vec![other.clone()],
            Some(51),
        )
    );
    assert_eq!(
        wake.recv_timeout(Duration::from_secs(2))
            .expect("background sort did not wake GUI"),
        egui::ViewportId::ROOT
    );
    app.poll_sort_response();
    let bg = &app.shell.tabs.get(0).unwrap().result_state;
    assert!(!bg.sort_in_progress);
    assert_eq!(bg.committed.results[0].0, other);
    assert_eq!(bg.committed.total_match_count, 51);
    assert_eq!(app.current_tab_id(), active);
    assert_eq!(app.shell.runtime.results[0].0, path);
}

#[test]
fn result_repaint_background_sort_wait_keeps_fallback_and_yield_reschedules() {
    let (mut app, ctx, wake) = result_repaint_fixture("background-sort-fallback");
    let bg = app.current_tab_id().unwrap();
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    let path = app.shell.runtime.root.join("other");
    let state = &mut app.shell.tabs.get_mut(0).unwrap().result_state;
    state.committed.base_results = vec![(path.clone(), 1.0)];
    state.result_sort_mode = ResultSortMode::SizeDesc;
    let (tx, requests) = mpsc::channel();
    let (replies, rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.shell.worker_bus.sort.rx = rx;
    assert!(
        crate::app::result_reducer::request_background_sort_metadata(
            &mut app,
            bg,
            ResultSortMode::SizeDesc,
            vec![path.clone()],
            Some(51),
        )
    );
    let req = requests.try_recv().unwrap();
    // An empty poll must not turn a slow filesystem into a busy loop.
    app.poll_sort_response();
    let output = ctx.run_ui(
        egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        },
        |ui| app.schedule_frame_repaint(ui.ctx()),
    );
    assert_eq!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::from_millis(16)
    );
    assert!(wake.try_recv().is_err());
    // A coalesced notification can cover more than a single poll's budget.
    for offset in (0..=8).rev() {
        replies
            .send(SortMetadataResponse {
                request_id: req.request_id + offset,
                mode: req.mode,
                entries: vec![(path.clone(), SortMetadata::default())],
            })
            .unwrap();
    }
    app.poll_sort_response();
    assert!(app.shell.tabs.get(0).unwrap().result_state.sort_in_progress);
    assert_eq!(wake.try_recv().unwrap(), egui::ViewportId::ROOT);
    for _ in 0..8 {
        app.poll_sort_response();
    }
    assert!(!app.shell.tabs.get(0).unwrap().result_state.sort_in_progress);
    assert_eq!(app.sort_request_tab(req.request_id), None);
}

#[test]
fn result_repaint_preview_wakes_for_known_handoff_and_more() {
    for (known, more) in [(true, false), (false, false), (true, true)] {
        let (mut app, ctx, wake) = result_repaint_fixture("preview-result-wake");
        let root = app.shell.runtime.root.clone();
        fs::create_dir_all(&root).unwrap();
        let path = root.join("sample.txt");
        fs::write(&path, "sample\n".repeat(601)).unwrap();
        app.shell.ui.show_preview = true;
        app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.)];
        app.shell.runtime.committed_for_test_mut().current_row = Some(0);
        if known {
            app.set_entry_kind(&path, EntryKind::file());
        }
        if more {
            app.request_preview_for_current();
            assert_eq!(
                wake.recv_timeout(Duration::from_secs(2))
                    .expect("initial preview wake"),
                egui::ViewportId::ROOT
            );
            app.poll_preview_response();
            assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 100);
            for _ in 0..4 {
                let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.schedule_frame_repaint(ui.ctx())
                });
            }
            while wake.try_recv().is_ok() {}
            app.request_paged_preview_more();
        } else {
            app.request_preview_for_current();
        }
        assert_eq!(
            wake.recv_timeout(Duration::from_secs(2))
                .expect("preview completed without repaint"),
            egui::ViewportId::ROOT
        );
        app.poll_preview_response();
        assert_eq!(
            app.paged_preview_for_current().unwrap().line_count(),
            if more { 600 } else { 100 }
        );
    }
}

#[test]
fn result_repaint_preview_keeps_fallback_without_spinning() {
    let (mut app, ctx, wake) = result_repaint_fixture("preview-fallback");
    app.shell.worker_bus.preview.begin_request();
    app.paged_preview_view.busy = true;
    let output = ctx.run_ui(
        egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        },
        |ui| app.schedule_frame_repaint(ui.ctx()),
    );
    assert_eq!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::from_millis(16)
    );
    assert!(wake.try_recv().is_err());
}

#[test]
fn result_repaint_canceled_preview_wakes_to_release_next_slot() {
    let (mut app, ctx, wake) = result_repaint_fixture("preview-cancel-wake");
    let bus = &mut app.shell.worker_bus.preview;
    let (tx, rx) = mpsc::channel();
    let worker = std::mem::replace(&mut bus.tx, tx);
    let request = |id| PreviewRequest {
        request_id: id,
        revalidate: false,
        path: app.shell.runtime.root.join("missing.txt"),
        is_dir: false,
        document: None,
    };
    let first = bus.begin_request();
    assert!(bus.queue_request(request(first)).is_ok());
    let next = bus.begin_request();
    assert!(bus.queue_request(request(next)).is_ok());
    worker.send(rx.try_recv().unwrap()).unwrap();
    assert_eq!(
        wake.recv_timeout(Duration::from_secs(2)).unwrap(),
        egui::ViewportId::ROOT
    );
    let response = bus.rx.try_recv().unwrap();
    assert!(response.canceled);
    assert_eq!(response.request_id, first);
    assert!(bus.settle_response(first).is_ok());
    assert_eq!(rx.try_recv().unwrap().request_id, next);
    for _ in 0..4 {
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {});
    }
    while wake.try_recv().is_ok() {}
    bus.repaint.published(first);
    assert!(wake.try_recv().is_err());
    bus.repaint.published(next);
    assert_eq!(wake.try_recv().unwrap(), egui::ViewportId::ROOT);
}

#[test]
fn tc_151_background_walker_waits_between_polls_at_60_and_120_hz() {
    let (mut app, ctx, wake) = result_repaint_fixture("walker-background-wait");
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    let background = &mut app.shell.tabs.get_mut(0).unwrap().index_state;
    background.build.index.source = IndexSource::Walker;
    background.index_in_progress = true;
    for hz in [60., 120.] {
        let output = ctx.run_ui(
            egui::RawInput {
                predicted_dt: 1.0 / hz,
                ..Default::default()
            },
            |ui| app.schedule_frame_repaint(ui.ctx()),
        );
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::from_millis(8),
            "{hz} Hz"
        );
        assert!(wake.try_recv().is_err());
    }
}

#[test]
fn result_repaint_background_preview_alone_preserves_fallback() {
    let (mut app, ctx, wake) = result_repaint_fixture("background-preview-fallback");
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    app.shell.tabs.get_mut(0).unwrap().preview_in_progress = true;
    let output = ctx.run_ui(
        egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        },
        |ui| app.schedule_frame_repaint(ui.ctx()),
    );
    assert_eq!(
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        Duration::from_millis(16)
    );
    assert!(wake.try_recv().is_err());
}

#[test]
fn tc_151_root_dropdown_arms_the_new_index_before_the_input_frame_returns() {
    let (mut app, ctx, wake) = result_repaint_fixture("index-input-wake");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    let root = app.shell.runtime.root.clone();
    let next = root.join("second");
    app.shell.features.root_browser.saved_roots = vec![root, next.clone()];
    app.open_root_dropdown(&ctx);
    app.move_root_dropdown_selection(1);
    let input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let mut handled = false;
    let _ = ctx.run_ui(input, |ui| {
        if !handled {
            handled = true;
            assert!(app.run_update_cycle(ui));
        }
    });
    let req = rx.try_recv().expect("Enter did not start indexing");
    assert_eq!(req.root, next);
    assert_eq!(app.shell.indexing.pending_request_id, Some(req.request_id));
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&req.request_id].clone();
    // Discard egui's own input/popup repaints without giving the app
    // another pass to register its wake. Started must wake independently.
    for _ in 0..4 {
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {});
    }
    while wake.try_recv().is_ok() {}
    mailbox
        .try_publish(IndexResponse::Started {
            request_id: req.request_id,
            source: IndexSource::FileList(next.join("FileList.txt")),
        })
        .unwrap();
    assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
    assert!(wake.try_recv().is_err());
    app.poll_index_response();
    assert_eq!(
        app.shell.indexing.build.index.source,
        IndexSource::FileList(next.join("FileList.txt"))
    );
}

#[test]
fn tc_151_filelist_progress_waits_for_source_without_spinning_or_losing_started() {
    for (filelist, already_started) in [(false, false), (true, false), (true, true)] {
        let (mut app, ctx, wake) = result_repaint_fixture("index-source-wake");
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = tx;
        app.request_index_refresh();
        let id = rx.try_recv().unwrap().request_id;
        let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&id].clone();
        let source = if filelist {
            IndexSource::FileList(app.shell.runtime.root.join("FileList.txt"))
        } else {
            IndexSource::Walker
        };
        let publish = || {
            mailbox
                .try_publish(IndexResponse::Started {
                    request_id: id,
                    source: source.clone(),
                })
                .unwrap()
        };
        if already_started {
            publish();
        }
        assert!(matches!(
            app.shell.indexing.build.index.source,
            IndexSource::None
        ));
        let output = ctx.run_ui(
            egui::RawInput {
                predicted_dt: 1.0 / 60.0,
                ..Default::default()
            },
            |ui| app.schedule_frame_repaint(ui.ctx()),
        );
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if already_started {
            assert!(delay.is_zero());
        } else {
            assert_eq!(delay, Duration::from_millis(8));
            assert!(wake.try_recv().is_err());
            publish();
        }
        assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
        assert!(wake.try_recv().is_err());
        app.poll_index_response();
        assert_eq!(app.shell.indexing.build.index.source, source);
    }
}

#[test]
fn tc_151_kind_io_wait_paces_repaints_without_delaying_ready_work() {
    let (mut app, ctx, wake) = result_repaint_fixture("kind-io-wait");
    let (tx, requests) = bounded_request_channel(1);
    app.shell.worker_bus.kind.tx = tx;
    let delays = |app: &mut FlistWalkerApp| {
        [60., 120., 240.].map(|hz| {
            ctx.run_ui(
                egui::RawInput {
                    predicted_dt: 1.0 / hz,
                    ..Default::default()
                },
                |ui| app.schedule_frame_repaint(ui.ctx()),
            )
            .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        })
    };
    app.queue_kind_resolution(app.shell.runtime.root.join("first"));
    app.pump_kind_resolution_requests();
    let _held = requests.try_recv().unwrap();
    let waiting = delays(&mut app);
    app.shell.worker_bus.action.in_progress = true;
    let concurrent = delays(&mut app);
    app.shell.worker_bus.action.in_progress = false;
    app.queue_kind_resolution(app.shell.runtime.root.join("second"));
    app.queue_kind_resolution(app.shell.runtime.root.join("third"));
    app.pump_kind_resolution_requests();
    assert_eq!(app.shell.indexing.build.pending_kind_paths.len(), 1);
    let full = delays(&mut app);
    let _second = requests.try_recv().unwrap();
    let ready = delays(&mut app);
    eprintln!("60/120/240 Hz: waiting={waiting:?} full={full:?} ready={ready:?} concurrent={concurrent:?}");
    assert_eq!(waiting, [Duration::from_millis(16); 3]);
    assert_eq!(full, waiting);
    assert_eq!(concurrent, ready);
    assert!(ready[0].is_zero());
    app.pump_kind_resolution_requests();
    assert_eq!(delays(&mut app), waiting);
    while wake.try_recv().is_ok() {}
    ctx.request_repaint();
    assert_eq!(wake.try_recv().unwrap(), egui::ViewportId::ROOT);
}

#[test]
fn tc_151_walker_idle_wakes_for_each_refill_and_terminal_without_polling_at_frame_rate() {
    let (mut app, ctx, wake) = result_repaint_fixture("walker-idle-wake");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.shell.runtime.use_filelist = false;
    app.request_index_refresh();
    let request_id = rx.try_recv().unwrap().request_id;
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&request_id].clone();
    mailbox
        .try_publish(IndexResponse::Started {
            request_id,
            source: IndexSource::Walker,
        })
        .unwrap();
    app.poll_index_response();
    let frame = |app: &mut FlistWalkerApp, hz: f32| {
        ctx.run_ui(
            egui::RawInput {
                predicted_dt: 1.0 / hz,
                ..Default::default()
            },
            |ui| app.schedule_frame_repaint(ui.ctx()),
        )
        .viewport_output[&egui::ViewportId::ROOT]
            .repaint_delay
    };
    let root = app.shell.runtime.root.clone();
    let publish = |name: &str| {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id,
                entries: vec![IndexEntry {
                    path: root.join(name),
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            })
            .unwrap()
    };
    for (i, name) in ["first", "after-pause"].into_iter().enumerate() {
        // Consume egui's follow-up pass before simulating a stalled reader.
        for _ in 0..3 {
            frame(&mut app, 60.);
        }
        while wake.try_recv().is_ok() {}
        for hz in [60., 120., 240.] {
            assert_eq!(frame(&mut app, hz), Duration::from_millis(100));
        }
        assert!(wake.try_recv().is_err());
        publish(name);
        assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
        assert!(wake.try_recv().is_err());
        app.poll_index_response();
        assert_eq!(app.shell.indexing.build.live_len(), i + 1);
    }
    for _ in 0..3 {
        frame(&mut app, 60.);
    }
    app.shell.indexing.kind_resolution_in_progress = true;
    let concurrent = frame(&mut app, 60.);
    assert!(!concurrent.is_zero() && concurrent <= Duration::from_millis(16));
    app.shell.indexing.kind_resolution_in_progress = false;
    let loan = app.shell.indexing.build.lend_search_entries().unwrap();
    assert_eq!(frame(&mut app, 60.), Duration::from_millis(8));
    while wake.try_recv().is_ok() {}
    publish("held");
    assert!(wake.try_recv().is_err());
    drop(loan);
    // A row published before arming must wake the newly available consumer.
    assert!(frame(&mut app, 60.).is_zero());
    app.poll_index_response();
    assert_eq!(app.shell.indexing.build.live_len(), 3);
    for _ in 0..3 {
        frame(&mut app, 60.);
    }
    while wake.try_recv().is_ok() {}
    mailbox
        .try_publish(IndexResponse::Canceled { request_id })
        .unwrap();
    assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
}

#[test]
fn tc_151_filelist_progress_wakes_on_refill_or_ready_batch_at_120_hz() {
    let (mut app, ctx, wake) = result_repaint_fixture("filelist-progress");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.request_index_refresh();
    let id = rx.try_recv().unwrap().request_id;
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&id].clone();
    app.shell.indexing.build.index.source =
        IndexSource::FileList(app.shell.runtime.root.join("FileList.txt"));
    let frame = |app: &mut FlistWalkerApp| {
        ctx.run_ui(
            egui::RawInput {
                predicted_dt: 1.0 / 120.0,
                ..Default::default()
            },
            |ui| app.schedule_frame_repaint(ui.ctx()),
        )
        .viewport_output[&egui::ViewportId::ROOT]
            .repaint_delay
    };
    assert!(!frame(&mut app).is_zero());
    assert!(wake.try_recv().is_err());
    for _ in 0..2 {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id: id,
                entries: vec![IndexEntry {
                    path: PathBuf::from("visible"),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: true,
                }],
            })
            .unwrap();
    }
    assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
    assert!(wake.try_recv().is_err());
    for _ in 0..3 {
        assert!(frame(&mut app).is_zero(), "ready batch waited on a timer");
    }
    app.poll_index_response();
    assert_eq!(entries_count_from_status(&app.status_line_text()), 2);
    for _ in 0..3 {
        frame(&mut app);
    }
    assert!(
        !frame(&mut app).is_zero(),
        "no spinning while the producer is idle"
    );
}

#[test]
fn tc_151_filelist_progress_paces_batches_while_search_reads_the_prefix() {
    for (before_frame, handoff) in [(false, false), (true, false), (false, true)] {
        let (mut app, ctx, wake) = result_repaint_fixture("filelist-search-cadence");
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = tx;
        app.request_index_refresh();
        let id = rx.try_recv().unwrap().request_id;
        let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&id].clone();
        let root = app.shell.runtime.root.clone();
        let build = &mut app.shell.indexing.build;
        build.index.source = IndexSource::FileList(root.join("FileList.txt"));
        build.index.entries.push(file_entry(root.join("prefix")));
        let borrowed = build.lend_search_entries().unwrap();
        build.index.entries.push(file_entry(root.join("tail")));
        if handoff {
            app.shell
                .indexing
                .background_states
                .entry(id)
                .or_default()
                .entries
                .push_back(file_entry(root.join("promoted")));
        }
        for i in 0..4 {
            mailbox
                .try_publish(IndexResponse::Batch {
                    request_id: id,
                    entries: vec![IndexEntry {
                        path: root.join(i.to_string()),
                        kind: EntryKind::filelist_hint(1).unwrap(),
                        kind_known: false,
                    }],
                })
                .unwrap();
        }
        let frame = |app: &mut FlistWalkerApp, hz: f32| {
            ctx.run_ui(
                egui::RawInput {
                    predicted_dt: 1.0 / hz,
                    ..Default::default()
                },
                |ui| app.schedule_frame_repaint(ui.ctx()),
            )
            .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        if !before_frame {
            for hz in [60., 120., 240.] {
                assert_eq!(
                    frame(&mut app, hz),
                    std::time::Duration::from_millis(8),
                    "{hz} Hz"
                );
            }
            assert!(wake.try_recv().is_err(), "no wake just for pressure");
        }
        mailbox
            .try_publish(IndexResponse::Canceled { request_id: id })
            .unwrap();
        if before_frame {
            assert!(
                frame(&mut app, 60.).is_zero(),
                "terminal raced registration"
            );
        }
        assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
        // egui schedules one follow-up pass for each immediate request.
        // The terminal stays behind the data, with no further immediate wake.
        assert!(frame(&mut app, 60.).is_zero());
        assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
        for _ in 0..3 {
            assert_eq!(frame(&mut app, 60.), std::time::Duration::from_millis(8));
        }
        assert!(wake.try_recv().is_err(), "the terminal only wakes once");
        drop(borrowed);
        assert!(frame(&mut app, 60.).is_zero(), "refill after search");
    }
}

#[test]
fn tc_151_filelist_progress_paces_terminal_drain_until_search_releases() {
    let (mut app, ctx, wake) = result_repaint_fixture("filelist-borrowed-terminal");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.request_index_refresh();
    let request_id = rx.try_recv().unwrap().request_id;
    let root = app.shell.runtime.root.clone();
    let indexing = &mut app.shell.indexing;
    let source = IndexSource::FileList(root.join("FileList.txt"));
    indexing.build.index.source = source.clone();
    indexing
        .build
        .index
        .entries
        .push(file_entry(root.join("prefix")));
    let borrowed = indexing.build.lend_search_entries().unwrap();
    indexing.pending_finish = Some(PendingActiveIndexFinish { request_id, source });
    indexing.in_progress = false;
    assert!(!app.try_finish_active_index_after_pending_drain());
    let delay = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            app.schedule_frame_repaint(ui.ctx())
        })
        .viewport_output[&egui::ViewportId::ROOT]
        .repaint_delay;
    assert_eq!(delay, std::time::Duration::from_millis(8));
    assert!(wake.try_recv().is_err());
    drop(borrowed);
    assert!(app.try_finish_active_index_after_pending_drain());
}

#[test]
fn tc_151_filelist_coalesces_steady_progress_but_wakes_on_pressure_and_terminal() {
    let (mut app, ctx, wake) = result_repaint_fixture("filelist-cadence");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.request_index_refresh();
    let id = rx.try_recv().unwrap().request_id;
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&id].clone();
    app.shell.indexing.build.index.source =
        IndexSource::FileList(app.shell.runtime.root.join("FileList.txt"));
    let publish = || {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id: id,
                entries: vec![IndexEntry {
                    path: PathBuf::from("visible"),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: false,
                }],
            })
            .unwrap()
    };
    let frame = |app: &mut FlistWalkerApp| {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            app.schedule_frame_repaint(ui.ctx())
        })
        .viewport_output[&egui::ViewportId::ROOT]
            .repaint_delay
    };
    publish();
    app.poll_index_response();
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1);
    let delay = frame(&mut app);
    app.shell.indexing.kind_resolution_in_progress = true;
    for hz in [60., 240.] {
        let concurrent = ctx
            .run_ui(
                egui::RawInput {
                    predicted_dt: 1.0 / hz,
                    ..Default::default()
                },
                |ui| app.schedule_frame_repaint(ui.ctx()),
            )
            .viewport_output[&egui::ViewportId::ROOT]
            .repaint_delay;
        assert_eq!(concurrent, std::time::Duration::from_millis(8), "{hz} Hz");
    }
    app.shell.indexing.kind_resolution_in_progress = false;
    assert!(
        !delay.is_zero() && delay <= std::time::Duration::from_millis(9),
        "{delay:?}"
    );
    publish();
    assert!(wake.try_recv().is_err());
    assert!(
        !frame(&mut app).is_zero(),
        "a partial refill raced the GUI drain"
    );
    for _ in 1..4 {
        publish();
    }
    assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
    app.poll_index_response();
    for _ in 0..3 {
        frame(&mut app);
    }
    while wake.try_recv().is_ok() {}
    publish();
    assert!(wake.try_recv().is_err());
    mailbox
        .try_publish(IndexResponse::Canceled { request_id: id })
        .unwrap();
    assert_eq!(wake.try_recv().ok(), Some(egui::ViewportId::ROOT));
}

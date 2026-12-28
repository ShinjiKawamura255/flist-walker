use super::*;
use crate::app::render_panels;
use crate::search_catalog::{
    PresetEntryType, PresetSortMode, PresetSource, SearchCatalog, SearchPreset,
};
use std::collections::BTreeMap;

pub(super) fn preset(name: &str, root: &Path, query: &str) -> SearchPreset {
    SearchPreset {
        name: name.to_string(),
        search_text: String::new(),
        root_name: None,
        root_path: root.to_path_buf(),
        query: query.to_string(),
        entry_type: PresetEntryType::File,
        source: PresetSource::Walker,
        regex: false,
        ignore_case: true,
        ignore_enabled: true,
        sort: PresetSortMode::Score,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
        extra: BTreeMap::new(),
    }
}

#[test]
fn open_preset_picker_controls_fit_when_resized_narrow_and_reopened() {
    fn find_text<'a>(shape: &'a egui::Shape, label: &str) -> Option<&'a egui::epaint::TextShape> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, label)),
            _ => None,
        }
    }

    let root = test_root("open-preset-picker-resize");
    fs::create_dir_all(&root).expect("fixture root");
    for populated in [false, true] {
        let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
        let long_query = "NoBreak".repeat(100);
        if populated {
            for index in 0..15 {
                let name = format!("Fixture {index:02}: {}", "WidePreset".repeat(25));
                app.shell
                    .features
                    .presets
                    .catalog
                    .save_preset(preset(&name, &root, &long_query))
                    .unwrap();
            }
            app.refresh_preset_picker_matches();
        }
        let ctx = egui::Context::default();
        app.shell.features.presets.picker.open = true;
        for (phase, (width, height)) in [
            (1200.0, 800.0),
            (640.0, 800.0),
            (640.0, 400.0),
            (640.0, 400.0),
        ]
        .into_iter()
        .enumerate()
        {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            let mut frame = |events| {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        events,
                        ..Default::default()
                    },
                    |ui| app.run_ui_frame(ui),
                )
            };
            let mut output = egui::FullOutput::default();
            for _ in 0..4 {
                output = frame(vec![]);
            }
            let mut close_center = None;
            for label in [
                "Presets",
                "Manage named roots...",
                "Filter names or search text...",
                "Add",
                "Close",
                crate::app::render_dialogs::preset_picker::PRESET_PICKER_FOOTER_HINT,
            ] {
                let (text, clip) = output
                    .shapes
                    .iter()
                    .rev()
                    .find_map(|shape| {
                        find_text(&shape.shape, label).map(|text| (text, shape.clip_rect))
                    })
                    .unwrap_or_else(|| {
                        panic!("missing {label} at phase={phase} screen={screen:?}")
                    });
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                assert!(
                    screen.intersect(clip).expand(1.0).contains_rect(bounds),
                    "{label} is clipped: screen={screen:?}, clip={clip:?}, bounds={bounds:?}"
                );
                if label == "Close" {
                    close_center = Some(bounds.center());
                }
            }
            let modal_rect = egui::AreaState::load(&ctx, egui::Id::new("preset-picker-modal"))
                .expect("preset picker area")
                .rect();
            assert!(
                screen.expand(1.0).contains_rect(modal_rect),
                "modal corners are clipped: screen={screen:?}, modal={modal_rect:?}"
            );
            if height == 400.0 {
                let pos = close_center.expect("Close label");
                for pressed in [true, false] {
                    let _ = frame(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                assert!(!app.shell.features.presets.picker.open);
                assert_eq!(
                    app.shell.features.presets.catalog.presets.len(),
                    if populated { 15 } else { 0 }
                );
                assert!(!app.shell.worker_bus.catalog.in_progress);
                app.shell.features.presets.picker.open = true;
            }
        }
    }
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn gui_metadata_sort_preset_preserves_explicit_tab_scope() {
    for scope in [ResultSortScope::ShownResults, ResultSortScope::AllMatches] {
        let root = test_root("metadata-preset-scope");
        fs::create_dir_all(&root).unwrap();
        let mut app = FlistWalkerApp::new(root.clone(), 2, "before".into());
        reset_index_request_state_for_test(&mut app);
        app.shell.runtime.use_filelist = false;
        app.shell.runtime.include_files = true;
        app.shell.runtime.include_dirs = false;
        app.shell.runtime.result_sort_scope = scope;
        let mut selected = preset("Metadata", &root, "item");
        selected.sort = PresetSortMode::SizeDesc;
        app.shell
            .features
            .presets
            .catalog
            .save_preset(selected)
            .unwrap();
        app.shell.features.presets.picker.open = true;
        app.refresh_preset_picker_matches();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;

        app.apply_selected_preset();

        assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::SizeDesc);
        assert_eq!(app.shell.runtime.result_sort_scope, scope);
        let request = rx.try_recv().expect("preset search");
        assert_eq!(request.sort_mode, ResultSortMode::SizeDesc);
        assert_eq!(request.sort_scope, scope);
        let _ = fs::remove_dir_all(root);
    }
}

fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn ctrl_shift_p_opens_picker_without_changing_current_search() {
    let root = test_root("preset-picker-shortcut");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "draft".to_string());

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::P, gui_shortcut_modifiers(true))],
    );

    assert!(app.shell.features.presets.picker.open);
    assert_eq!(app.shell.runtime.query_state.query, "draft");
    assert!(!app.shell.runtime.query_state.history_search_active);
    assert!(app.shell.worker_bus.catalog.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn picker_fuzzy_filters_names_and_resets_selection() {
    let root = test_root("preset-picker-filter");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let mut catalog = SearchCatalog::default();
    catalog
        .save_preset(preset("Rust sources", &root, "ext:rs"))
        .expect("save rust preset");
    catalog
        .save_preset(preset("Documentation", &root, "ext:md"))
        .expect("save docs preset");
    catalog
        .save_preset(preset("Release assets", &root, "dir:dist"))
        .expect("save release preset");
    app.shell.features.presets.catalog = catalog;
    app.shell.features.presets.picker.query = "rso".to_string();

    app.refresh_preset_picker_matches();

    assert_eq!(app.preset_picker_match_names(), vec!["Rust sources"]);
    assert_eq!(app.shell.features.presets.picker.selected_match, Some(0));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn picker_search_text_matches_without_renaming_and_names_rank_first() {
    let root = test_root("preset-search-text-filter");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".into());
    for (name, search_text) in [
        ("写真", "syashin"),
        ("s_y_a_s_h_i_n backup", ""),
        ("画像", "syashin"),
        ("Unrelated", ""),
    ] {
        let mut value = serde_json::to_value(preset(name, &root, "syashin")).unwrap();
        value["search_text"] = serde_json::json!(search_text);
        app.shell
            .features
            .presets
            .catalog
            .presets
            .push(serde_json::from_value(value).expect("preset with optional search text"));
    }
    app.shell.features.presets.picker.query = "syashin".into();
    app.refresh_preset_picker_matches();
    assert_eq!(
        app.preset_picker_match_names(),
        vec!["s_y_a_s_h_i_n backup", "写真", "画像"]
    );
    assert_eq!(app.shell.runtime.query_state.query, "current query");

    app.shell.features.presets.picker.query = "SYASHIN".into();
    app.refresh_preset_picker_matches();
    let names = app.preset_picker_match_names();
    assert!(names.contains(&"写真"));
    assert!(names.contains(&"画像"));

    app.shell.features.presets.picker.query = "写真".into();
    app.refresh_preset_picker_matches();
    assert_eq!(app.preset_picker_match_names(), vec!["写真"]);

    app.shell.features.presets.picker.query = "  ".into();
    app.refresh_preset_picker_matches();
    assert_eq!(
        app.preset_picker_match_names(),
        vec!["写真", "s_y_a_s_h_i_n backup", "画像", "Unrelated"]
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn picker_search_text_does_not_join_fields_or_search_saved_query() {
    let root = test_root("preset-search-text-boundaries");
    fs::create_dir_all(&root).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let mut selected = preset("abc", &root, "saved-query-only");
    selected.search_text = "xyz".into();
    app.shell.features.presets.catalog.presets.push(selected);
    for query in ["cx", "saved-query-only"] {
        app.shell.features.presets.picker.query = query.into();
        app.refresh_preset_picker_matches();
        assert!(app.preset_picker_match_names().is_empty(), "{query}");
    }
    app.shell.features.presets.picker.query = "xz".into();
    app.refresh_preset_picker_matches();
    assert_eq!(app.preset_picker_match_names(), vec!["abc"]);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_navigation_and_accept_apply_to_the_preset_picker() {
    let root = test_root("preset-picker-emacs-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    for (name, query) in [("Alpha", "alpha"), ("Beta", "beta"), ("Gamma", "gamma")] {
        app.shell
            .features
            .presets
            .catalog
            .save_preset(preset(name, &root, query))
            .expect("save preset");
    }
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::N, emacs_shortcut_modifiers(false))],
    );
    assert_eq!(app.shell.features.presets.picker.selected_match, Some(1));

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::P, emacs_shortcut_modifiers(false))],
    );
    assert_eq!(app.shell.features.presets.picker.selected_match, Some(0));

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::M, emacs_shortcut_modifiers(false))],
    );
    assert!(!app.shell.features.presets.picker.open);
    assert_eq!(app.shell.runtime.query_state.query, "alpha");
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_preset_picker_shortcuts_respect_the_runtime_setting() {
    let root = test_root("preset-picker-emacs-disabled-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    app.shell.runtime.emacs_keybindings_enabled = false;
    for (name, query) in [("Alpha", "alpha"), ("Beta", "beta")] {
        app.shell
            .features
            .presets
            .catalog
            .save_preset(preset(name, &root, query))
            .expect("save preset");
    }
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::N, emacs_shortcut_modifiers(false))],
    );
    assert_eq!(app.shell.features.presets.picker.selected_match, Some(0));

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::J, emacs_shortcut_modifiers(false))],
    );
    assert!(app.shell.features.presets.picker.open);
    assert_eq!(app.shell.runtime.query_state.query, "before");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_navigation_applies_to_the_named_root_manager() {
    let root = test_root("named-root-emacs-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .add_named_root("alpha", root.join("alpha"))
        .expect("add root");
    app.shell
        .features
        .presets
        .catalog
        .add_named_root("beta", root.join("beta"))
        .expect("add root");
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::N, emacs_shortcut_modifiers(false))],
    );
    assert_eq!(
        app.shell.features.presets.picker.named_roots.selected_index,
        Some(1)
    );

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::P, emacs_shortcut_modifiers(false))],
    );
    assert_eq!(
        app.shell.features.presets.picker.named_roots.selected_index,
        Some(0)
    );

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::G, emacs_shortcut_modifiers(false))],
    );
    assert!(!app.shell.features.presets.picker.named_roots.open);
    assert!(app.shell.features.presets.picker.open);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_ctrl_a_and_ctrl_d_edit_the_preset_filter() {
    let root = test_root("preset-filter-emacs-edit-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.shell.features.presets.picker.query = "abcd".to_string();
    app.shell.features.presets.picker.focus_requested = true;
    let ctx = egui::Context::default();
    let input_id = egui::Id::new(FlistWalkerApp::PRESET_PICKER_QUERY_ID);

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state =
        egui::widgets::text_edit::TextEditState::load(&ctx, input_id).expect("preset filter state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(2),
        )));
    state.store(&ctx, input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::A, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    let state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset filter state after Ctrl+A");
    let range = state.cursor.char_range().expect("preset filter cursor");
    assert_eq!(range.primary.index.0, 0);
    assert_eq!(range.secondary.index.0, 0);

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::D, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.query, "bcd");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_ctrl_e_and_ctrl_h_edit_preset_editor_fields() {
    let root = test_root("preset-editor-emacs-edit-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.name = "abcd".to_string();
    app.shell.features.presets.picker.editor.focus_requested = true;
    let ctx = egui::Context::default();
    let input_id = egui::Id::new("preset-editor-name");

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(1),
        )));
    state.store(&ctx, input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::E, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    let state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state after Ctrl+E");
    let range = state.cursor.char_range().expect("preset editor cursor");
    assert_eq!(range.primary.index.0, 4);
    assert_eq!(range.secondary.index.0, 4);

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::H, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.name, "abc");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_ctrl_e_and_ctrl_h_edit_preset_search_text() {
    let root = test_root("preset-search-text-emacs-edit-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.search_text = "abcd".to_string();
    app.shell.features.presets.picker.editor.focus_requested = true;
    let ctx = egui::Context::default();
    let input_id = egui::Id::new("preset-editor-search-text");

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(1),
        )));
    state.store(&ctx, input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::E, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    let state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state after Ctrl+E");
    let range = state.cursor.char_range().expect("preset editor cursor");
    assert_eq!(range.primary.index.0, 4);
    assert_eq!(range.secondary.index.0, 4);

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::H, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.search_text, "abc");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_macos_native_ctrl_b_and_ctrl_f_move_preset_filter_once() {
    let root = test_root("preset-filter-macos-native-emacs-motion");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.shell.features.presets.picker.query = "abcd".to_string();
    app.shell.features.presets.picker.focus_requested = true;
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Mac);
    let input_id = egui::Id::new(FlistWalkerApp::PRESET_PICKER_QUERY_ID);

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state =
        egui::widgets::text_edit::TextEditState::load(&ctx, input_id).expect("preset filter state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(2),
        )));
    state.store(&ctx, input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::B, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    let state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset filter state after Ctrl+B");
    let range = state.cursor.char_range().expect("preset filter cursor");
    assert_eq!(range.primary.index.0, 1);
    assert_eq!(range.secondary.index.0, 1);

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::F, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    let state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset filter state after Ctrl+F");
    let range = state.cursor.char_range().expect("preset filter cursor");
    assert_eq!(range.primary.index.0, 2);
    assert_eq!(range.secondary.index.0, 2);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_emacs_ctrl_k_and_ctrl_y_share_the_kill_buffer_in_preset_fields() {
    let root = test_root("preset-editor-emacs-kill-yank-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.name = "abcd".to_string();
    app.shell.features.presets.picker.editor.focus_requested = true;
    let ctx = egui::Context::default();
    let input_id = egui::Id::new("preset-editor-name");

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(2),
        )));
    state.store(&ctx, input_id);

    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::K, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.name, "ab");
    assert_eq!(app.shell.runtime.query_state.kill_buffer, "cd");

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::Y, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.name, "abcd");

    let mut state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state before Ctrl+U");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(2),
        )));
    state.store(&ctx, input_id);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::U, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.name, "cd");
    assert_eq!(app.shell.runtime.query_state.kill_buffer, "ab");

    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::Y, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.features.presets.picker.editor.name, "abcd");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_disabled_emacs_setting_prevents_native_ctrl_k_in_preset_fields() {
    let root = test_root("preset-editor-disabled-emacs-regression");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.emacs_keybindings_enabled = false;
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.name = "abcd".to_string();
    app.shell.features.presets.picker.editor.focus_requested = true;
    let ctx = egui::Context::default();
    let input_id = egui::Id::new("preset-editor-name");

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    app.clear_focus_query_request();
    ctx.memory_mut(|memory| memory.request_focus(input_id));
    let mut state = egui::widgets::text_edit::TextEditState::load(&ctx, input_id)
        .expect("preset editor name state");
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(2),
        )));
    state.store(&ctx, input_id);
    let modifiers = emacs_shortcut_modifiers(false);
    let _ = ctx.run_ui(
        egui::RawInput {
            modifiers,
            events: vec![key_event(egui::Key::K, modifiers)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );

    assert_eq!(app.shell.features.presets.picker.editor.name, "abcd");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn enter_applies_selected_pure_search_preset_without_executing_results() {
    let root = test_root("preset-picker-apply");
    let preset_root = root.join("source");
    fs::create_dir_all(&preset_root).expect("create preset root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    let mut selected = preset("Rust", &preset_root, "ext:rs");
    selected.ignore_case = false;
    selected.ignore_enabled = false;
    selected.sort = PresetSortMode::NameAsc;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );

    assert!(!app.shell.features.presets.picker.open);
    assert_eq!(app.shell.runtime.root, preset_root);
    assert_eq!(app.shell.runtime.query_state.query, "ext:rs");
    assert!(!app.shell.runtime.use_filelist);
    assert!(!app.shell.runtime.ignore_case);
    assert!(!app.shell.ui.ignore_list_enabled);
    assert!(app.shell.runtime.include_files);
    assert!(!app.shell.runtime.include_dirs);
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert!(app.shell.indexing.in_progress);
    assert!(app.shell.runtime.notice.contains("Applied preset: Rust"));
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn applying_preset_moves_query_cursor_to_end() {
    let root = test_root("preset-picker-query-cursor");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("After", &root, "after"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.shell.features.presets.picker.restore_query_focus = true;
    app.refresh_preset_picker_matches();

    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(app.shell.ui.query_input_id));
        render_panels::render_top_panel(&mut app, ui);
    });
    let mut query_state =
        egui::widgets::text_edit::TextEditState::load(&ctx, app.shell.ui.query_input_id)
            .expect("query text edit state");
    query_state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(0),
        )));
    query_state.store(&ctx, app.shell.ui.query_input_id);

    app.apply_selected_preset();

    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        render_panels::render_top_panel(&mut app, ui);
    });
    let query_state =
        egui::widgets::text_edit::TextEditState::load(&ctx, app.shell.ui.query_input_id)
            .expect("query text edit state after preset");
    assert_eq!(
        query_state
            .cursor
            .char_range()
            .expect("query cursor")
            .primary
            .index,
        egui::text::CharIndex("after".chars().count())
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_same_root_preset_applies_filters_and_sort_before_fresh_search() {
    let root = test_root("preset-picker-same-root-regression");
    fs::create_dir_all(&root).expect("create root");
    // Regression guard: the ignore sentinel must not occur in platform-owned temp
    // ancestors (for example macOS `/var/folders`); keep it filename-specific.
    let ignored = root.join("preset-ignore-sentinel-result.txt");
    let kept = root.join("kept-result.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = false;
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![file_entry(ignored.clone()), file_entry(kept.clone())]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);
    app.shell.runtime.ignore_list_terms =
        Arc::new(vec!["preset-ignore-sentinel".to_string()].into());
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.result_sort_mode = ResultSortMode::ModifiedDesc;
    app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;

    let mut selected = preset("Same root", &root, "result");
    selected.ignore_enabled = true;
    selected.sort = PresetSortMode::NameAsc;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    let (request_tx, request_rx) = mpsc::channel::<SearchRequest>();
    let (response_tx, response_rx) = mpsc::channel::<SearchResponse>();
    app.shell.search = SearchCoordinator::new(request_tx, response_rx);
    let (stale_request_id, stale_cancel) =
        app.shell.search.begin_active_request(app.current_tab_id());

    app.apply_selected_preset();

    let fresh = request_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("fresh search request");
    assert!(stale_cancel.load(Ordering::Acquire));
    assert_ne!(fresh.request_id, stale_request_id);
    assert!(request_rx.try_recv().is_err(), "preset must enqueue once");
    assert_eq!(fresh.sort_mode, ResultSortMode::NameAsc);
    assert_eq!(fresh.sort_scope, ResultSortScope::AllMatches);
    assert_eq!(
        fresh
            .entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>(),
        vec![kept.clone()]
    );
    assert!(!app.shell.indexing.in_progress);

    response_tx
        .send(SearchResponse {
            request_id: stale_request_id,
            results: vec![(ignored.clone(), 1.0)],
            total_match_count: 1,
            sort_mode: ResultSortMode::Score,
            sort_scope: ResultSortScope::ShownResults,
            error: None,
        })
        .expect("send stale response");
    app.poll_search_response();
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::AllMatches
    );

    response_tx
        .send(SearchResponse {
            request_id: fresh.request_id,
            results: vec![(kept.clone(), 1.0)],
            total_match_count: 1,
            sort_mode: fresh.sort_mode,
            sort_scope: fresh.sort_scope,
            error: None,
        })
        .expect("send fresh response");
    app.poll_search_response();
    assert_eq!(app.shell.runtime.results, vec![(kept, 1.0)]);
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::AllMatches
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_151_large_same_root_preset_keeps_sorted_last_good_rows_until_filter_finishes() {
    let root = test_root("preset-large-filter");
    fs::create_dir_all(&root).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_dirs = false;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["ignore-sentinel".to_string()].into());
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(
        (0..4096)
            .map(|i| file_entry(root.join(format!("file-{i:05}"))))
            .collect(),
    );
    let previous = vec![(root.join("last-good"), 0.0)];
    app.shell.runtime.replace_results(previous.clone());
    app.shell.runtime.set_total_match_count(123);
    let mut selected = preset("Large same root", &root, "");
    selected.sort = PresetSortMode::NameDesc;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .unwrap();
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.apply_selected_preset();
    assert!(app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.results, previous);
    assert_eq!(app.shell.runtime.total_match_count, 123);
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 4096);
    assert_eq!(app.shell.runtime.results[0].0, root.join("file-00049"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_180_preset_max_depth_is_tab_local_persistent_and_new_tabs_start_unlimited() {
    let root = test_root("preset-picker-max-depth-tab-local");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();

    let mut selected = preset("Depth three", &root, "");
    selected.max_depth = crate::indexer::MaxDepth::limited(3).expect("valid depth");
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    app.apply_selected_preset();

    assert_eq!(app.shell.runtime.max_depth.value(), Some(3));
    assert!(app
        .shell
        .tabs
        .get(0)
        .expect("first tab")
        .max_depth
        .is_unlimited());
    assert_eq!(
        app.shell.tabs.get(1).expect("active tab").max_depth.value(),
        Some(3)
    );

    app.switch_to_tab_index(0);
    assert!(app.shell.runtime.max_depth.is_unlimited());
    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.max_depth.value(), Some(3));

    app.create_new_tab();
    assert!(app.shell.runtime.max_depth.is_unlimited());
    assert_eq!(
        app.shell.tabs.get(1).expect("preset tab").max_depth.value(),
        Some(3)
    );
    assert!(app
        .shell
        .tabs
        .get(2)
        .expect("new tab")
        .max_depth
        .is_unlimited());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_180_unlimited_preset_restores_all_only_on_the_active_tab() {
    let root = test_root("preset-picker-unlimited-depth-tab-local");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.max_depth = crate::indexer::MaxDepth::limited(2).expect("valid depth");
    app.sync_active_tab_state();
    app.create_new_tab();
    app.shell.runtime.max_depth = crate::indexer::MaxDepth::limited(5).expect("valid depth");
    app.sync_active_tab_state();

    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("All depths", &root, ""))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    app.apply_selected_preset();

    assert!(app.shell.runtime.max_depth.is_unlimited());
    assert_eq!(
        app.shell.tabs.get(0).expect("other tab").max_depth.value(),
        Some(2)
    );
    assert!(app
        .shell
        .tabs
        .get(1)
        .expect("active tab")
        .max_depth
        .is_unlimited());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_same_root_preset_disabling_ignore_restores_all_search_entries() {
    let root = test_root("preset-picker-disable-ignore-regression");
    fs::create_dir_all(&root).expect("create root");
    let ignored = root.join("preset-ignore-sentinel-result.txt");
    let kept = root.join("kept-result.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "before".to_string());
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = false;
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![file_entry(ignored.clone()), file_entry(kept.clone())]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![file_entry(kept)]);
    app.shell.runtime.ignore_list_terms =
        Arc::new(vec!["preset-ignore-sentinel".to_string()].into());
    app.shell.ui.ignore_list_enabled = true;

    let mut selected = preset("Show ignored", &root, "result");
    selected.ignore_enabled = false;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    let (request_tx, request_rx) = mpsc::channel::<SearchRequest>();
    let (_response_tx, response_rx) = mpsc::channel::<SearchResponse>();
    app.shell.search = SearchCoordinator::new(request_tx, response_rx);

    app.apply_selected_preset();

    let request = request_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("search request");
    assert_eq!(request.entries.len(), 2);
    assert!(request.entries.iter().any(|entry| entry.path == ignored));
    assert!(request_rx.try_recv().is_err(), "preset must enqueue once");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn open_picker_consumes_background_shortcuts_and_escape_preserves_search() {
    let root = test_root("preset-picker-modal-input");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "keep".to_string());
    app.shell.ui.focus_query_requested = false;

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::P, gui_shortcut_modifiers(true))],
    );

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::C, gui_shortcut_modifiers(true))],
    );
    assert!(app.shell.features.presets.picker.open);
    assert!(app.shell.ui.pending_copy_shortcut.is_none());

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(!app.shell.features.presets.picker.open);
    assert_eq!(app.shell.runtime.query_state.query, "keep");
    assert!(app.shell.ui.focus_query_requested);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn stale_catalog_response_cannot_replace_latest_picker_catalog() {
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("preset-picker-stale-catalog");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(2);
    app.shell.worker_bus.catalog.in_progress = true;

    let mut stale = SearchCatalog::default();
    stale
        .save_preset(preset("Stale", &root, "old"))
        .expect("save stale preset");
    let mut latest = SearchCatalog::default();
    latest
        .save_preset(preset("Latest", &root, "new"))
        .expect("save latest preset");
    tx.send(CatalogResponse {
        request_id: 1,
        result: Ok(stale),
    })
    .expect("send stale response");
    tx.send(CatalogResponse {
        request_id: 2,
        result: Ok(latest),
    })
    .expect("send latest response");

    app.poll_catalog_response();

    assert!(app
        .shell
        .features
        .presets
        .catalog
        .preset("Latest")
        .is_some());
    assert!(app.shell.features.presets.catalog.preset("Stale").is_none());
    assert!(!app.shell.worker_bus.catalog.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn f2_opens_selected_preset_as_a_draft_without_applying_it() {
    let root = test_root("preset-editor-open");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    let mut selected = preset("Rust", &root.join("saved"), "ext:rs");
    selected.search_text = "rust code".into();
    selected.source = PresetSource::Auto;
    selected.sort = PresetSortMode::ModifiedDesc;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::F2, egui::Modifiers::NONE)],
    );

    let editor = &app.shell.features.presets.picker.editor;
    assert!(editor.open);
    assert_eq!(editor.original_name, "Rust");
    assert_eq!(editor.name, "Rust");
    assert_eq!(editor.search_text, "rust code");
    assert_eq!(editor.root_path, root.join("saved").display().to_string());
    assert_eq!(editor.query, "ext:rs");
    assert_eq!(editor.source, PresetSource::Auto);
    assert_eq!(editor.sort, PresetSortMode::ModifiedDesc);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn preset_root_browse_updates_only_the_draft_and_uses_its_existing_parent() {
    let root = test_root("preset-editor-browse-root");
    let selected = root.join("selected");
    fs::create_dir_all(&selected).expect("create selected root");
    let snapshot = root.join("missing").join("child");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &snapshot, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.root_browser.browse_dialog_result = Some(Ok(Some(selected.clone())));

    app.browse_for_preset_editor_root();
    super::support::settle_root_browse(&mut app);

    assert_eq!(
        app.shell.features.root_browser.last_browse_dialog_root,
        Some(root.clone())
    );
    assert_eq!(
        app.shell.features.presets.picker.editor.root_path,
        selected.display().to_string()
    );
    assert_eq!(
        app.shell
            .features
            .presets
            .catalog
            .preset("Rust")
            .expect("preset")
            .root_path,
        snapshot
    );
    assert_eq!(app.shell.runtime.root, root);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(!app.shell.worker_bus.catalog.in_progress);

    let manual = root.join("manual");
    fs::create_dir_all(&manual).expect("create manual root");
    app.shell.features.presets.picker.editor.root_path = manual.display().to_string();
    app.shell.features.root_browser.browse_dialog_result = Some(Ok(None));
    app.browse_for_preset_editor_root();
    super::support::settle_root_browse(&mut app);
    assert_eq!(
        app.shell.features.presets.picker.editor.root_path,
        manual.display().to_string()
    );

    app.shell.features.root_browser.browse_dialog_result =
        Some(Err("dialog unavailable".to_string()));
    app.browse_for_preset_editor_root();
    super::support::settle_root_browse(&mut app);
    assert_eq!(
        app.shell.features.presets.picker.editor.root_path,
        manual.display().to_string()
    );
    assert!(app
        .shell
        .features
        .presets
        .picker
        .editor
        .error
        .contains("Browse failed: dialog unavailable"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn named_root_browse_supports_selection_cancel_and_local_error() {
    let root = test_root("named-root-editor-browse-root");
    let selected = root.join("selected");
    let manual = root.join("manual");
    fs::create_dir_all(&selected).expect("create selected root");
    fs::create_dir_all(&manual).expect("create manual root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_add_named_root();
    app.shell.features.presets.picker.named_roots.editor.name = "work".to_string();
    app.shell.features.root_browser.browse_dialog_result = Some(Ok(Some(selected.clone())));

    app.browse_for_named_root_editor_path();
    super::support::settle_root_browse(&mut app);

    assert_eq!(
        app.shell.features.root_browser.last_browse_dialog_root,
        Some(root.clone())
    );
    assert_eq!(
        app.shell.features.presets.picker.named_roots.editor.path,
        selected.display().to_string()
    );
    assert!(app.shell.features.presets.catalog.named_roots.is_empty());

    app.shell.features.presets.picker.named_roots.editor.path = manual.display().to_string();
    app.shell.features.root_browser.browse_dialog_result = Some(Ok(None));
    app.browse_for_named_root_editor_path();
    super::support::settle_root_browse(&mut app);
    assert_eq!(
        app.shell.features.presets.picker.named_roots.editor.path,
        manual.display().to_string()
    );

    app.shell.features.root_browser.browse_dialog_result =
        Some(Err("dialog unavailable".to_string()));
    app.browse_for_named_root_editor_path();
    super::support::settle_root_browse(&mut app);
    assert_eq!(
        app.shell.features.presets.picker.named_roots.editor.path,
        manual.display().to_string()
    );
    assert!(app
        .shell
        .features
        .presets
        .picker
        .named_roots
        .editor
        .error
        .contains("Browse failed: dialog unavailable"));
    assert_eq!(
        app.shell.features.presets.picker.named_roots.editor.name,
        "work"
    );
    let _ = fs::remove_dir_all(root);
}

#[cfg(target_os = "windows")]
#[test]
fn preset_catalog_surfaces_hide_windows_verbatim_prefixes_from_existing_entries() {
    use crate::app::render_dialogs::preset_picker::preset_summary;
    use crate::search_catalog::NamedRoot;
    use std::path::PathBuf;

    let root = test_root("preset-catalog-verbatim-prefix-display");
    fs::create_dir_all(&root).expect("create root");
    let extended_path = PathBuf::from(r"\\?\C:\Users\tester\Documents");
    let expected_path = r"C:\Users\tester\Documents";
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .named_roots
        .push(NamedRoot {
            name: "Documents".to_string(),
            path: extended_path.clone(),
            extra: BTreeMap::new(),
        });
    let mut saved = preset("documents", &extended_path, "");
    saved.root_name = Some("Documents".to_string());
    app.shell.features.presets.catalog.presets.push(saved);
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();

    assert_eq!(
        preset_summary(&app, 0),
        Some(format!("{expected_path}  —  (empty query)  —  Depth: All"))
    );

    app.start_selected_preset_edit();
    assert_eq!(
        app.shell.features.presets.picker.editor.root_path,
        expected_path
    );

    app.open_named_root_manager();
    let snapshot = serde_json::to_value(app.gui_surface_snapshot()).expect("serialize snapshot");
    assert_eq!(
        snapshot["preset_picker_dialogs"][0]["lines"],
        serde_json::json!([format!("Documents — {expected_path}")])
    );

    app.start_selected_named_root_edit();
    assert_eq!(
        app.shell.features.presets.picker.named_roots.editor.path,
        expected_path
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn escape_discards_the_preset_draft_and_returns_to_the_picker() {
    let root = test_root("preset-editor-cancel");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.presets.picker.editor.query = "changed".to_string();
    app.shell.features.presets.picker.editor.search_text = "discard me".into();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );

    assert!(app.shell.features.presets.picker.open);
    assert!(!app.shell.features.presets.picker.editor.open);
    assert_eq!(
        app.shell
            .features
            .presets
            .catalog
            .preset("Rust")
            .expect("preset")
            .query,
        "ext:rs"
    );
    assert!(app
        .shell
        .features
        .presets
        .catalog
        .preset("Rust")
        .unwrap()
        .search_text
        .is_empty());
    assert!(!app.shell.worker_bus.catalog.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn saving_a_preset_draft_queues_an_atomic_replace_without_applying_it() {
    use crate::app::worker::protocol::CatalogRequestKind;

    let root = test_root("preset-editor-save-request");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.presets.picker.editor.name = "Rust source".to_string();
    app.shell.features.presets.picker.editor.search_text = "rust source code".into();
    app.shell.features.presets.picker.editor.query = "dir:src ext:rs".to_string();
    app.shell.features.presets.picker.editor.entry_type = PresetEntryType::Folder;
    app.shell.features.presets.picker.editor.source = PresetSource::Filelist;
    app.shell.features.presets.picker.editor.regex = true;
    app.shell.features.presets.picker.editor.ignore_case = false;
    app.shell.features.presets.picker.editor.ignore_enabled = false;
    app.shell.features.presets.picker.editor.sort = PresetSortMode::SizeAsc;
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.request_save_preset_edit();

    let request = rx.try_recv().expect("catalog replace request");
    match request.kind {
        CatalogRequestKind::ReplacePreset {
            original_name,
            preset,
            ..
        } => {
            assert_eq!(original_name, "Rust");
            assert_eq!(preset.name, "Rust source");
            assert_eq!(preset.search_text, "rust source code");
            assert_eq!(preset.query, "dir:src ext:rs");
            assert_eq!(preset.entry_type, PresetEntryType::Folder);
            assert_eq!(preset.source, PresetSource::Filelist);
            assert!(preset.regex);
            assert!(!preset.ignore_case);
            assert!(!preset.ignore_enabled);
            assert_eq!(preset.sort, PresetSortMode::SizeAsc);
        }
        _ => panic!("expected replace request"),
    }
    assert!(app.shell.worker_bus.catalog.in_progress);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn adding_a_preset_starts_a_draft_from_the_current_pure_search_state() {
    let root = test_root("preset-editor-add-draft");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "dir:src ext:rs".to_string());
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.use_regex = true;
    app.shell.runtime.ignore_case = false;
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeAsc;
    app.shell.features.presets.picker.open = true;

    app.start_add_preset();

    let editor = &app.shell.features.presets.picker.editor;
    assert!(editor.open);
    assert!(editor.original_name.is_empty());
    assert!(editor.name.is_empty());
    assert!(editor.search_text.is_empty());
    assert_eq!(editor.root_path, normalize_path_for_display(&root));
    assert_eq!(editor.query, "dir:src ext:rs");
    assert_eq!(editor.entry_type, PresetEntryType::Folder);
    assert_eq!(editor.source, PresetSource::Walker);
    assert!(editor.regex);
    assert!(!editor.ignore_case);
    assert!(!editor.ignore_enabled);
    assert_eq!(editor.sort, PresetSortMode::SizeAsc);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn saving_a_new_preset_draft_queues_an_atomic_add_without_applying_it() {
    use crate::app::worker::protocol::CatalogRequestKind;

    let root = test_root("preset-editor-add-request");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.name = "Current search".to_string();
    app.shell.features.presets.picker.editor.search_text = "current".into();
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.request_save_preset_edit();

    let request = rx.try_recv().expect("catalog add request");
    match request.kind {
        CatalogRequestKind::AddPreset { preset, .. } => {
            assert_eq!(preset.name, "Current search");
            assert_eq!(preset.search_text, "current");
            assert_eq!(preset.query, "current query");
            assert_eq!(preset.root_path, root);
        }
        _ => panic!("expected add request"),
    }
    assert!(app.shell.worker_bus.catalog.in_progress);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn deleting_a_selected_preset_requires_confirmation_and_queues_atomic_remove() {
    use crate::app::worker::protocol::CatalogRequestKind;

    let root = test_root("preset-delete-request");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.start_selected_preset_delete();
    assert!(app.shell.features.presets.picker.confirm_delete);
    assert!(rx.try_recv().is_err());

    app.confirm_delete_preset();

    let request = rx.try_recv().expect("catalog remove request");
    match request.kind {
        CatalogRequestKind::RemovePreset { name } => assert_eq!(name, "Rust"),
        _ => panic!("expected remove request"),
    }
    assert!(app.shell.worker_bus.catalog.in_progress);
    assert!(app.shell.features.presets.catalog.preset("Rust").is_some());
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn successful_preset_delete_response_updates_the_picker_without_changing_the_current_search() {
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("preset-delete-success");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save rust preset");
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Docs", &root, "ext:md"))
        .expect("save docs preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.shell.features.presets.picker.confirm_delete = true;
    app.shell.features.presets.picker.pending_deleted_name = Some("Rust".to_string());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(9);
    app.shell.worker_bus.catalog.in_progress = true;
    let mut updated = SearchCatalog::default();
    updated
        .save_preset(preset("Docs", &root, "ext:md"))
        .expect("save remaining preset");
    tx.send(CatalogResponse {
        request_id: 9,
        result: Ok(updated),
    })
    .expect("send response");

    app.poll_catalog_response();

    assert!(!app.shell.features.presets.picker.confirm_delete);
    assert_eq!(app.preset_picker_match_names(), vec!["Docs"]);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(app.shell.runtime.notice.contains("Deleted preset: Rust"));
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn failed_preset_delete_response_keeps_confirmation_and_surfaces_the_error() {
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("preset-delete-failure");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.shell.features.presets.picker.confirm_delete = true;
    app.shell.features.presets.picker.pending_deleted_name = Some("Rust".to_string());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(10);
    app.shell.worker_bus.catalog.in_progress = true;
    tx.send(CatalogResponse {
        request_id: 10,
        result: Err("catalog is read-only".to_string()),
    })
    .expect("send response");

    app.poll_catalog_response();

    assert!(app.shell.features.presets.picker.confirm_delete);
    assert!(app.shell.features.presets.catalog.preset("Rust").is_some());
    assert!(app
        .shell
        .features
        .presets
        .picker
        .error
        .contains("read-only"));
    assert!(!app.shell.worker_bus.catalog.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn invalid_preset_draft_stays_local_and_does_not_start_the_worker() {
    let root = test_root("preset-editor-invalid");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.presets.picker.editor.root_path = "relative/path".to_string();
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.request_save_preset_edit();

    assert!(rx.try_recv().is_err());
    assert!(!app.shell.worker_bus.catalog.in_progress);
    assert!(app
        .shell
        .features
        .presets
        .picker
        .editor
        .error
        .contains("absolute"));
    assert!(app.shell.features.presets.picker.editor.open);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn successful_preset_edit_response_returns_to_picker_and_selects_renamed_preset() {
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("preset-editor-save-success");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.presets.picker.editor.pending_saved_name = Some("Rust source".to_string());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(7);
    app.shell.worker_bus.catalog.in_progress = true;
    let mut updated = SearchCatalog::default();
    updated
        .save_preset(preset("Rust source", &root, "dir:src ext:rs"))
        .expect("save renamed preset");
    tx.send(CatalogResponse {
        request_id: 7,
        result: Ok(updated),
    })
    .expect("send response");

    app.poll_catalog_response();

    assert!(!app.shell.features.presets.picker.editor.open);
    assert_eq!(app.preset_picker_match_names(), vec!["Rust source"]);
    assert_eq!(app.shell.features.presets.picker.selected_match, Some(0));
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Saved preset: Rust source"));
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn failed_preset_edit_response_keeps_the_draft_for_correction() {
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("preset-editor-save-failure");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(preset("Rust", &root, "ext:rs"))
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.shell.features.presets.picker.editor.query = "edited".to_string();
    app.shell.features.presets.picker.editor.search_text = "preserved".into();
    app.shell.features.presets.picker.editor.pending_saved_name = Some("Rust".to_string());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(8);
    app.shell.worker_bus.catalog.in_progress = true;
    tx.send(CatalogResponse {
        request_id: 8,
        result: Err("search preset already exists: Docs".to_string()),
    })
    .expect("send response");

    app.poll_catalog_response();

    assert!(app.shell.features.presets.picker.editor.open);
    assert_eq!(app.shell.features.presets.picker.editor.query, "edited");
    assert_eq!(
        app.shell.features.presets.picker.editor.search_text,
        "preserved"
    );
    assert!(app
        .shell
        .features
        .presets
        .picker
        .editor
        .error
        .contains("already exists"));
    assert!(!app.shell.worker_bus.catalog.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn named_root_manager_adds_an_absolute_root_without_changing_the_current_search() {
    use crate::app::worker::protocol::CatalogRequestKind;

    let root = test_root("named-root-manager-add");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "current query".to_string());
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_add_named_root();
    app.shell.features.presets.picker.named_roots.editor.name = "work".to_string();
    app.shell.features.presets.picker.named_roots.editor.path =
        root.join("workspace").display().to_string();
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.request_save_named_root();

    let request = rx.try_recv().expect("add named root request");
    match request.kind {
        CatalogRequestKind::AddNamedRoot { name, path } => {
            assert_eq!(name, "work");
            assert_eq!(path, root.join("workspace"));
        }
        _ => panic!("expected add named root request"),
    }
    assert!(app.shell.worker_bus.catalog.in_progress);
    assert_eq!(app.shell.runtime.query_state.query, "current query");
    assert!(!app.shell.worker_bus.action.in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn named_root_manager_edits_and_deletes_the_selected_root_through_catalog_requests() {
    use crate::app::worker::protocol::CatalogRequestKind;

    let root = test_root("named-root-manager-edit-delete");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .add_named_root("work", root.join("old"))
        .expect("add named root");
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_selected_named_root_edit();
    app.shell.features.presets.picker.named_roots.editor.name = "workspace".to_string();
    app.shell.features.presets.picker.named_roots.editor.path =
        root.join("new").display().to_string();
    let (edit_tx, edit_rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = edit_tx;

    app.request_save_named_root();

    match edit_rx.try_recv().expect("replace named root request").kind {
        CatalogRequestKind::ReplaceNamedRoot {
            original_name,
            name,
            path,
        } => {
            assert_eq!(original_name, "work");
            assert_eq!(name, "workspace");
            assert_eq!(path, root.join("new"));
        }
        _ => panic!("expected replace named root request"),
    }

    app.shell.worker_bus.catalog.clear_request();
    app.shell.features.presets.picker.named_roots.editor = Default::default();
    app.shell.features.presets.picker.named_roots.selected_index = Some(0);
    let (delete_tx, delete_rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = delete_tx;
    app.start_selected_named_root_delete();
    assert!(app.shell.features.presets.picker.named_roots.confirm_delete);

    app.confirm_delete_named_root();

    match delete_rx
        .try_recv()
        .expect("remove named root request")
        .kind
    {
        CatalogRequestKind::RemoveNamedRoot { name } => assert_eq!(name, "work"),
        _ => panic!("expected remove named root request"),
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn named_root_manager_rejects_relative_paths_without_starting_the_worker() {
    let root = test_root("named-root-manager-invalid");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_add_named_root();
    app.shell.features.presets.picker.named_roots.editor.name = "work".to_string();
    app.shell.features.presets.picker.named_roots.editor.path = "relative/path".to_string();
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;

    app.request_save_named_root();

    assert!(rx.try_recv().is_err());
    assert!(!app.shell.worker_bus.catalog.in_progress);
    assert!(app
        .shell
        .features
        .presets
        .picker
        .named_roots
        .editor
        .error
        .contains("absolute"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn successful_named_root_rename_updates_an_open_preset_draft_reference() {
    use crate::app::state::PendingNamedRootOperation;
    use crate::app::worker::protocol::CatalogResponse;

    let root = test_root("named-root-manager-success");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .features
        .presets
        .catalog
        .add_named_root("work", root.join("old"))
        .expect("add root");
    let mut linked = preset("Rust", &root.join("snapshot"), "ext:rs");
    linked.root_name = Some("work".to_string());
    app.shell
        .features
        .presets
        .catalog
        .save_preset(linked)
        .expect("save preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.start_selected_preset_edit();
    app.open_named_root_manager();
    app.shell
        .features
        .presets
        .picker
        .named_roots
        .pending_operation = Some(PendingNamedRootOperation::Save {
        original_name: Some("work".to_string()),
        saved_name: "workspace".to_string(),
    });
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.rx = rx;
    app.shell.worker_bus.catalog.pending_request_id = Some(9);
    app.shell.worker_bus.catalog.in_progress = true;
    let mut updated = app.shell.features.presets.catalog.clone();
    updated
        .replace_named_root("work", "workspace", root.join("new"))
        .expect("rename root");
    tx.send(CatalogResponse {
        request_id: 9,
        result: Ok(updated),
    })
    .expect("send response");

    app.poll_catalog_response();

    assert_eq!(
        app.shell
            .features
            .presets
            .picker
            .editor
            .root_name
            .as_deref(),
        Some("workspace")
    );
    assert_eq!(
        app.shell.features.presets.picker.named_roots.selected_index,
        Some(0)
    );
    assert!(!app.shell.features.presets.picker.named_roots.editor.open);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Saved named root: workspace"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn escape_unwinds_named_root_editor_then_manager_without_closing_the_picker() {
    let root = test_root("named-root-manager-escape");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_add_named_root();

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(app.shell.features.presets.picker.named_roots.open);
    assert!(!app.shell.features.presets.picker.named_roots.editor.open);

    run_shortcuts_frame(
        &mut app,
        true,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(app.shell.features.presets.picker.open);
    assert!(!app.shell.features.presets.picker.named_roots.open);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn regression_gui_list_preset_and_named_root_selection_scrolls_into_view() {
    for named in [false, true] {
        let root = test_root("picker-list-scroll");
        let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
        app.shell.features.presets.picker.open = true;
        app.shell.features.presets.picker.named_roots.open = named;
        for i in 0..60 {
            if named {
                app.shell.features.presets.catalog.named_roots.push(
                    crate::search_catalog::NamedRoot {
                        name: format!("Root {i:02}"),
                        path: root.join(i.to_string()),
                        extra: BTreeMap::new(),
                    },
                );
            } else {
                app.shell.features.presets.catalog.presets.push(preset(
                    &format!("Preset {i:02}"),
                    &root,
                    "",
                ));
            }
        }
        app.refresh_preset_picker_matches();
        app.shell.features.presets.picker.named_roots.selected_index = Some(0);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
        let surface = if named {
            "named-root-results"
        } else {
            "preset-picker-results"
        };
        let frame = |app: &mut FlistWalkerApp| {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| crate::app::render_dialogs::render_preset_picker_dialog(app, ui.ctx()),
            );
            ctx.data(|data| data.get_temp::<render_panels::ListScrollProbe>(egui::Id::new(surface)))
                .unwrap()
        };
        frame(&mut app);
        frame(&mut app);
        if named {
            app.move_named_root_selection(50);
        } else {
            app.move_preset_picker_selection(50);
        }
        frame(&mut app);
        let moved = frame(&mut app);
        assert!(moved.offset.y > 0.0, "{surface}");
        assert!(
            moved.viewport.intersects(moved.selected.unwrap()),
            "{surface} {moved:?}"
        );
    }
}

#[test]
fn follow_links_preset_is_tab_local_and_new_tab_reindexes_defaults() {
    let root = test_root("follow-links-preset-tab");
    fs::create_dir_all(&root).expect("root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let mut selected = preset("Links", &root, "");
    selected.follow_links = true;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .expect("preset");
    app.shell.features.presets.picker.open = true;
    app.refresh_preset_picker_matches();
    app.apply_selected_preset();
    assert!(app.shell.runtime.follow_links);
    assert!(app.shell.tabs.get(1).expect("preset tab").follow_links);
    app.switch_to_tab_index(0);
    assert!(!app.shell.runtime.follow_links);
    app.switch_to_tab_index(1);
    assert!(app.shell.runtime.follow_links);
    // A new tab starts from default traversal and cannot reuse followed candidates.
    let (tx, rx) = bounded_request_channel::<IndexRequest>(4);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);
    app.create_new_tab();
    assert!(!app.shell.runtime.follow_links);
    let request = rx
        .try_recv()
        .expect("reindex default traversal for new tab");
    assert!(!request.follow_links);
    let _ = fs::remove_dir_all(root);
}

fn settle_preset(app: &mut FlistWalkerApp) {
    let until = Instant::now() + Duration::from_secs(10);
    while app.shell.indexing.in_progress
        || app.shell.indexing.pending_finish.is_some()
        || app.shell.search.in_progress()
    {
        app.poll_index_response();
        app.poll_search_response();
        app.try_finish_active_index_after_pending_drain();
        assert!(Instant::now() < until, "{}", app.shell.runtime.notice);
        thread::yield_now();
    }
}

#[test]
fn preset_filelist_kind_survives_render_index_and_redraw() {
    check_nested_preset_kind(false);
}

#[test]
fn preset_filelist_kind_survives_background_replacement_and_return() {
    check_nested_preset_kind(true);
}

fn check_nested_preset_kind(background: bool) {
    let scope = test_settings_scope("nested-preset-kind");
    let root = test_root("nested-preset-kind");
    let team = root.join("team");
    let folder = team.join("approved");
    let file = team.join("report.txt");
    fs::create_dir_all(team.join("draft")).unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(&file, []).unwrap();
    let parent = root.join("FileList.txt");
    fs::write(&parent, "team/draft\nteam/FileList.txt\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&parent)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    fs::write(team.join("FileList.txt"), "approved\nreport.txt\n").unwrap();
    let mut app = scope.app(root.clone(), 50, String::new());
    settle_preset(&mut app);
    app.create_new_tab();
    app.switch_to_tab_index(0);
    let ctx = egui::Context::default();
    let render = |app: &mut FlistWalkerApp| {
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            render_panels::render_top_panel(app, ui);
        });
    };
    for source in [PresetSource::Filelist, PresetSource::Auto] {
        for (kind, expected) in [
            (PresetEntryType::Folder, &folder),
            (PresetEntryType::File, &file),
        ] {
            let mut selected = preset("Scoped", &root, "");
            selected.source = source;
            selected.entry_type = kind;
            app.shell
                .features
                .presets
                .catalog
                .save_preset(selected)
                .unwrap();
            app.refresh_preset_picker_matches();
            app.apply_selected_preset();
            let next = app.shell.indexing.next_request_id;
            if background {
                app.switch_to_tab_index(1);
                let deadline = Instant::now() + Duration::from_secs(10);
                while app
                    .shell
                    .tabs
                    .get(0)
                    .unwrap()
                    .index_state
                    .pending_index_request_id
                    .is_some()
                {
                    app.poll_index_response();
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
                let committed = &app.shell.tabs.get(0).unwrap().result_state.committed;
                assert_eq!(committed.results, [(expected.clone(), 0.0)]);
                app.switch_to_tab_index(0);
            } else {
                render(&mut app);
                assert_eq!(app.shell.indexing.next_request_id, next);
            }
            settle_preset(&mut app);
            render(&mut app);
            assert_eq!(app.shell.indexing.next_request_id, next);
            assert_eq!(
                (
                    app.shell.runtime.include_files,
                    app.shell.runtime.include_dirs
                ),
                kind.include_flags()
            );
            assert_eq!(app.shell.runtime.results, [(expected.clone(), 0.0)]);
        }
    }
    if !background {
        // Ignore has independent ownership, and the existing FileList creation
        // confirmation remains mandatory even for a single-kind preset.
        app.commit_ignore_default();
        render(&mut app);
        assert!(!app.shell.runtime.include_dirs);
        app.create_filelist();
        assert!(app
            .shell
            .features
            .filelist
            .workflow
            .pending_use_walker_confirmation
            .is_some());
        app.cancel_pending_filelist_use_walker();
        let saved = crate::app::tab_state::AppTabState::saved_from_shell(&app, false);
        for enabled in [false, true] {
            app.shell.runtime.use_filelist = enabled;
            app.maybe_reindex_from_filter_toggles(true, false, false, false);
            settle_preset(&mut app);
            render(&mut app);
            settle_preset(&mut app);
        }
        assert!(app.shell.runtime.include_files && app.shell.runtime.include_dirs);
        // Session storage carries the flags but not preset ownership.
        assert!(!saved.include_dirs);
        app.initialize_tabs_from_saved(vec![saved], 0);
        render(&mut app);
        settle_preset(&mut app);
        assert!(app.shell.runtime.include_files && app.shell.runtime.include_dirs);
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preset_filelist_requires_root_list_even_after_auto_used_walker() {
    let scope = test_settings_scope("preset-required");
    let root = test_root("preset-required");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("prototype"), []).unwrap();
    let mut app = scope.app(root.clone(), 50, String::new());
    settle_preset(&mut app);
    assert_eq!(app.shell.runtime.results[0].0, root.join("prototype"));
    let mut selected = preset("Required", &root, "");
    selected.source = PresetSource::Filelist;
    selected.entry_type = PresetEntryType::All;
    app.shell
        .features
        .presets
        .catalog
        .save_preset(selected)
        .unwrap();
    app.refresh_preset_picker_matches();
    app.apply_selected_preset();
    settle_preset(&mut app);
    assert!(
        app.shell.runtime.notice.contains("FileList was required"),
        "{}",
        app.shell.runtime.notice
    );
    assert!(app.shell.runtime.results.is_empty());
    let list = root.join("FileList.txt");
    fs::write(&list, "official\n").unwrap();
    fs::write(root.join("official"), []).unwrap();
    app.restart_current_index();
    settle_preset(&mut app);
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.results[0].0, root.join("official"));
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.start_add_preset();
    assert_eq!(
        app.shell.features.presets.picker.editor.source,
        PresetSource::Filelist
    );
    fs::remove_file(list).unwrap();
    app.restart_current_index();
    settle_preset(&mut app);
    assert!(app.shell.runtime.notice.contains("FileList was required"));
    assert!(!app
        .shell
        .runtime
        .results
        .iter()
        .any(|r| r.0 == root.join("prototype")));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preset_filelist_retires_live_walker_rows_after_a_committed_list() {
    for finishing in [false, true] {
        let scope = test_settings_scope("preset-required-live");
        let root = test_root("preset-required-live");
        fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        let candidate = root.join("prototype");
        fs::write(&candidate, []).unwrap();
        fs::write(root.join("official"), []).unwrap();
        fs::write(&list, "official\n").unwrap();
        let mut app = scope.app(root.clone(), 50, String::new());
        settle_preset(&mut app);
        assert_eq!(app.shell.runtime.results[0].0, root.join("official"));
        fs::remove_file(&list).unwrap();

        // Hold Auto between its first published batch and commit.
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        let real_worker = std::mem::replace(&mut app.shell.indexing.tx, tx);
        app.request_index_refresh();
        let request_id = rx.try_recv().unwrap().request_id;
        app.shell.indexing.tx = real_worker;
        let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&request_id].clone();
        mailbox
            .try_publish(IndexResponse::Started {
                request_id,
                source: IndexSource::Walker,
            })
            .unwrap();
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id,
                entries: vec![IndexEntry {
                    path: candidate.clone(),
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.shell.runtime.results.first().map(|row| &row.0) != Some(&candidate) {
            app.poll_index_response();
            assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
            thread::yield_now();
        }
        assert_eq!(
            app.shell.runtime.freshness.as_ref().unwrap().source,
            IndexSource::FileList(list)
        );
        app.shell.runtime.pinned_paths.insert(candidate);
        if finishing {
            app.shell.indexing.in_progress = false;
            app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
                request_id,
                source: IndexSource::Walker,
            });
        }
        let mut selected = preset("Required", &root, "");
        selected.source = PresetSource::Filelist;
        selected.entry_type = PresetEntryType::All;
        app.shell
            .features
            .presets
            .catalog
            .save_preset(selected)
            .unwrap();
        app.refresh_preset_picker_matches();
        app.apply_selected_preset();
        assert!(app.requires_filelist());
        assert!(app.shell.runtime.results.is_empty());
        assert!(app.shell.runtime.base_results.is_empty());
        assert!(app.shell.runtime.current_row.is_none());
        assert!(app.shell.runtime.pinned_paths.is_empty());
        settle_preset(&mut app);
        assert!(app.shell.runtime.notice.contains("FileList was required"));
        assert!(app.shell.runtime.results.is_empty());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn preset_filelist_rejects_late_walker_search_after_background_commit() {
    check_late_preset_search(false, false);
}

#[test]
fn preset_filelist_rejects_late_same_root_search_after_background_reindex() {
    check_late_preset_search(true, false);
}

#[test]
fn preset_filelist_rejects_late_other_root_search_after_background_commit() {
    check_late_preset_search(true, true);
}

fn check_late_preset_search(already_required: bool, change_root: bool) {
    let scope = test_settings_scope("preset-required-delayed");
    let root = test_root("preset-required-delayed");
    fs::create_dir_all(&root).unwrap();
    let stale = root.join("prototype");
    fs::write(&stale, []).unwrap();
    if already_required {
        fs::write(root.join("FileList.txt"), "prototype\n").unwrap();
    }
    let mut app = scope.app(root.clone(), 50, String::new());
    settle_preset(&mut app);
    let apply = |app: &mut FlistWalkerApp, target: &Path, entry_type| {
        let mut selected = preset("Required", target, "");
        selected.source = PresetSource::Filelist;
        selected.entry_type = entry_type;
        app.shell
            .features
            .presets
            .catalog
            .save_preset(selected)
            .unwrap();
        app.refresh_preset_picker_matches();
        app.apply_selected_preset();
        assert!(app.requires_filelist());
    };
    if already_required {
        apply(&mut app, &root, PresetEntryType::File);
        settle_preset(&mut app);
    }
    app.create_new_tab();
    app.switch_to_tab_index(0);
    let (request_tx, request_rx) = mpsc::channel();
    let (response_tx, response_rx) = mpsc::channel();
    app.shell.search = SearchCoordinator::new(request_tx, response_rx);
    app.shell.runtime.query_state.query = "prototype".into();
    app.enqueue_search_request();
    let old = request_rx.try_recv().unwrap();
    assert_eq!(old.entries[0].path, stale);

    let target = if change_root {
        root.join("other")
    } else {
        root.clone()
    };
    fs::create_dir_all(&target).unwrap();
    let official = target.join("official");
    fs::write(&official, []).unwrap();
    fs::write(target.join("FileList.txt"), "official\n").unwrap();
    apply(&mut app, &target, PresetEntryType::All);
    app.switch_to_tab_index(1);
    let deadline = Instant::now() + Duration::from_secs(10);
    while app
        .shell
        .tabs
        .get(0)
        .unwrap()
        .index_state
        .pending_index_request_id
        .is_some()
    {
        app.poll_index_response();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let expected = vec![(official, 0.0)];
    let check_background = |app: &FlistWalkerApp| {
        let committed = &app.shell.tabs.get(0).unwrap().result_state.committed;
        assert_eq!(committed.results, expected);
        assert_eq!(committed.current_row, Some(0));
    };
    check_background(&app);
    // Empty query + Score installs the list without submitting a new search.
    let delayed = |request_id| SearchResponse {
        request_id,
        results: vec![(stale.clone(), 1.0)],
        total_match_count: 1,
        sort_mode: old.sort_mode,
        sort_scope: old.sort_scope,
        error: None,
    };
    response_tx.send(delayed(old.request_id)).unwrap();
    app.poll_search_response();
    check_background(&app);
    assert!(old.cancel.load(Ordering::Acquire));
    // Routing alone cannot authorize a response once the tab has settled.
    let orphan = app.shell.search.allocate_request_id();
    let owner = app.shell.tabs.get(0).unwrap().id;
    app.shell.search.bind_request_tab(orphan, owner);
    response_tx.send(delayed(orphan)).unwrap();
    app.poll_search_response();
    check_background(&app);
    app.switch_to_tab_index(0);
    assert_eq!(app.shell.runtime.results, expected);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preset_ignore_is_tab_local_through_creation_and_session_save() {
    for reuse in [true, false] {
        let scope = test_settings_scope("preset-ignore-owner");
        let root = test_root("preset-ignore-owner");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("prototype"), []).unwrap();
        fs::write(root.join("official"), []).unwrap();
        let mut app = scope.app(root.clone(), 50, String::new());
        app.shell.runtime.use_filelist = false;
        app.shell.ui.ignore_list_enabled = true;
        app.shell.runtime.ignore_list_terms = Arc::new(vec!["prototype".into()].into());
        app.request_index_refresh();
        settle_preset(&mut app);
        assert_eq!(app.shell.runtime.results.len(), 1);
        app.create_new_tab();
        let mut selected = preset("Show all", &root, "");
        selected.entry_type = PresetEntryType::All;
        selected.ignore_enabled = false;
        app.shell
            .features
            .presets
            .catalog
            .save_preset(selected)
            .unwrap();
        app.refresh_preset_picker_matches();
        app.apply_selected_preset();
        settle_preset(&mut app);
        assert!(!app.shell.ui.ignore_list_enabled);
        assert_eq!(app.shell.runtime.results.len(), 2);
        let ui = scope.saved_roots_path().with_extension("ui.json");
        app.save_ui_state_to_path(&ui);
        assert!(FlistWalkerApp::load_ui_state_from_path(&ui).ignore_list_enabled);
        app.create_new_tab();
        settle_preset(&mut app);
        assert!(app.shell.ui.ignore_list_enabled);
        assert_eq!(app.shell.runtime.results.len(), 1);
        app.switch_to_tab_index(0);
        assert!(app.shell.ui.ignore_list_enabled);
        app.request_index_refresh();
        // Complete A's request while B's visible Ignore checkbox is off.
        app.switch_to_tab_index(1);
        assert!(!app.shell.ui.ignore_list_enabled);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app
            .shell
            .tabs
            .get(0)
            .unwrap()
            .index_state
            .pending_index_request_id
            .is_some()
        {
            app.poll_index_response();
            app.poll_search_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        app.switch_to_tab_index(0);
        settle_preset(&mut app);
        assert_eq!(app.shell.runtime.results.len(), 1);
        if !reuse {
            app.shell
                .runtime
                .snapshot_freshness_mut()
                .unwrap()
                .reusable_walker_follow_links = None;
        }
        app.create_filelist();
        let until = Instant::now() + Duration::from_secs(10);
        let list = root.join("FileList.txt");
        while !list.exists() || app.shell.features.filelist.workflow.in_progress {
            app.poll_index_response();
            app.try_finish_active_index_after_pending_drain();
            app.poll_filelist_response();
            if app.current_filelist_dialog_kind() == Some(FileListDialogKind::Output) {
                app.confirm_pending_filelist_overwrite();
            }
            if app
                .shell
                .features
                .filelist
                .workflow
                .pending_ancestor_confirmation
                .is_some()
            {
                app.skip_pending_filelist_ancestor_propagation();
            }
            assert!(Instant::now() < until, "{}", app.shell.runtime.notice);
            thread::yield_now();
        }
        let info = crate::indexer::auto::run(
            &list,
            ui.parent().unwrap(),
            crate::indexer::auto::Action::Inspect,
            &|| false,
        )
        .unwrap()
        .info;
        let rules = info.ignore_rules.expect("saved preset exclusion rules");
        assert_eq!(
            fs::read_to_string(list).unwrap(),
            format!(
                "#@FlistWalker AutoUpdate=false\n#@FlistWalker UpdateInterval={}h\n#@FlistWalker IgnoreRules={rules}\nofficial\n",
                info.hours
            )
        );
        app.switch_to_tab_index(1);
        assert!(!app.shell.ui.ignore_list_enabled);
        app.shell.ui.ignore_list_enabled = true;
        app.commit_ignore_default();
        assert!(app.shell.tabs.get(1).unwrap().preset_ignore.is_none());
        assert!(app.shell.ui.ignore_default());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn named_root_and_preset_editors_preserve_path_whitespace() {
    use crate::app::worker::protocol::CatalogRequestKind;
    let root = test_root("exact-catalog-path");
    let path = root.join("資料　");
    let mut app = FlistWalkerApp::new(root, 50, String::new());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.catalog.tx = tx;
    app.shell.features.presets.picker.open = true;
    app.open_named_root_manager();
    app.start_add_named_root();
    let editor = &mut app.shell.features.presets.picker.named_roots.editor;
    editor.name = " work ".into();
    editor.path = path.display().to_string();
    app.request_save_named_root();
    let CatalogRequestKind::AddNamedRoot { name, path: saved } = rx.try_recv().unwrap().kind else {
        panic!()
    };
    assert_eq!(name, "work");
    assert_eq!(saved, path);
    app.shell.worker_bus.catalog.in_progress = false;
    let editor = &mut app.shell.features.presets.picker.editor;
    editor.open = true;
    editor.name = "find".into();
    editor.root_path = path.display().to_string();
    app.request_save_preset_edit();
    let CatalogRequestKind::AddPreset { preset, .. } = rx.try_recv().unwrap().kind else {
        panic!()
    };
    assert_eq!(preset.root_path, path);
}

#[test]
fn tc_174_gui_save_binds_named_root_independently_of_fallback() {
    use crate::app::worker::protocol::CatalogRequestKind;
    let root = test_root("preset-mapping");
    fs::create_dir_all(&root).unwrap();
    for edit in [false, true] {
        let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
        let named = root.join("registered");
        app.shell
            .features
            .presets
            .catalog
            .add_named_root("Work", named.clone())
            .unwrap();
        app.shell.features.presets.picker.open = true;
        app.start_add_preset();
        let editor = &mut app.shell.features.presets.picker.editor;
        editor.name = "save".into();
        editor.root_name = Some("work".into());
        if edit {
            editor.original_name = "previous".into();
        }
        let (tx, rx) = mpsc::channel();
        app.shell.worker_bus.catalog.tx = tx;
        app.request_save_preset_edit();
        let (preset, observed) = match rx.try_recv().unwrap().kind {
            CatalogRequestKind::AddPreset {
                preset,
                observed_root,
            } if !edit => (preset, observed_root),
            CatalogRequestKind::ReplacePreset {
                preset,
                observed_root,
                ..
            } if edit => (preset, observed_root),
            _ => panic!("missing preset request"),
        };
        assert_eq!(observed, Some(named));
        assert_eq!(preset.root_path, root);
        let catalog = &mut app.shell.features.presets.catalog;
        catalog.remove_named_root("work").unwrap();
        assert!(catalog
            .check_preset_root(&preset, observed.as_deref())
            .is_err());
    }
    fs::remove_dir_all(root).unwrap();
}

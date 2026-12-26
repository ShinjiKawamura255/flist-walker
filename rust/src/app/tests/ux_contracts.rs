//! GUI contract tests use real pointer/key events and capture worker requests at the channel.
//! They do not use render probes that short-circuit production callbacks or launch OS actions.
use super::support::{copied, key_event};
use super::*;
use crate::app::tab_state::TabResourceTransition;

#[derive(Default)]
struct Gui {
    ctx: egui::Context,
    time: f64,
}

impl Gui {
    fn frame(
        &mut self,
        app: &mut FlistWalkerApp,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        self.time += 0.02;
        self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                time: Some(self.time),
                events,
                modifiers,
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        )
    }

    fn idle(&mut self, app: &mut FlistWalkerApp) -> egui::FullOutput {
        self.frame(app, vec![], egui::Modifiers::NONE)
    }

    fn click(
        &mut self,
        app: &mut FlistWalkerApp,
        pos: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        self.frame(
            app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
            ],
            modifiers,
        );
        self.frame(
            app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            modifiers,
        )
    }
}

fn maybe_text_rect(
    output: &egui::FullOutput,
    predicate: impl Fn(&str) -> bool,
) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, predicate: &impl Fn(&str) -> bool) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(text) if predicate(text.galley.text()) => {
                Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, predicate)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, &predicate))
}

fn text_rect(output: &egui::FullOutput, predicate: impl Fn(&str) -> bool) -> egui::Rect {
    maybe_text_rect(output, predicate).expect("expected text must be painted")
}

fn prepare(app: &mut FlistWalkerApp, paths: &[PathBuf]) {
    reset_index_request_state_for_test(app);
    app.shell.indexing.pending_finish = None;
    app.shell
        .indexing
        .apply_resource_transition(TabResourceTransition::Success);
    app.shell.search.clear_active_request_state();
    app.shell.ui.show_preview = false;
    app.shell.runtime.use_filelist = false;
    let entries = Arc::new(paths.iter().cloned().map(file_entry).collect());
    let committed = app.shell.runtime.committed_for_test_mut();
    committed.entries = Arc::clone(&entries);
    committed.all_entries = entries;
    committed.results = paths.iter().cloned().map(|path| (path, 0.0)).collect();
    committed.base_results = committed.results.clone();
    committed.total_match_count = paths.len();
    committed.current_row = (!paths.is_empty()).then_some(0);
}

#[test]
fn ux_contract_search_failure_remains_visible_during_pending_input_and_after_clear() {
    let scope = test_settings_scope("ux-search-failure");
    let mut app = scope.app(test_root("ux-search-failure-root"), 50, "name:".into());
    prepare(&mut app, &[]);
    let (request_tx, _request_rx) = mpsc::channel();
    let (response_tx, response_rx) = mpsc::channel();
    app.shell.search = SearchCoordinator::new(request_tx, response_rx);
    app.enqueue_search_request();
    drop(response_tx);
    app.poll_search_response();
    app.set_notice("Unrelated later notice");
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let output = gui.idle(&mut app);
    text_rect(&output, |text| text.contains("Restart FlistWalker"));
    text_rect(&output, |text| text == "Enter a value after name:");
    assert!(maybe_text_rect(&output, |text| text == "Searching...").is_none());
    app.shell.runtime.query_state.query.clear();
    app.shell.runtime.query_state.search_error = None;
    app.update_results();
    let output = gui.idle(&mut app);
    text_rect(&output, |text| text.contains("Restart FlistWalker"));
    for history in [false, true] {
        app.shell.ui.ime_composition_active = !history;
        app.shell.runtime.query_state.history_search_active = history;
        let output = gui.ctx.run_ui(egui::RawInput::default(), |ui| {
            app.render_query_assistance(ui);
        });
        text_rect(&output, |text| text.contains("Restart FlistWalker"));
    }
}

#[test]
fn ux_contract_double_click_dispatches_clicked_path_and_enter_dispatches_pins() {
    for shift in [false, true] {
        let scope = test_settings_scope("ux-contract-pointer");
        let root = test_root("ux-contract-pointer-root");
        let clicked = root.join("clicked.txt");
        let hidden = root.join("hidden-pin.txt");
        let mut app = scope.app(root.clone(), 50, String::new());
        prepare(&mut app, std::slice::from_ref(&clicked));
        app.shell.runtime.pinned_paths.insert(hidden.clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text.ends_with("clicked.txt")).center();
        let modifiers = if shift {
            egui::Modifiers::SHIFT
        } else {
            egui::Modifiers::NONE
        };
        gui.click(&mut app, pos, modifiers);
        assert!(rx.try_recv().is_err(), "single click must not execute");
        gui.click(&mut app, pos, modifiers);
        let request = rx.try_recv().expect("double click must dispatch an action");
        assert_eq!(request.paths, vec![clicked]);
        assert_eq!(request.root, root);
        assert_eq!(request.open_parent_for_files, shift);
        assert!(rx.try_recv().is_err(), "one double click dispatches once");
        gui.frame(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        let request = rx.try_recv().expect("Enter must keep PIN-first activation");
        assert_eq!(request.paths, vec![hidden.clone()]);
        assert_eq!(request.open_parent_for_files, shift);
        assert!(app.shell.runtime.pinned_paths.contains(&hidden));
        assert!(rx.try_recv().is_err());
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == "Open selected (1)").center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        let request = rx
            .try_recv()
            .expect("top action must also use PIN selection");
        assert_eq!(request.paths, vec![hidden]);
        assert!(!request.open_parent_for_files);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn ux_contract_sort_dropdown_keeps_all_matches_through_the_selection_frame() {
    for mode in [
        ResultSortMode::ModifiedDesc,
        ResultSortMode::CreatedDesc,
        ResultSortMode::SizeDesc,
    ] {
        let scope = test_settings_scope("ux-contract-sort");
        let root = test_root("ux-contract-sort-root");
        let mut app = scope.app(root.clone(), 1, "item".into());
        prepare(&mut app, &[root.join("item.txt")]);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == "Score").center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == mode.label()).center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        assert_eq!(app.shell.runtime.result_sort_mode, mode);
        assert_eq!(
            app.shell.runtime.result_sort_scope,
            ResultSortScope::AllMatches
        );
        let request = rx.try_recv().expect("GUI selection dispatches search");
        assert_eq!(request.sort_mode, mode);
        assert_eq!(request.sort_scope, ResultSortScope::AllMatches);
        assert!(
            rx.try_recv().is_err(),
            "scope must not be reverted by the same frame"
        );
        let output = gui.idle(&mut app);
        assert_eq!(
            app.shell.runtime.result_sort_scope,
            ResultSortScope::AllMatches
        );
        let pos = text_rect(&output, |text| text == "All matches").center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == "Shown results").center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        assert_eq!(
            app.shell.runtime.result_sort_scope,
            ResultSortScope::ShownResults
        );
        let request = rx.try_recv().expect("explicit Shown search");
        assert_eq!(request.sort_scope, ResultSortScope::ShownResults);
        let output = gui.idle(&mut app);
        text_rect(&output, |text| text == "Sorting shown 1 results only");
    }
}

#[test]
fn ux_contract_typo_advice_and_query_error_are_both_painted() {
    let scope = test_settings_scope("ux-contract-error");
    let root = test_root("ux-contract-error-root");
    let mut app = scope.app(root.clone(), 50, "neme:report [".into());
    prepare(&mut app, &[root.join("report.txt")]);
    app.shell.runtime.use_regex = true;
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.enqueue_search_request();
    let request = rx.try_recv().unwrap();
    let (results, error) = crate::search::rank_search_results(
        &Arc::new(
            request
                .entries
                .iter()
                .map(|e| crate::entry::Entry::new(e.path().to_path_buf(), e.kind))
                .collect(),
        ),
        &request.query,
        &request.root,
        request.limit,
        request.use_regex,
        request.ignore_case,
        request.prefer_relative,
        &mut SearchPrefixCache::default(),
        request.sort_mode,
        request.sort_scope,
    );
    let error = error.expect("real query evaluator must reject the regex");
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app,
        SearchResponse {
            request_id: request.request_id,
            results: results.results,
            total_match_count: results.total_match_count,
            sort_mode: request.sort_mode,
            sort_scope: request.sort_scope,
            error: Some(error.clone()),
        }
    ));
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let output = gui.idle(&mut app);
    text_rect(&output, |text| text == "Did you mean name: ?");
    // Exact text excludes the separately prefixed footer notice.
    text_rect(&output, |text| text == error);
    assert_eq!(app.shell.runtime.query_state.query, "neme:report [");
}

#[test]
fn ux_contract_empty_field_keeps_non_error_input_prompt() {
    let scope = test_settings_scope("ux-contract-pending");
    let mut app = scope.app(test_root("ux-contract-pending-root"), 50, "name:".into());
    prepare(&mut app, &[]);
    let error = crate::query::CompiledQuery::compile(
        "name:",
        crate::query::QueryOptions {
            use_regex: false,
            ignore_case: true,
        },
    )
    .expect_err("empty field must be rejected by the shared parser");
    app.shell.runtime.query_state.search_error = Some(("name:".into(), error.clone()));
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let output = gui.idle(&mut app);
    text_rect(&output, |text| text == "Enter a value after name:");
    assert!(maybe_text_rect(&output, |text| text == error).is_none());
}

#[test]
fn ux_contract_pin_count_and_clear_highlight_follow_real_clear_button() {
    fn has_fill(shape: &egui::Shape, pos: egui::Pos2, color: egui::Color32) -> bool {
        match shape {
            egui::Shape::Rect(rect) => rect.rect.contains(pos) && rect.fill == color,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_fill(shape, pos, color)),
            _ => false,
        }
    }
    for dark in [false, true] {
        let scope = test_settings_scope("ux-contract-clear");
        let root = test_root("ux-contract-clear-root");
        let mut app = scope.app(root.clone(), 50, "keep query".into());
        prepare(&mut app, &[]);
        let mut gui = Gui::default();
        gui.ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        let selected_color = if dark {
            egui::Color32::from_rgb(77, 61, 37)
        } else {
            egui::Color32::from_rgb(247, 231, 200)
        };
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == "Clear Selected").center();
        assert!(!output
            .shapes
            .iter()
            .any(|shape| has_fill(&shape.shape, pos, selected_color)));
        app.shell
            .runtime
            .pinned_paths
            .insert(root.join("hidden.txt"));
        let output = gui.idle(&mut app);
        text_rect(&output, |text| text == "Open selected (1)");
        text_rect(&output, |text| text == "Copy selected (1)");
        text_rect(&output, |text| text == "Pinned (1)...");
        let pos = text_rect(&output, |text| text == "Clear Selected").center();
        assert!(output
            .shapes
            .iter()
            .any(|shape| has_fill(&shape.shape, pos, selected_color)));
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        assert!(app.shell.runtime.pinned_paths.is_empty());
        assert_eq!(app.shell.runtime.query_state.query, "keep query");
        let output = gui.frame(
            &mut app,
            vec![egui::Event::PointerMoved(egui::pos2(-10.0, -10.0))],
            egui::Modifiers::NONE,
        );
        text_rect(&output, |text| text == "Open / Execute");
        text_rect(&output, |text| text == "Copy Path(s)");
        assert!(maybe_text_rect(&output, |text| text.starts_with("Pinned (")).is_none());
        let pos = text_rect(&output, |text| text == "Clear Selected").center();
        assert!(!output
            .shapes
            .iter()
            .any(|shape| has_fill(&shape.shape, pos, selected_color)));
    }
}

#[test]
fn ux_contract_pinned_clear_highlight_does_not_reflow_results_on_hover() {
    fn painted_texts(output: &egui::FullOutput) -> Vec<String> {
        fn collect(shape: &egui::Shape, texts: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, texts);
                    }
                }
                _ => {}
            }
        }

        let mut texts = Vec::new();
        for shape in &output.shapes {
            collect(&shape.shape, &mut texts);
        }
        texts
    }

    for dark in [false, true] {
        let scope = test_settings_scope("ux-contract-clear-hover-layout");
        let root = test_root("ux-contract-clear-hover-layout-root");
        let mut app = scope.app(root.clone(), 50, "keep query".into());
        prepare(&mut app, &[]);
        app.shell
            .runtime
            .pinned_paths
            .insert(root.join("hidden.txt"));

        let mut gui = Gui::default();
        gui.ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });

        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let clear_center = text_rect(&output, |text| text == "Clear Selected").center();
        let results_top = maybe_text_rect(&output, |text| text == "0 shown")
            .map(|rect| rect.top())
            .unwrap_or_else(|| panic!("painted texts: {:?}", painted_texts(&output)));

        let hovered_output = gui.frame(
            &mut app,
            vec![egui::Event::PointerMoved(clear_center)],
            egui::Modifiers::NONE,
        );
        let hovered_results_top = maybe_text_rect(&hovered_output, |text| text == "0 shown")
            .map(|rect| rect.top())
            .unwrap_or_else(|| {
                panic!(
                    "hovered painted texts: {:?}",
                    painted_texts(&hovered_output)
                )
            });

        assert_eq!(
            hovered_results_top, results_top,
            "hovering Clear Selected must not move the Results panel"
        );
    }
}

#[test]
fn ux_contract_editor_commit_buttons_follow_windows_order() {
    for named_root in [false, true] {
        let scope = test_settings_scope("editor-button-order");
        let mut app = scope.app(test_root("editor-button-order-root"), 30, String::new());
        app.shell.features.presets.picker.open = true;
        if named_root {
            app.open_named_root_manager();
            app.start_add_named_root();
        } else {
            app.start_add_preset();
        }
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let save = text_rect(&output, |text| text == "Save");
        let cancel = text_rect(&output, |text| text == "Cancel");
        assert!(
            save.right() < cancel.left(),
            "Save precedes Cancel; named_root={named_root}"
        );
        assert!((save.center().y - cancel.center().y).abs() < 1.0);
    }
}

#[test]
fn ux_contract_preset_search_text_and_commit_buttons_fit_small_window() {
    let scope = test_settings_scope("preset-search-text-small-window");
    let mut app = scope.app(
        test_root("preset-search-text-small-root"),
        30,
        String::new(),
    );
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    app.shell.features.presets.picker.editor.search_text = "syashin".into();
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
    for frame in 0..3 {
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 * 0.02),
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        );
        if frame == 2 {
            for label in ["Search text", "syashin", "Save", "Cancel"] {
                let rect = text_rect(&output, |text| text == label);
                assert!(screen.contains_rect(rect), "{label}: {rect:?}");
            }
        }
    }
}

#[test]
fn ux_contract_pin_indicator_tracks_repeated_tab_and_hidden_pins() {
    for dark in [false, true] {
        let scope = test_settings_scope("pin-indicator-tab");
        let root = test_root("pin-indicator-tab-root");
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        let mut app = scope.app(root, 50, String::new());
        prepare(&mut app, &[first.clone(), second.clone()]);
        let mut gui = Gui::default();
        gui.ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        gui.idle(&mut app);
        for _ in 0..3 {
            for pinned in [true, false] {
                let output = gui.frame(
                    &mut app,
                    vec![egui::Event::Key {
                        key: egui::Key::Tab,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    egui::Modifiers::NONE,
                );
                assert_eq!(app.shell.runtime.pinned_paths.contains(&first), pinned);
                assert_eq!(app.shell.runtime.current_row, Some(0));
                assert_eq!(
                    maybe_text_rect(&output, |text| text == "Pinned (1)...").is_some(),
                    pinned
                );
            }
        }
        app.shell.runtime.pinned_paths.insert(first);
        app.shell.runtime.pinned_paths.insert(second);
        prepare(&mut app, &[]); // Filtering out results must not hide a retained PIN.
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |text| text == "Pinned (2)...").center();
        gui.click(&mut app, pos, egui::Modifiers::NONE);
        assert!(app.shell.ui.selection_inspector.is_some());
    }
}

fn release_key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    }
}

#[test]
fn input_ownership_popup_blocks_background_actions_until_closed() {
    use egui::{Key, Modifiers as M};
    for label in [
        "Score",
        "Shown results",
        "File List...",
        "Index...",
        "Depth",
    ] {
        let scope = test_settings_scope("popup-keys");
        let root = test_root("popup-keys");
        let mut app = scope.app(root.clone(), 50, "item".into());
        prepare(&mut app, &[root.join("item1.txt"), root.join("item2.txt")]);
        app.shell.runtime.emacs_keybindings_enabled = true;
        let pin = root.join("hidden.txt");
        app.shell.runtime.pinned_paths.insert(pin.clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        for (key, mods) in [
            (Key::ArrowDown, M::NONE),
            (Key::Enter, M::NONE),
            (Key::Enter, M::SHIFT),
            (Key::J, M::CTRL),
            (Key::M, M::CTRL),
            (Key::Tab, M::NONE),
            (Key::Tab, M::SHIFT),
            (Key::I, M::CTRL),
            (Key::G, M::CTRL),
            (Key::Escape, M::NONE),
        ] {
            if !egui::Popup::is_any_open(&gui.ctx) {
                let out = gui.idle(&mut app);
                let pos = text_rect(&out, |s| {
                    if label == "Depth" {
                        s.starts_with("Depth")
                    } else {
                        s == label
                    }
                })
                .center();
                gui.click(&mut app, pos, M::NONE);
                gui.idle(&mut app);
            }
            assert!(egui::Popup::is_any_open(&gui.ctx), "{label} before {key:?}");
            gui.frame(
                &mut app,
                vec![key_event(key, mods), release_key(key, mods)],
                mods,
            );
            assert!(rx.try_recv().is_err(), "{label} dispatched {key:?}");
            assert_eq!(
                app.shell.runtime.query_state.query, "item",
                "{label} {key:?}"
            );
            assert_eq!(app.shell.runtime.current_row, Some(0), "{label} {key:?}");
            assert_eq!(app.shell.runtime.pinned_paths.len(), 1, "{label} {key:?}");
            assert!(app.shell.runtime.pinned_paths.contains(&pin));
        }
        assert!(!egui::Popup::is_any_open(&gui.ctx), "{label} Escape");
        gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
        assert_eq!(rx.try_recv().unwrap().paths, vec![pin]);
    }
}

#[test]
fn input_ownership_ime_preedit_and_commit_do_not_activate_results() {
    use egui::{Event, ImeEvent, Key, Modifiers as M};
    for (key, mods) in [
        (Key::Enter, M::NONE),
        (Key::Enter, M::SHIFT),
        (Key::J, M::CTRL),
        (Key::M, M::CTRL),
    ] {
        let scope = test_settings_scope("ime-activation");
        let root = test_root("ime-activation");
        let mut app = scope.app(root.clone(), 50, "item".into());
        prepare(&mut app, &[root.join("item.txt")]);
        app.shell.runtime.emacs_keybindings_enabled = true;
        let pin = root.join("hidden.txt");
        app.shell.runtime.pinned_paths.insert(pin.clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let preedit = Event::Ime(ImeEvent::Preedit {
            text: "か".into(),
            active_range_chars: None,
        });
        let commit = || Event::Ime(ImeEvent::Commit("蚊".into()));
        for events in [
            vec![preedit, key_event(key, mods)],
            vec![key_event(key, mods)],
            vec![commit(), key_event(key, mods)],
            vec![key_event(key, mods), commit()],
        ] {
            gui.frame(&mut app, events, mods);
            assert!(rx.try_recv().is_err(), "IME leaked {key:?}");
        }
        assert!(!app.shell.ui.ime_composition_active);
        assert_eq!(app.shell.runtime.query_state.query, "item蚊蚊");
        gui.idle(&mut app);
        // egui marks a second down event without an intervening release as a repeat.
        for _ in 0..2 {
            gui.frame(&mut app, vec![key_event(key, mods)], mods);
            assert!(rx.try_recv().is_err(), "held IME key leaked {key:?}");
        }
        gui.frame(
            &mut app,
            vec![release_key(key, mods), key_event(key, mods)],
            mods,
        );
        assert_eq!(rx.try_recv().unwrap().paths, vec![pin.clone()]);
        assert!(rx.try_recv().is_err());
        // A new press can execute a PIN, but holding that press must not repeat it.
        gui.frame(&mut app, vec![key_event(key, mods)], mods);
        assert!(rx.try_recv().is_err());
        gui.frame(
            &mut app,
            vec![release_key(key, mods), key_event(key, mods)],
            mods,
        );
        assert_eq!(rx.try_recv().unwrap().paths, vec![pin]);
    }
}

#[test]
fn input_ownership_copy_button_checks_press_and_release_across_repaints() {
    use egui::{Event, Modifiers as M};
    for repaint in [false, true] {
        let scope = test_settings_scope("copy-press");
        let root = test_root("copy-press");
        let mut app = scope.app(root.clone(), 50, "item".into());
        let a = root.join("item1.txt");
        let b = root.join("item2.txt");
        prepare(&mut app, &[a.clone(), b.clone()]);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let out = gui.idle(&mut app);
        let pos = text_rect(&out, |s| s == "Copy Path(s)").center();
        let hit = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        gui.frame(&mut app, vec![Event::PointerMoved(pos), hit(true)], M::NONE);
        app.replace_results_snapshot(vec![(b.clone(), 1.), (a, 0.)], false);
        if repaint {
            gui.idle(&mut app);
        }
        assert!(copied(gui.frame(&mut app, vec![hit(false)], M::NONE)).is_empty());
        assert_eq!(
            copied(gui.click(&mut app, pos, M::NONE)),
            vec![normalize_path_for_display(&b)]
        );
    }
}

#[test]
fn input_ownership_copy_after_movement_checks_the_painted_destination() {
    use egui::{Event, Key, Modifiers as M};
    let scope = test_settings_scope("copy-move");
    let root = test_root("copy-move");
    let mut app = scope.app(root.clone(), 50, "item".into());
    let a = root.join("item1.txt");
    let b = root.join("item2.txt");
    let c = root.join("item3.txt");
    prepare(&mut app, &[a.clone(), b.clone()]);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.idle(&mut app);
    let copy = |gui: &mut Gui, app: &mut FlistWalkerApp| {
        copied(gui.frame(
            app,
            vec![key_event(Key::ArrowDown, M::NONE), Event::Copy],
            gui_shortcut_modifiers(true),
        ))
    };
    assert_eq!(
        copy(&mut gui, &mut app),
        vec![normalize_path_for_display(&b)]
    );
    gui.frame(&mut app, vec![key_event(Key::ArrowUp, M::NONE)], M::NONE);
    app.replace_results_snapshot(vec![(a, 1.), (c, 0.)], false);
    assert!(copy(&mut gui, &mut app).is_empty());
    assert_eq!(app.shell.runtime.current_row, Some(1));
}

#[test]
fn input_ownership_popup_tab_cannot_activate_background_toolbar() {
    use egui::{Key, Modifiers as M};
    let scope = test_settings_scope("popup-tab");
    let root = test_root("popup-tab");
    let mut app = scope.app(root.clone(), 50, "item".into());
    prepare(&mut app, &[root.join("item.txt")]);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let out = gui.idle(&mut app);
    let pos = text_rect(&out, |s| s == "Score").center();
    gui.click(&mut app, pos, M::NONE);
    let out = gui.idle(&mut app);
    let name = text_rect(&out, |s| s == ResultSortMode::NameAsc.label()).center();
    for _ in 0..30 {
        gui.frame(&mut app, vec![key_event(Key::Tab, M::NONE)], M::NONE);
        assert!(egui::Popup::is_any_open(&gui.ctx));
        if let Some(widget) = gui
            .ctx
            .memory(|m| m.focused())
            .and_then(|id| gui.ctx.read_response(id))
        {
            assert!(
                egui::Popup::is_id_open(&gui.ctx, widget.layer_id.id),
                "Tab left popup: {:?}",
                widget.rect
            );
            if widget.rect.contains(name) && widget.rect.height() < 36. {
                gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
                assert!(rx.try_recv().is_err());
                assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
                // Some ComboBox selections leave the menu open until Escape.
                if egui::Popup::is_any_open(&gui.ctx) {
                    gui.frame(&mut app, vec![key_event(Key::Escape, M::NONE)], M::NONE);
                }
                assert!(!egui::Popup::is_any_open(&gui.ctx));
                gui.idle(&mut app);
                gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
                assert!(rx.try_recv().is_err(), "held popup Enter activated Results");
                gui.frame(&mut app, vec![release_key(Key::Enter, M::NONE)], M::NONE);
                gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
                assert_eq!(rx.try_recv().unwrap().paths, vec![root.join("item.txt")]);
                assert!(rx.try_recv().is_err());
                return;
            }
        }
    }
    panic!("Tab did not reach the sort options");
}

#[test]
fn input_ownership_ime_focus_loss_resumes_shortcuts_without_a_commit() {
    use egui::{Event, ImeEvent, Key, Modifiers as M};
    let scope = test_settings_scope("ime-focus-loss");
    let root = test_root("ime-focus-loss");
    let mut app = scope.app(root.clone(), 50, "item".into());
    let second = root.join("item2.txt");
    prepare(&mut app, &[root.join("item1.txt"), second.clone()]);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.ctx
        .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
    gui.frame(
        &mut app,
        vec![Event::Ime(ImeEvent::Preedit {
            text: "か".into(),
            active_range_chars: None,
        })],
        M::NONE,
    );
    assert!(app.shell.ui.ime_composition_active);
    assert_eq!(app.shell.runtime.query_state.query, "itemか");
    gui.ctx
        .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
    gui.idle(&mut app);
    assert!(!app.shell.ui.ime_composition_active);
    assert_eq!(app.shell.runtime.query_state.query, "item");
    commit_query_history_for_test(&mut app);
    assert!(!app
        .shell
        .runtime
        .query_state
        .query_history
        .iter()
        .any(|q| q.contains("か")));
    gui.frame(&mut app, vec![key_event(Key::ArrowDown, M::NONE)], M::NONE);
    assert_eq!(app.shell.runtime.current_row, Some(1));
    gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
    // Canceling preedit dispatched a new search for the restored query.
    assert!(app.shell.search.in_progress());
    assert!(rx.try_recv().is_err());
    settle_query(&mut app, &[root.join("item1.txt"), second.clone()]);
    gui.idle(&mut app);
    gui.frame(
        &mut app,
        vec![
            release_key(Key::Enter, M::NONE),
            key_event(Key::Enter, M::NONE),
        ],
        M::NONE,
    );
    assert_eq!(rx.try_recv().unwrap().paths, vec![second]);
    assert!(rx.try_recv().is_err());
}

#[test]
fn input_ownership_abandoned_preedit_never_replaces_another_query() {
    use egui::{Event, ImeEvent, Modifiers as M};
    for case in ["replacement", "tab", "empty", "same_text"] {
        let scope = test_settings_scope("ime-owner");
        let root = test_root("ime-owner");
        let mut app = scope.app(root.clone(), 50, "item".into());
        prepare(&mut app, &[root.join("item1.txt"), root.join("item2.txt")]);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let preedit = |s: &str| {
            Event::Ime(ImeEvent::Preedit {
                text: s.to_string(),
                active_range_chars: None,
            })
        };
        for text in ["か", "かな"] {
            gui.frame(&mut app, vec![preedit(text)], M::NONE);
            assert!(app.shell.ui.ime_composition_active);
        }
        match case {
            "replacement" => {
                app.shell.runtime.query_state.query = "new".into();
                app.mark_query_edited();
                gui.ctx
                    .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
                gui.idle(&mut app);
                assert_eq!(app.shell.runtime.query_state.query, "new");
            }
            "same_text" => {
                // An independent query replacement may be textually identical.
                app.shell.runtime.query_state.query = "itemかな".into();
                app.mark_query_edited();
                gui.ctx
                    .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
                gui.idle(&mut app);
                assert!(!app.shell.ui.ime_composition_active);
                assert_eq!(app.shell.runtime.query_state.query, "itemかな");
                continue;
            }
            "tab" => {
                app.create_new_tab();
                app.shell.runtime.query_state.query = "other".into();
                gui.idle(&mut app);
                assert_eq!(app.shell.runtime.query_state.query, "other");
                app.switch_to_tab_index(0);
                assert_eq!(app.shell.runtime.query_state.query, "item");
            }
            "empty" => {
                gui.frame(&mut app, vec![preedit("")], M::NONE);
                assert_eq!(app.shell.runtime.query_state.query, "item");
            }
            _ => unreachable!(),
        }
        assert!(!app.shell.ui.ime_composition_active);
        commit_query_history_for_test(&mut app);
        assert!(app
            .shell
            .runtime
            .query_state
            .query_history
            .iter()
            .all(|q| !q.contains('か')));
    }
}

#[test]
fn input_ownership_ime_keeps_committed_part_before_next_preedit() {
    use egui::{
        text::{CCursor, CCursorRange},
        widgets::text_edit::TextEditState,
        Event, ImeEvent, Modifiers as M,
    };
    let preedit = |s: &str| {
        Event::Ime(ImeEvent::Preedit {
            text: s.into(),
            active_range_chars: None,
        })
    };
    for (initial, range, accepted, expected, caret, delayed) in [
        (
            "item",
            4..4,
            Some(Event::Ime(ImeEvent::Commit("蚊".into()))),
            "item蚊",
            5..5,
            None,
        ),
        (
            "あXYZい",
            1..4,
            Some(Event::Ime(ImeEvent::Commit("蚊".into()))),
            "あ蚊い",
            2..2,
            None,
        ),
        (
            "あXYZい",
            1..4,
            Some(Event::Text("日本".into())),
            "あ日本い",
            3..3,
            None,
        ),
        ("あXYZい", 1..4, None, "あXYZい", 1..4, Some(preedit(""))),
        (
            "あXYZい",
            1..4,
            None,
            "あXYZい",
            1..4,
            Some(Event::Ime(ImeEvent::Commit(String::new()))),
        ),
    ] {
        let scope = test_settings_scope("ime-mixed");
        let root = test_root("ime-mixed");
        let mut app = scope.app(root.clone(), 50, initial.into());
        prepare(&mut app, &[root.join("item.txt")]);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let id = app.shell.ui.query_input_id;
        gui.ctx.memory_mut(|m| m.request_focus(id));
        let mut state = TextEditState::load(&gui.ctx, id).unwrap();
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(range.start),
            CCursor::new(range.end),
        )));
        if delayed.is_some() {
            let mut undoer = state.undoer();
            undoer.add_undo(&(CCursorRange::default(), "before".to_owned()));
            state.set_undoer(undoer);
        }
        state.store(&gui.ctx, id);
        if matches!(accepted, Some(Event::Ime(_))) {
            gui.frame(&mut app, vec![preedit("か")], M::NONE);
        }
        let committed = accepted.is_some();
        let mut events = accepted.into_iter().collect::<Vec<_>>();
        events.push(preedit("な"));
        gui.frame(&mut app, events, M::NONE);
        assert!(app.shell.ui.ime_composition_active);
        assert!(app.shell.runtime.query_state.query.contains('な'));
        gui.ctx.memory_mut(|m| m.surrender_focus(id));
        gui.idle(&mut app);
        assert_eq!(app.shell.runtime.query_state.query, expected);
        commit_query_history_for_test(&mut app);
        if committed {
            assert_eq!(
                app.shell.runtime.query_state.query_history.back().unwrap(),
                expected
            );
        }
        gui.ctx.memory_mut(|m| m.request_focus(id));
        gui.idle(&mut app);
        if let Some(event) = delayed.as_ref() {
            gui.frame(&mut app, vec![event.clone()], M::NONE);
            assert_eq!(app.shell.runtime.query_state.query, expected, "{event:?}");
        }
        let actual = TextEditState::load(&gui.ctx, id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap()
            .as_sorted_char_range();
        assert_eq!(actual.start.0..actual.end.0, caret);
        if delayed.is_some() {
            let primary = M {
                command: true,
                ..gui_shortcut_modifiers(false)
            };
            gui.frame(&mut app, vec![key_event(egui::Key::Z, primary)], primary);
            assert_eq!(app.shell.runtime.query_state.query, "before");
        }
    }
}

#[test]
fn input_ownership_ime_tab_switch_keeps_text_on_the_source_tab() {
    use egui::{Event, ImeEvent, Key, Modifiers as M};
    let preedit = |s: &str| {
        Event::Ime(ImeEvent::Preedit {
            text: s.into(),
            active_range_chars: None,
        })
    };
    for (ime_event, expected) in [
        (Event::Ime(ImeEvent::Commit("蚊".into())), "item蚊"),
        (preedit("かな"), "item"),
    ] {
        let scope = test_settings_scope("ime-tab-input");
        let root = test_root("ime-tab-input");
        let mut app = scope.app(root.clone(), 50, "item".into());
        prepare(&mut app, &[root.join("item1.txt"), root.join("item2.txt")]);
        app.create_new_tab();
        app.shell.runtime.query_state.query = "other".into();
        app.switch_to_tab_index(0);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        gui.frame(&mut app, vec![preedit("か")], M::NONE);
        gui.frame(
            &mut app,
            vec![ime_event, key_event(Key::Tab, M::CTRL)],
            M::CTRL,
        );
        assert_eq!(app.shell.tabs.active_tab_index(), 1);
        assert_eq!(app.shell.runtime.query_state.query, "other");
        assert!(!app.shell.ui.ime_composition_active);
        gui.frame(&mut app, vec![Event::Text("!".into())], M::NONE);
        assert_eq!(app.shell.runtime.query_state.query, "other!");
        app.switch_to_tab_index(0);
        assert_eq!(app.shell.runtime.query_state.query, expected);
    }
}

fn settle_query(app: &mut FlistWalkerApp, paths: &[PathBuf]) {
    let response = SearchResponse {
        request_id: app.shell.search.pending_request_id().unwrap(),
        results: paths.iter().cloned().map(|p| (p, 0.0)).collect(),
        total_match_count: paths.len(),
        sort_mode: app.shell.runtime.result_sort_mode,
        sort_scope: app.shell.runtime.result_sort_scope,
        error: None,
    };
    assert!(crate::app::result_reducer::apply_active_search_response(
        app, response
    ));
}

#[test]
fn input_ownership_edit_cannot_accept_the_previous_row() {
    use egui::{Event, Key, Modifiers as M};
    for (accept, mods, edit) in [
        (Key::Enter, M::NONE, Event::Text("beta".into())),
        (Key::Enter, M::SHIFT, Event::Paste("beta".into())),
        (Key::J, M::CTRL, Event::Text("beta".into())),
        (Key::M, M::CTRL, Event::Text("beta".into())),
    ] {
        let scope = test_settings_scope("edit-before-accept");
        let root = test_root("edit-before-accept");
        let mut app = scope.app(root.clone(), 50, String::new());
        let paths = [root.join("alpha.txt"), root.join("beta.txt")];
        prepare(&mut app, &paths);
        app.shell.runtime.emacs_keybindings_enabled = true;
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let press = || vec![key_event(accept, mods), release_key(accept, mods)];
        let mut events = press();
        events.insert(0, edit);
        gui.frame(&mut app, events, mods);
        assert_eq!(app.shell.runtime.query_state.query, "beta");
        assert!(
            rx.try_recv().is_err(),
            "edit activated old row with {accept:?}"
        );
        assert!(app.shell.search.in_progress());
        gui.frame(&mut app, press(), mods);
        assert!(
            rx.try_recv().is_err(),
            "old row still visible during search"
        );
        settle_query(&mut app, &paths[1..]);
        gui.frame(&mut app, press(), mods);
        assert!(rx.try_recv().is_err(), "new row was not yet painted");
        gui.frame(&mut app, press(), mods);
        assert_eq!(rx.try_recv().unwrap().paths, paths[1..]);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn input_ownership_emacs_edit_before_accept_cannot_run_old_query() {
    use egui::{Key, Modifiers as M};
    fn check_edit(key: Key) {
        let scope = test_settings_scope("kill-before-enter");
        let root = test_root("kill-before-enter");
        let mut app = scope.app(root.clone(), 50, "alpha".into());
        prepare(&mut app, &[root.join("alpha")]);
        app.shell.runtime.emacs_keybindings_enabled = true;
        app.shell.runtime.ctrl_w_deletes_word_in_query = false;
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        gui.frame(&mut app, vec![key_event(Key::E, M::CTRL)], M::CTRL);
        gui.frame(
            &mut app,
            vec![key_event(key, M::CTRL), key_event(Key::Enter, M::NONE)],
            M::NONE,
        );
        assert_eq!(app.shell.runtime.query_state.query, "");
        assert!(rx.try_recv().is_err());
    }
    check_edit(Key::U);
    #[cfg(target_os = "macos")]
    check_edit(Key::W);
}

#[test]
fn input_ownership_clear_stale_error_restores_enter() {
    use egui::{Key, Modifiers as M};
    let scope = test_settings_scope("clear-search-error");
    let root = test_root("clear-search-error");
    let mut app = scope.app(root.clone(), 50, "[".into());
    let paths = [root.join("alpha")];
    prepare(&mut app, &paths);
    app.shell.runtime.query_state.search_error = Some(("[".into(), "Invalid regex".into()));
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.frame(&mut app, vec![key_event(Key::Escape, M::NONE)], M::NONE);
    gui.idle(&mut app);
    assert!(app.shell.runtime.query_state.query.is_empty());
    gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
    assert_eq!(rx.try_recv().unwrap().paths, paths);
}

#[test]
fn input_ownership_metadata_wait_and_disconnect_block_old_row() {
    use egui::{Key, Modifiers as M};
    let scope = test_settings_scope("sort-before-enter");
    let root = test_root("sort-before-enter");
    let mut app = scope.app(root.clone(), 50, String::new());
    let paths = [root.join("alpha")];
    prepare(&mut app, &paths);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let (request, requests) = mpsc::channel();
    let (response, responses) = mpsc::channel();
    app.shell.worker_bus.sort.tx = request;
    app.shell.worker_bus.sort.rx = responses;
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;
    app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    app.set_result_sort_scope(ResultSortScope::ShownResults);
    let id = requests.try_recv().unwrap().request_id;
    assert!(app.shell.worker_bus.sort.in_progress);
    assert_eq!(app.shell.worker_bus.sort.pending_total_match_count, None);
    let press = || {
        vec![
            key_event(Key::Enter, M::NONE),
            release_key(Key::Enter, M::NONE),
        ]
    };
    gui.frame(&mut app, press(), M::NONE);
    assert!(rx.try_recv().is_err(), "accepted pending row");
    drop(response);
    app.poll_sort_response();
    assert!(!app.shell.worker_bus.sort.in_progress);
    assert_eq!(app.sort_request_tab(id), None);
    gui.frame(&mut app, press(), M::NONE);
    assert!(rx.try_recv().is_err(), "accepted failed row");
    app.set_result_sort_mode(ResultSortMode::Score);
    gui.idle(&mut app);
    gui.frame(&mut app, press(), M::NONE);
    assert_eq!(rx.try_recv().unwrap().paths, paths);
}

#[test]
fn input_ownership_sort_disconnect_is_scoped_to_waiting_tabs() {
    let scope = test_settings_scope("background-sort-error");
    let root = test_root("background-sort-error");
    let mut app = scope.app(root.clone(), 50, String::new());
    prepare(&mut app, &[root.join("alpha")]);
    let (request, requests) = mpsc::channel();
    let (response, responses) = mpsc::channel();
    app.shell.worker_bus.sort.tx = request;
    app.shell.worker_bus.sort.rx = responses;
    app.shell.runtime.result_sort_scope = ResultSortScope::ShownResults;
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    let id = requests.try_recv().unwrap().request_id;
    app.create_new_tab();
    assert!(app.shell.tabs.get(0).unwrap().result_state.sort_in_progress);
    drop(response);
    app.poll_sort_response();
    let background = app.shell.tabs.get(0).unwrap();
    assert!(!background.result_state.sort_in_progress);
    assert!(background.query_state.sort_failed);
    assert!(!app.shell.runtime.query_state.sort_failed);
    assert_eq!(app.sort_request_tab(id), None);

    // An empty-query refresh can install Score rows while the tab stays hidden.
    let owner = background.id;
    let tab = app.shell.tabs.get_mut(0).unwrap();
    tab.result_state.result_sort_mode = ResultSortMode::Score;
    tab.index_state.pending_index_request_id = Some(77);
    tab.index_state.index_in_progress = true;
    app.shell.indexing.request_tabs.insert(77, owner);
    app.shell
        .indexing
        .latest_request_ids
        .lock()
        .unwrap()
        .insert(owner, 77);
    let (events, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    let path = root.join("new");
    events
        .send(IndexResponse::ReplaceAll {
            request_id: 77,
            entries: vec![IndexEntry {
                path: path.clone(),
                kind: EntryKind::file(),
                kind_known: true,
            }],
        })
        .unwrap();
    events
        .send(IndexResponse::Finished {
            request_id: 77,
            source: IndexSource::Walker,
        })
        .unwrap();
    super::tab_background_responses::poll_background_index_until(
        &mut app,
        "replacement after sort failure",
        |app| {
            let tab = app.shell.tabs.get(0).unwrap();
            tab.index_state.pending_index_request_id.is_none()
                && tab.index_state.pending_index_finish.is_none()
        },
    );
    app.switch_to_tab_index(0);
    assert!(!app.shell.runtime.query_state.sort_failed);
    let (tx, actions) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.frame(
        &mut app,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert_eq!(actions.try_recv().unwrap().paths, [path]);
}

#[test]
fn input_ownership_held_accept_requires_a_new_press() {
    use egui::{Key, Modifiers as M};
    for (key, mods) in [
        (Key::Enter, M::NONE),
        (Key::Enter, M::SHIFT),
        (Key::J, M::CTRL),
        (Key::M, M::CTRL),
    ] {
        let scope = test_settings_scope("repeat-accept");
        let root = test_root("repeat-accept");
        let mut app = scope.app(root.clone(), 50, String::new());
        prepare(&mut app, &[root.join("alpha")]);
        app.shell.runtime.emacs_keybindings_enabled = true;
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.frame(&mut app, vec![key_event(key, mods)], mods);
        assert_eq!(rx.try_recv().unwrap().open_parent_for_files, mods.shift);
        gui.frame(&mut app, vec![key_event(key, mods)], mods);
        assert!(rx.try_recv().is_err(), "repeat activated {key:?}");
        gui.frame(
            &mut app,
            vec![release_key(key, mods), key_event(key, mods)],
            mods,
        );
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn input_ownership_accept_uses_pins_at_the_time_of_the_key() {
    use egui::{Key, Modifiers as M};
    for (accept, modifiers, reveal) in [
        (Key::Enter, M::NONE, false),
        (Key::Enter, M::SHIFT, true),
        (Key::J, M::CTRL, false),
        (Key::M, M::CTRL, false),
    ] {
        for (after, mods) in [
            (Key::Tab, M::NONE),
            (Key::Escape, M::NONE),
            (Key::I, M::CTRL),
            (Key::G, M::CTRL),
        ] {
            for split in [true, false] {
                let scope = test_settings_scope("ordered-confirm");
                let root = test_root("ordered-confirm");
                let mut app = scope.app(root.clone(), 50, String::new());
                app.shell.runtime.emacs_keybindings_enabled = true;
                let paths = [root.join("alpha.txt"), root.join("beta.txt")];
                prepare(&mut app, &paths);
                let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
                app.shell.worker_bus.action.tx = tx;
                let mut gui = Gui::default();
                gui.idle(&mut app);
                for key in [Key::ArrowDown, Key::Tab, Key::ArrowUp] {
                    gui.frame(
                        &mut app,
                        vec![key_event(key, M::NONE), release_key(key, M::NONE)],
                        M::NONE,
                    );
                }
                assert_eq!(app.shell.runtime.current_row, Some(0));
                assert!(app.shell.runtime.pinned_paths.contains(&paths[1]));
                let mut events = vec![key_event(accept, modifiers)];
                if split {
                    gui.frame(&mut app, std::mem::take(&mut events), modifiers);
                }
                events.push(key_event(after, mods));
                gui.frame(&mut app, events, mods);
                let req = rx.try_recv().unwrap();
                assert_eq!(
                    req.paths,
                    vec![paths[1].clone()],
                    "{accept:?} then {after:?}, split={split}"
                );
                assert_eq!(req.open_parent_for_files, reveal);
                assert!(rx.try_recv().is_err());
                assert_eq!(
                    app.shell.runtime.pinned_paths.len(),
                    if matches!(after, Key::Tab | Key::I) {
                        2
                    } else {
                        0
                    }
                );
            }
        }
    }
}

#[test]
fn input_ownership_pending_batch_is_not_reported_as_launched() {
    let scope = test_settings_scope("queued-selection");
    let root = test_root("queued-selection");
    let mut app = scope.app(root.clone(), 50, String::new());
    let paths = [root.join("alpha.txt"), root.join("beta.txt")];
    prepare(&mut app, &paths);
    app.shell.runtime.pinned_paths.extend(paths);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    for reveal in [false, true] {
        app.execute_selected_for_activation(reveal);
        assert!(app.shell.runtime.notice.contains("queued 2"));
        assert_eq!(rx.try_recv().unwrap().paths.len(), 2);
    }
}

#[test]
fn input_ownership_history_open_blocks_later_result_commands() {
    use egui::{Key, Modifiers as M};
    for split in [false, true] {
        for suffix in [
            vec![Key::Enter],
            vec![Key::Tab, Key::Enter],
            vec![Key::Escape],
            vec![],
        ] {
            let scope = test_settings_scope("history-open-order");
            let root = test_root("history-open-order");
            let mut app = scope.app(root.clone(), 50, "item".into());
            app.shell.runtime.emacs_keybindings_enabled = true;
            let paths = [root.join("item-a.txt"), root.join("item-b.txt")];
            prepare(&mut app, &paths);
            app.mark_query_edited();
            commit_query_history_for_test(&mut app);
            app.shell.runtime.pinned_paths.insert(paths[1].clone());
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            let mut events = Vec::new();
            if suffix.is_empty() {
                events.push(key_event(Key::Enter, M::NONE));
            }
            events.push(key_event(Key::R, M::CTRL));
            if split {
                gui.frame(&mut app, std::mem::take(&mut events), M::CTRL);
            }
            events.extend(suffix.iter().map(|k| key_event(*k, M::NONE)));
            gui.frame(&mut app, events, M::NONE);
            if suffix.is_empty() {
                assert_eq!(rx.try_recv().unwrap().paths, vec![paths[1].clone()]);
            }
            assert!(rx.try_recv().is_err(), "{suffix:?} split={split}");
            assert_eq!(app.shell.runtime.pinned_paths.len(), 1);
            assert!(app.shell.runtime.pinned_paths.contains(&paths[1]));
            assert_eq!(app.shell.runtime.query_state.query, "item");
            assert_eq!(
                app.shell.runtime.query_state.is_history_search_active(),
                suffix.is_empty()
            );
            if suffix.last() == Some(&Key::Enter) {
                gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
                assert!(
                    rx.try_recv().is_err(),
                    "held history Enter should not activate a result"
                );
                gui.frame(
                    &mut app,
                    vec![
                        release_key(Key::Enter, M::NONE),
                        key_event(Key::Enter, M::NONE),
                    ],
                    M::NONE,
                );
                assert_eq!(rx.try_recv().unwrap().paths, vec![paths[1].clone()]);
            }
        }
    }
}

#[test]
fn input_ownership_history_open_confines_page_movement_and_copy() {
    use egui::{Event, Key, Modifiers as M};
    let copy = gui_shortcut_modifiers(true);
    for split in [false, true] {
        for (event, mods) in [
            (key_event(Key::End, M::NONE), M::NONE),
            (key_event(Key::PageDown, M::NONE), M::NONE),
            (key_event(Key::C, copy), copy),
            (Event::Copy, copy),
        ] {
            let scope = test_settings_scope("history-navigation");
            let root = test_root("history-navigation");
            let mut app = scope.app(root.clone(), 50, String::new());
            app.shell.runtime.emacs_keybindings_enabled = true;
            let paths = [root.join("alpha"), root.join("beta")];
            prepare(&mut app, &paths);
            app.shell.runtime.pinned_paths.insert(paths[1].clone());
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
            let mut events = vec![key_event(Key::R, M::CTRL)];
            if split {
                gui.frame(&mut app, std::mem::take(&mut events), M::CTRL);
            }
            events.push(event);
            let output = gui.frame(&mut app, events, mods);
            assert!(app.shell.runtime.query_state.is_history_search_active());
            assert!(copied(output).is_empty());
            assert_eq!(app.shell.runtime.current_row, Some(0));
        }
    }
}

#[test]
fn input_ownership_page_movement_precedes_activation_and_pin() {
    use egui::{Key::*, Modifiers as M};
    for (movement, mods, from) in [
        (PageDown, M::NONE, 0),
        (End, M::NONE, 0),
        (PageUp, M::NONE, 1),
        (Home, M::NONE, 1),
        (V, M::CTRL, 0),
        (V, M::ALT, 1),
        (V, M::NONE, 0),
    ] {
        for command in [Enter, Tab] {
            let scope = test_settings_scope("page-before-accept");
            let root = test_root("page-before-accept");
            let mut app = scope.app(root.clone(), 50, String::new());
            let paths = [root.join("a.txt"), root.join("b.txt")];
            prepare(&mut app, &paths);
            app.set_current_row(Some(from));
            app.shell.runtime.emacs_keybindings_enabled = true;
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
            gui.frame(
                &mut app,
                vec![
                    if movement == V && mods == M::NONE {
                        egui::Event::Paste("fixture".into())
                    } else {
                        key_event(movement, mods)
                    },
                    release_key(movement, mods),
                    key_event(command, M::NONE),
                    release_key(command, M::NONE),
                ],
                M::NONE,
            );
            assert_eq!(
                app.shell.runtime.current_row,
                Some(1 - from),
                "{movement:?} {mods:?} {command:?}"
            );
            assert!(
                rx.try_recv().is_err(),
                "old row activated after {movement:?}"
            );
            if command == Tab {
                assert!(app.shell.runtime.pinned_paths.contains(&paths[1 - from]));
            } else {
                gui.frame(&mut app, vec![key_event(Enter, M::NONE)], M::NONE);
                assert_eq!(rx.try_recv().unwrap().paths, [paths[1 - from].clone()]);
            }
        }
    }
}

#[test]
fn input_ownership_edit_before_tab_switch_stays_in_source() {
    use egui::{Event, Key, Modifiers as M};
    for (edit, expected) in [
        (Event::Text("X".into()), "itemX"),
        (Event::Paste("X".into()), "itemX"),
        (key_event(Key::Backspace, M::NONE), "ite"),
    ] {
        for (first, both) in [(true, false), (false, false), (true, true)] {
            let scope = test_settings_scope("edit-before-tab");
            let root = test_root("edit-before-tab");
            let mut app = scope.app(root.clone(), 50, "item".into());
            prepare(&mut app, &[root.join("item1")]);
            app.create_new_tab();
            app.shell.runtime.query_state.query = "other".into();
            app.switch_to_tab_index(0);
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
            let switch = key_event(Key::Tab, M::CTRL);
            let events = if both {
                vec![edit.clone(), switch, Event::Text("Y".into())]
            } else if first {
                vec![edit.clone(), switch]
            } else {
                vec![switch, edit.clone()]
            };
            gui.frame(&mut app, events, M::CTRL);
            assert_eq!(app.shell.tabs.active_tab_index(), 1);
            if both {
                gui.idle(&mut app);
            }
            let dest = if both {
                "otherY"
            } else if first {
                "other"
            } else if expected == "ite" {
                "othe"
            } else {
                "otherX"
            };
            assert_eq!(app.shell.runtime.query_state.query, dest);
            app.switch_to_tab_index(0);
            assert_eq!(
                app.shell.runtime.query_state.query,
                if first { expected } else { "item" }
            );
        }
    }
}

#[test]
fn input_ownership_copy_uses_pins_and_row_at_shortcut() {
    use egui::{Event, Key, Modifiers as M};
    for event in [Key::ArrowDown, Key::Escape, Key::Tab] {
        let scope = test_settings_scope("copy-then-move");
        let root = test_root("copy-then-move");
        let mut app = scope.app(root.clone(), 50, String::new());
        let a = root.join("a.txt");
        prepare(&mut app, &[a.clone(), root.join("b.txt")]);
        let expected = if event == Key::ArrowDown {
            a
        } else {
            let hidden = root.join("hidden.txt");
            app.shell.runtime.pinned_paths.insert(hidden.clone());
            hidden
        };
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.idle(&mut app);
        let events = vec![
            key_event(Key::C, gui_shortcut_modifiers(true)),
            Event::Copy,
            key_event(event, M::NONE),
        ];
        assert_eq!(
            copied(gui.frame(&mut app, events, M::NONE)),
            vec![normalize_path_for_display(&expected)]
        );
        match event {
            Key::ArrowDown => assert_eq!(app.shell.runtime.current_row, Some(1)),
            Key::Escape => assert!(app.shell.runtime.pinned_paths.is_empty()),
            _ => assert_eq!(app.shell.runtime.pinned_paths.len(), 2),
        }
    }
}

#[test]
fn input_ownership_update_details_copy_is_confined_to_the_modal() {
    use egui::{Event, Modifiers as M};
    for failure in ["install", "previous", "check"] {
        let scope = test_settings_scope("copy-update-detail");
        let root = test_root("copy-update-detail");
        let mut app = scope.app(root.clone(), 50, "private-query".into());
        prepare(&mut app, &[root.join("private-path")]);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let details = "fixture-12345-message";
        if failure == "check" {
            app.shell.features.update.state.check_failure =
                Some(crate::app::state::UpdateCheckFailureState {
                    error: details.into(),
                    suppress_future_errors: false,
                });
        } else if failure == "previous" {
            app.shell.features.update.state.previous_update_failure = Some(details.into());
        } else {
            app.shell.features.update.state.install_failure =
                Some(crate::app::state::UpdateInstallFailureState {
                    candidate: None,
                    error: details.into(),
                });
        }
        gui.idle(&mut app);
        gui.idle(&mut app);
        let primary = gui_shortcut_modifiers(false);
        let out = gui.frame(&mut app, vec![Event::Copy], primary);
        assert!(copied(out.clone()).is_empty());
        let rect = text_rect(&out, |t| t == details);
        let a = rect.left_center() + egui::vec2(1., 0.);
        let b = rect.right_center() - egui::vec2(1., 0.);
        let hit = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        for e in [
            Event::PointerMoved(a),
            hit(a, true),
            Event::PointerMoved(b),
            hit(b, false),
        ] {
            gui.frame(&mut app, vec![e], M::NONE);
        }
        assert_eq!(
            copied(gui.frame(&mut app, vec![Event::Copy], primary)),
            vec![details.to_string()]
        );
        assert_eq!(app.shell.runtime.query_state.query, "private-query");
    }
}

#[test]
fn input_ownership_ambiguous_paste_cannot_target_old_row() {
    use egui::{Event, Key, Modifiers as M};
    for command in [Key::Enter, Key::Tab] {
        let settings = test_settings_scope("ambiguous-paste");
        let root = test_root("ambiguous-paste");
        let mut app = settings.app(root.clone(), 50, String::new());
        prepare(&mut app, &[root.join("one"), root.join("two")]);
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        app.shell.runtime.emacs_keybindings_enabled = true;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.surrender_focus(app.shell.ui.query_input_id));
        gui.frame(
            &mut app,
            vec![Event::Paste("fixture".into()), key_event(command, M::NONE)],
            M::NONE,
        );
        assert!(rx.try_recv().is_err());
        assert!(app.shell.runtime.pinned_paths.is_empty());
        gui.frame(&mut app, vec![release_key(Key::V, M::NONE)], M::NONE);
        assert!(rx.try_recv().is_err());
    }
}
#[test]
fn input_ownership_pointer_release_precedes_enter() {
    use egui::{Event, Key, Modifiers as M};
    for kind in [
        "select",
        "pin",
        "clear",
        "unpin",
        "click-enter-first",
        "clear-enter-first",
    ] {
        for split in [false, true] {
            let scope = test_settings_scope("probe-one");
            let root = test_root("probe-one");
            let mut app = scope.app(root.clone(), 50, String::new());
            let paths = [root.join("alpha.txt"), root.join("beta.txt")];
            prepare(&mut app, &paths);
            if kind.starts_with("clear") || kind == "unpin" {
                app.shell.runtime.pinned_paths.insert(paths[1].clone());
            }
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            let output = gui.idle(&mut app);
            let pos = if kind.starts_with("clear") {
                text_rect(&output, |t| t == "Clear Selected")
            } else {
                text_rect(&output, |t| t.ends_with("beta.txt"))
            }
            .center();
            let modifiers = if kind.ends_with("pin") {
                M {
                    command: true,
                    ..gui_shortcut_modifiers(false)
                }
            } else {
                M::NONE
            };
            let click = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            };
            gui.frame(
                &mut app,
                vec![Event::PointerMoved(pos), click(true)],
                modifiers,
            );
            let mut events = vec![click(false), key_event(Key::Enter, M::NONE)];
            if kind.ends_with("first") {
                events.reverse();
            }
            if split {
                gui.frame(&mut app, vec![events.remove(0)], M::NONE);
            }
            gui.frame(&mut app, events, M::NONE);
            gui.idle(&mut app);
            let expected = if kind.ends_with("first") {
                Some(usize::from(kind.starts_with("clear")))
            } else if !split {
                None
            } else {
                match kind {
                    "pin" => Some(1),
                    "clear" => Some(0),
                    _ => None,
                }
            };
            assert_eq!(
                rx.try_recv().ok().map(|a| a.paths),
                expected.map(|i| vec![paths[i].clone()]),
                "{kind} split={split}"
            );
            assert!(rx.try_recv().is_err());
        }
    }
}

#[test]
fn input_ownership_multiple_tab_switches() {
    use egui::{Event, Key, Modifiers as M};
    for buttons in ["TWT", "TTH", "XTYTZ", "XTYUZ", "TYTZ"] {
        for split in [false, true] {
            let scope = test_settings_scope("repeated-tab");
            let root = test_root("repeated-tab");
            let mut app = scope.app(root.clone(), 50, "aa".into());
            let paths = [root.join("aaa.txt"), root.join("aab.txt")];
            prepare(&mut app, &paths);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            for c in ["bb", "cc"] {
                app.create_new_tab();
                app.shell.runtime.query_state.query = c.into();
                prepare(&mut app, &paths);
            }
            app.switch_to_tab_index(0);
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
            app.shell.runtime.emacs_keybindings_enabled = true;
            app.shell.runtime.ctrl_w_deletes_word_in_query = true;
            let mut events = vec![];
            for c in buttons.chars() {
                let key = match c {
                    'T' => Some((Key::Tab, M::CTRL)),
                    'U' => Some((Key::Tab, M::CTRL | M::SHIFT)),
                    'W' => Some((Key::W, M::CTRL)),
                    'H' => Some((Key::Backspace, M::NONE)),
                    _ => None,
                };
                if let Some((k, m)) = key {
                    events.push(key_event(k, m));
                    events.push(release_key(k, m));
                } else {
                    events.push(Event::Text(c.to_string()));
                }
                if split {
                    gui.frame(&mut app, std::mem::take(&mut events), M::NONE);
                }
            }
            gui.frame(&mut app, events, M::NONE);
            gui.idle(&mut app);
            gui.idle(&mut app);
            let dest = app.shell.tabs.active_tab_index();
            let q = (0..3)
                .map(|i| {
                    app.switch_to_tab_index(i);
                    app.shell.runtime.query_state.query.clone()
                })
                .collect::<Vec<_>>();
            let (tab, expected) = match buttons {
                "TWT" => (2, ["aa", "", "cc"]),
                "TTH" => (2, ["aa", "bb", "c"]),
                "XTYTZ" => (2, ["aaX", "bbY", "ccZ"]),
                "XTYUZ" => (0, ["aaXZ", "bbY", "cc"]),
                _ => (2, ["aa", "bbY", "ccZ"]),
            };
            assert_eq!(dest, tab, "{buttons} split={split}");
            assert_eq!(q, expected, "{buttons} split={split}");
            assert!(rx.try_recv().is_err());
        }
    }
}
#[test]
fn input_ownership_toolbar_checks_pinned_targets() {
    use egui::{Event, Key, Modifiers as M};
    for kind in [
        "press-toggle",
        "same",
        "toggle",
        "twotoggle",
        "clear",
        "move",
        "togglemove",
    ] {
        let scope = test_settings_scope("toolbar-pin");
        let root = test_root("toolbar-pin");
        let mut app = scope.app(root.clone(), 50, String::new());
        let paths = [root.join("alpha.txt"), root.join("beta.txt")];
        prepare(&mut app, &paths);
        app.shell.runtime.pinned_paths.insert(paths[1].clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        let pos = text_rect(&output, |t| t == "Open selected (1)").center();
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        gui.frame(
            &mut app,
            if kind == "press-toggle" {
                vec![
                    Event::PointerMoved(pos),
                    click(true),
                    key_event(Key::Tab, M::NONE),
                    release_key(Key::Tab, M::NONE),
                ]
            } else {
                vec![Event::PointerMoved(pos), click(true)]
            },
            M::NONE,
        );
        let keys = match kind {
            "press-toggle" | "same" => vec![],
            "toggle" => vec![Key::Tab],
            "twotoggle" => vec![Key::Tab, Key::ArrowDown, Key::Tab],
            "clear" => vec![Key::Escape],
            "move" => vec![Key::ArrowDown],
            _ => vec![Key::Tab, Key::ArrowDown],
        };
        for key in keys {
            gui.frame(
                &mut app,
                vec![key_event(key, M::NONE), release_key(key, M::NONE)],
                M::NONE,
            );
        }
        gui.idle(&mut app);
        gui.frame(&mut app, vec![click(false)], M::NONE);
        gui.idle(&mut app);
        let expected = matches!(kind, "same" | "move").then(|| vec![paths[1].clone()]);
        assert_eq!(rx.try_recv().ok().map(|x| x.paths), expected, "{kind}");
    }
}

#[test]
fn input_ownership_deferred_tab_cannot_retarget_open() {
    use egui::{Event, Key, Modifiers as M};
    for deferred in [true, false] {
        let scope = test_settings_scope("deferred-open");
        let root = test_root("deferred-open");
        let mut app = scope.app(root.clone(), 50, String::new());
        let paths = [root.join("alpha"), root.join("beta")];
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        for (i, path) in paths.iter().enumerate() {
            if i > 0 {
                app.create_new_tab();
            }
            prepare(&mut app, &paths);
            app.shell.runtime.pinned_paths.clear();
            app.shell.runtime.pinned_paths.insert(path.clone());
        }
        app.switch_to_tab_index(0);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let output = gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let pos = text_rect(&output, |s| s == "Open selected (1)").center();
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        if !deferred {
            gui.frame(
                &mut app,
                vec![
                    Event::PointerMoved(pos),
                    click(true),
                    key_event(Key::Tab, M::CTRL),
                    release_key(Key::Tab, M::CTRL),
                ],
                M::NONE,
            );
            gui.frame(&mut app, vec![click(false)], M::NONE);
        } else {
            gui.frame(
                &mut app,
                vec![
                    Event::Text("a".into()),
                    key_event(Key::Tab, M::CTRL),
                    release_key(Key::Tab, M::CTRL),
                    Event::PointerMoved(pos),
                    click(true),
                    click(false),
                ],
                M::NONE,
            );
        }
        gui.idle(&mut app);
        assert_eq!(app.shell.tabs.active_tab_index(), 1);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn input_ownership_close_shortcut_is_not_lost_to_cycle() {
    use egui::{Key, Modifiers as M};
    let scope = test_settings_scope("close-cycle");
    let root = test_root("close-cycle");
    let mut app = scope.app(root, 50, String::new());
    app.shell.runtime.ctrl_w_deletes_word_in_query = false;
    app.create_new_tab();
    assert_eq!(app.shell.tabs.len(), 2);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.frame(
        &mut app,
        vec![
            key_event(Key::W, gui_shortcut_modifiers(false)),
            key_event(Key::Tab, M::CTRL),
        ],
        M::NONE,
    );
    assert_eq!(app.shell.tabs.len(), 1);
}

#[test]
fn input_ownership_extra_modifiers_never_launch_pins() {
    use egui::{Key, Modifiers as M};
    for (key, modifiers) in [
        (Key::Enter, M::ALT),
        (Key::Enter, M::ALT | M::SHIFT),
        (Key::J, M::CTRL | M::SHIFT),
        (Key::M, M::CTRL | M::ALT),
        (Key::J, M::MAC_CMD | M::CTRL | M::COMMAND),
    ] {
        let scope = test_settings_scope("modified-accept");
        let root = test_root("modified-accept");
        let mut app = scope.app(root.clone(), 50, String::new());
        let paths = [
            root.join("alpha.txt"),
            root.join("beta.txt"),
            root.join("gamma.txt"),
        ];
        prepare(&mut app, &paths);
        app.shell.runtime.emacs_keybindings_enabled = true;
        app.shell.runtime.pinned_paths.insert(paths[1].clone());
        app.shell.runtime.pinned_paths.insert(paths[2].clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.idle(&mut app);
        gui.frame(
            &mut app,
            vec![key_event(key, modifiers), release_key(key, modifiers)],
            modifiers,
        );

        assert!(rx.try_recv().is_err(), "{key:?} {modifiers:?}");
    }
}

#[test]
fn input_ownership_update_prompt_blocks_result_keys() {
    use egui::{Key, Modifiers as M};
    for failure in [false, true] {
        for key in [Key::Escape, Key::Enter] {
            let scope = test_settings_scope("prompt-guard");
            let root = test_root("prompt-guard");
            let mut app = scope.app(root.clone(), 50, "preserved".into());
            let paths = [root.join("alpha"), root.join("beta")];
            prepare(&mut app, &paths);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            for path in &paths {
                app.shell.runtime.pinned_paths.insert(path.clone());
            }
            let mut gui = Gui::default();
            gui.idle(&mut app);
            if failure {
                app.shell.features.update.state.check_failure =
                    Some(crate::app::state::UpdateCheckFailureState {
                        error: "not reachable".into(),
                        suppress_future_errors: false,
                    });
            } else {
                app.shell.features.update.state.prompt = Some(UpdatePromptState {
                    candidate: UpdateCandidate {
                        current_version: "1".into(),
                        target_version: "2".into(),
                        release_url: "https://example.invalid/".into(),
                        support: UpdateSupport::ManualOnly {
                            message: "manual test".into(),
                        },
                        auto_assets: None,
                    },
                    skip_until_next_version: false,
                    install_started: false,
                });
            }
            gui.idle(&mut app);
            let view = gui.idle(&mut app);
            assert!(maybe_text_rect(&view, |s| s
                == if failure {
                    "Update Check Failed"
                } else {
                    "Update Available"
                })
            .is_some());
            gui.frame(
                &mut app,
                vec![key_event(key, M::NONE), release_key(key, M::NONE)],
                M::NONE,
            );

            assert!(rx.try_recv().is_err());
            assert_eq!(app.shell.runtime.query_state.query, "preserved");
            assert_eq!(app.shell.runtime.pinned_paths.len(), 2);
            assert_eq!(
                app.shell.features.update.state.prompt.is_some(),
                !failure && key == Key::Enter
            );
        }
    }
}

#[test]
fn input_ownership_mixed_tab_commands_follow_event_order() {
    use egui::{Event, Key, Modifiers as M};
    let primary = gui_shortcut_modifiers(false) | M::COMMAND;
    for seq in [
        "TC", "CT", "TNX", "TCR", "T2", "2T", "T3X", "3TX", "XTX2X", "XT3X", "XCX", "TTX", "TXTX",
    ] {
        let mut expected = None;
        for split in [true, false] {
            let scope = test_settings_scope("mixed-tabs");
            let root = test_root("mixed-tabs");
            let mut app = scope.app(root.clone(), 50, "aa".into());
            let paths = [root.join("aaa.txt"), root.join("bbb.txt")];
            prepare(&mut app, &paths);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            for c in ["bb", "cc"] {
                app.create_new_tab();
                app.shell.runtime.query_state.query = c.into();
                prepare(&mut app, &paths);
            }
            app.switch_to_tab_index(0);
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
            app.shell.runtime.emacs_keybindings_enabled = true;
            app.shell.runtime.ctrl_w_deletes_word_in_query = false;
            let mut events = vec![];
            for c in seq.chars() {
                let chord = match c {
                    'T' => Some((Key::Tab, M::CTRL)),
                    'C' => Some((Key::W, primary)),
                    'N' => Some((Key::T, primary)),
                    'R' => Some((Key::T, primary | M::SHIFT)),
                    '2' => Some((Key::Num2, primary)),
                    '3' => Some((Key::Num3, primary)),
                    _ => None,
                };
                if let Some((k, m)) = chord {
                    events.push(key_event(k, m));
                    events.push(release_key(k, m));
                } else {
                    events.push(Event::Text(c.to_string()));
                }
                if split {
                    gui.frame(&mut app, std::mem::take(&mut events), M::NONE);
                }
            }
            gui.frame(&mut app, events, M::NONE);
            gui.idle(&mut app);
            gui.idle(&mut app);
            let dest = app.shell.tabs.active_tab_index();
            let queries = (0..app.shell.tabs.len())
                .map(|i| {
                    app.switch_to_tab_index(i);
                    app.shell.runtime.query_state.query.clone()
                })
                .collect::<Vec<_>>();

            assert!(rx.try_recv().is_err());
            if split {
                expected = Some((dest, queries));
            } else {
                assert_eq!(Some((dest, queries)), expected, "{seq}");
            }
        }
    }
}
#[test]
fn input_ownership_picker_commits_filter_before_accept() {
    use super::preset_picker::preset;
    use egui::{Event, ImeEvent, Key, Modifiers as M};
    for (seq, want) in [
        ("PE", "ext:b"),
        ("CE", "ext:b"),
        ("IYE", "ext:c"),
        ("IEFY", "ext:c"),
        ("IEFZ", "ext:a"),
    ] {
        let scope = test_settings_scope("picker-accept");
        let root = test_root("picker-accept");
        let mut app = scope.app(root.clone(), 50, "before".into());
        prepare(&mut app, &[root.join("a.txt"), root.join("b.txt")]);
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        for (name, query) in [
            ("Alpha", "ext:a"),
            ("Beta", "ext:b"),
            ("蚊", "ext:c"),
            ("かに", "ext:d"),
        ] {
            app.shell
                .features
                .presets
                .catalog
                .save_preset(preset(name, &root, query))
                .unwrap();
        }
        app.shell.features.presets.picker.open = true;
        app.shell.features.presets.picker.focus_requested = true;
        app.refresh_preset_picker_matches();
        let mut gui = Gui::default();
        gui.idle(&mut app);
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(egui::Id::new(FlistWalkerApp::PRESET_PICKER_QUERY_ID)));
        gui.idle(&mut app);
        let mut events = vec![];
        for c in seq.chars() {
            match c {
                'P' => events.push(Event::Paste("Beta".into())),
                'I' => events.push(Event::Ime(ImeEvent::Preedit {
                    text: "か".into(),
                    active_range_chars: None,
                })),
                'Z' => events.push(Event::Ime(ImeEvent::Preedit {
                    text: String::new(),
                    active_range_chars: None,
                })),
                'Y' => events.push(Event::Ime(ImeEvent::Commit("蚊".into()))),
                'C' => events.push(Event::Text("Beta".into())),
                'E' => events.extend([
                    key_event(Key::Enter, M::NONE),
                    release_key(Key::Enter, M::NONE),
                ]),
                _ => (),
            }
            if matches!(c, 'I' | 'F') {
                gui.frame(&mut app, std::mem::take(&mut events), M::NONE);
            }
        }
        gui.frame(&mut app, events, M::NONE);
        gui.idle(&mut app);
        gui.idle(&mut app);

        if seq.starts_with('I') {
            assert!(app.shell.features.presets.picker.open);
            assert_eq!(app.shell.runtime.query_state.query, "before");
            assert_eq!(
                app.shell.features.presets.picker.query,
                if seq.ends_with('Z') { "" } else { "蚊" }
            );
            gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
        }
        assert_eq!(app.shell.runtime.query_state.query, want, "{seq}");
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn update_recovery_warns_against_replacing_unverified_binary() {
    let scope = test_settings_scope("signature-warning");
    let mut app = scope.app(test_root("signature-warning"), 50, String::new());
    app.shell.features.update.state.install_failure =
        Some(crate::app::state::UpdateInstallFailureState {
            candidate: None,
            error: "Signature verification failed".into(),
        });
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let frame = gui.idle(&mut app);
    assert!(maybe_text_rect(&frame, |s| s.contains("Do not replace the executable")).is_some());
}

fn show_update_choice(app: &mut FlistWalkerApp) {
    app.shell.features.update.state.prompt = Some(UpdatePromptState {
        candidate: super::update_commands::test_update_candidate("2.0.0"),
        install_started: false,
        skip_until_next_version: false,
    });
}

#[test]
fn input_ownership_focused_launch_button_rejects_modified_enter() {
    check_focused_launch(false, false);
    check_focused_launch(false, true);
}

#[test]
fn input_ownership_update_choice_owns_first_frame() {
    check_focused_launch(true, false);
}

fn check_focused_launch(prompt: bool, select_current_tab: bool) {
    use egui::{Event, Key, Modifiers as M};
    let scope = test_settings_scope("focused-launch");
    let root = test_root("focused-launch");
    let mut app = scope.app(root.clone(), 50, String::new());
    let paths = [root.join("alpha"), root.join("beta")];
    prepare(&mut app, &paths);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    app.shell.runtime.pinned_paths.insert(paths[0].clone());
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let view = gui.idle(&mut app);
    let pos = text_rect(&view, |s| s == "Open selected (1)").center();
    gui.frame(&mut app, vec![Event::PointerMoved(pos)], M::NONE);
    let button = gui
        .ctx
        .interaction_snapshot(|i| *i.hovered.iter().next().unwrap());
    assert!(gui.ctx.read_response(button).unwrap().rect.contains(pos));
    gui.ctx.memory_mut(|m| m.request_focus(button));
    if prompt {
        show_update_choice(&mut app);
    }
    let mods = if prompt { M::NONE } else { M::ALT };
    let mut keys = vec![];
    if select_current_tab {
        keys.push(key_event(Key::Num1, gui_shortcut_modifiers(false)));
    }
    keys.extend([key_event(Key::Enter, mods), release_key(Key::Enter, mods)]);
    gui.frame(&mut app, keys, mods);
    assert!(rx.try_recv().is_err(), "focused button launched");
    if prompt {
        assert!(
            !app.shell
                .features
                .update
                .state
                .prompt
                .as_ref()
                .unwrap()
                .install_started
        );
    }
}

#[test]
fn input_ownership_update_cancel_requires_release() {
    use egui::{Key, Modifiers as M};
    for (key, mods) in [(Key::Escape, M::NONE), (Key::G, M::CTRL)] {
        let scope = test_settings_scope("update-cancel");
        let mut app = scope.app(test_root("update-cancel"), 50, "keep".into());
        app.shell.runtime.emacs_keybindings_enabled = true;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        show_update_choice(&mut app);
        gui.idle(&mut app);
        gui.frame(&mut app, vec![key_event(key, mods)], mods);
        assert!(app.shell.features.update.state.prompt.is_none());
        gui.frame(&mut app, vec![key_event(key, mods)], mods);
        assert_eq!(app.shell.runtime.query_state.query, "keep");
        gui.frame(
            &mut app,
            vec![release_key(key, mods), key_event(key, mods)],
            mods,
        );
        assert_eq!(app.shell.runtime.query_state.query, "");
    }
}

#[test]
fn toolbar_waits_for_search_unless_pinned() {
    use egui::{Event, Key, Modifiers as M};
    for pinned in [false, true] {
        let scope = test_settings_scope("input-owner");
        let root = test_root("input-owner");
        let mut app = scope.app(root.clone(), 50, "".into());
        let paths = [root.join("alpha.txt"), root.join("beta.txt")];
        prepare(&mut app, &paths);
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        if pinned {
            app.shell.runtime.pinned_paths.insert(paths[0].clone());
        }
        gui.idle(&mut app);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let output = gui.frame(&mut app, vec![Event::Text("beta".into())], M::NONE);
        assert!(app.shell.search.in_progress());
        let p = text_rect(&output, |t| {
            t == "Open / Execute" || t == "Open selected (1)"
        })
        .center();
        gui.click(&mut app, p, M::NONE);
        assert_eq!(
            rx.try_recv().ok().map(|r| r.paths),
            pinned.then(|| vec![paths[0].clone()])
        );
    }
}

#[test]
fn history_and_help_own_same_frame_paste() {
    use egui::{Event, Key, Modifiers as M};
    for k in [Key::Enter, Key::F1] {
        for split in [true, false] {
            let scope = test_settings_scope("input-owner");
            let root = test_root("input-owner");
            let mut app = scope.app(root.clone(), 50, "item".into());
            app.shell.runtime.emacs_keybindings_enabled = true;
            let paths = [root.join("item-a.txt"), root.join("item-b.txt")];
            prepare(&mut app, &paths);
            app.shell
                .runtime
                .query_state
                .query_history
                .push_back("beta".into());
            app.shell
                .runtime
                .query_state
                .query_history
                .push_back("alpha".into());
            let (tx, _rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
            if k != Key::F1 {
                gui.frame(
                    &mut app,
                    vec![key_event(Key::R, M::CTRL), release_key(Key::R, M::CTRL)],
                    M::NONE,
                );
                gui.idle(&mut app);
            }
            let mut ev = vec![Event::Paste("bet".into())];
            if k == Key::F1 {
                if split {
                    gui.frame(
                        &mut app,
                        vec![key_event(k, M::NONE), release_key(k, M::NONE)],
                        M::NONE,
                    );
                    gui.idle(&mut app);
                } else {
                    ev.insert(0, key_event(k, M::NONE));
                }
            }
            if split {
                gui.frame(&mut app, std::mem::take(&mut ev), M::NONE);
            }
            if k != Key::F1 {
                ev.push(key_event(k, M::NONE));
            }
            gui.frame(&mut app, ev, M::NONE);
            gui.idle(&mut app);
            assert_eq!(app.shell.ui.help_open, k == Key::F1);
            assert_eq!(
                app.shell.runtime.query_state.query,
                if k == Key::F1 { "item" } else { "beta" }
            );
        }
    }
}

#[test]
fn activation_routes_share_readiness_and_never_replay_rejections() {
    use egui::{Key, Modifiers as M};
    for state in [
        "ready", "search", "error", "sort", "failed", "filter", "pinned", "ime", "modal", "offline",
    ] {
        for route in ["enter", "reveal", "ctrl-j", "ctrl-m", "button", "row"] {
            let scope = test_settings_scope("activation");
            let root = test_root("activation");
            let mut app = scope.app(root.clone(), 50, "".into());
            app.shell.runtime.emacs_keybindings_enabled = true;
            let paths = [root.join("alpha.txt"), root.join("beta.txt")];
            prepare(&mut app, &paths);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let pinned = state == "pinned";
            if pinned {
                app.shell.runtime.pinned_paths.insert(paths[1].clone());
            }
            let mut gui = Gui::default();
            gui.idle(&mut app);
            let output = gui.idle(&mut app);
            match state {
                "search" | "pinned" => app.shell.search.set_in_progress(true),
                "error" => {
                    app.shell.runtime.query_state.search_error = Some(("".into(), "failure".into()))
                }
                "sort" => app.shell.worker_bus.sort.in_progress = true,
                "failed" => app.shell.runtime.query_state.sort_failed = true,
                "filter" => {
                    app.shell.runtime.include_dirs = false;
                    app.shell.runtime.committed_for_test_mut().all_entries =
                        Arc::new(vec![unknown_entry(paths[0].clone()); 20_000]);
                    app.apply_entry_filters(true);
                    assert!(app.active_entry_filter_pending());
                }
                "offline" => {
                    let (tx, rx) = mpsc::channel();
                    drop(tx);
                    app.shell.search.rx = rx;
                    app.shell.search.set_in_progress(true);
                    app.poll_search_response();
                    assert!(app.current_search_error().is_some());
                }
                _ => {}
            }
            let trigger = |app: &mut FlistWalkerApp| {
                if state == "ime" {
                    app.shell.ui.ime_composition_active = true;
                }
                if state == "modal" {
                    app.shell.ui.help_open = true;
                }
            };
            trigger(&mut app);
            if matches!(route, "button" | "row") {
                let pos = text_rect(&output, |s| {
                    if route == "row" {
                        s.ends_with("alpha.txt")
                    } else {
                        s == "Open / Execute" || s == "Open selected (1)"
                    }
                })
                .center();
                for _ in 0..if route == "row" { 2 } else { 1 } {
                    for pressed in [true, false] {
                        trigger(&mut app);
                        gui.frame(
                            &mut app,
                            vec![
                                egui::Event::PointerMoved(pos),
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: M::NONE,
                                },
                            ],
                            M::NONE,
                        );
                    }
                }
            } else {
                let (key, mods) = match route {
                    "reveal" => (Key::Enter, M::SHIFT),
                    "ctrl-j" => (Key::J, M::CTRL),
                    "ctrl-m" => (Key::M, M::CTRL),
                    _ => (Key::Enter, M::NONE),
                };
                gui.frame(&mut app, vec![key_event(key, mods)], mods);
            }
            let expected = if state == "ready" {
                Some((vec![paths[0].clone()], route == "reveal"))
            } else if pinned && route != "row" {
                Some((vec![paths[1].clone()], route == "reveal"))
            } else {
                None
            };
            assert_eq!(
                rx.try_recv()
                    .ok()
                    .map(|r| (r.paths, r.open_parent_for_files)),
                expected,
                "{state} {route}"
            );
            app.shell.search.clear_active_request_state();
            app.shell.worker_bus.sort.in_progress = false;
            app.shell.runtime.query_state.sort_failed = false;
            app.shell.runtime.query_state.search_error = None;
            app.shell.indexing.build.active_filter = None;
            app.shell.ui.help_open = false;
            app.shell.ui.ime_composition_active = false;
            gui.idle(&mut app);
            gui.idle(&mut app);
            assert!(
                rx.try_recv().is_err(),
                "{state} {route} duplicate or replay"
            );
        }
    }
}

#[test]
fn activation_key_and_pointer_dispatch_at_most_once() {
    use egui::{Event, Key, Modifiers as M};
    for row in [false, true] {
        let scope = test_settings_scope("activation-order");
        let root = test_root("activation-order");
        let mut app = scope.app(root.clone(), 50, String::new());
        let paths = [root.join("alpha.txt"), root.join("pin.txt")];
        prepare(&mut app, &paths);
        app.shell.runtime.pinned_paths.insert(paths[1].clone());
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let out = gui.idle(&mut app);
        let pos = text_rect(&out, |s| {
            if row {
                s.ends_with("alpha.txt")
            } else {
                s == "Open selected (1)"
            }
        })
        .center();
        if row {
            gui.click(&mut app, pos, M::NONE);
        }
        let click = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        gui.frame(
            &mut app,
            vec![Event::PointerMoved(pos), click(true)],
            M::NONE,
        );
        gui.frame(
            &mut app,
            vec![key_event(Key::Enter, M::NONE), click(false)],
            M::NONE,
        );
        gui.idle(&mut app);
        assert_eq!(rx.try_recv().unwrap().paths, vec![paths[1].clone()]);
        assert!(rx.try_recv().is_err(), "row={row}");
    }
}

#[test]
fn focused_launch_space_requires_release_before_next_activation() {
    use egui::{Event, Key, Modifiers as M};
    let scope = test_settings_scope("focused-launch");
    let root = test_root("focused-launch");
    let mut app = scope.app(root.clone(), 50, String::new());
    let paths = [root.join("alpha"), root.join("beta")];
    prepare(&mut app, &paths);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    app.shell.runtime.pinned_paths.insert(paths[0].clone());
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let view = gui.idle(&mut app);
    let pos = text_rect(&view, |s| s == "Open selected (1)").center();
    gui.frame(&mut app, vec![Event::PointerMoved(pos)], M::NONE);
    let button = gui
        .ctx
        .interaction_snapshot(|i| *i.hovered.iter().next().unwrap());
    assert!(gui.ctx.read_response(button).unwrap().rect.contains(pos));
    gui.ctx.memory_mut(|m| m.request_focus(button));

    for (repeat, count) in [(false, 1), (true, 0), (false, 1)] {
        let mut space = key_event(Key::Space, M::NONE);
        if let Event::Key { repeat: r, .. } = &mut space {
            *r = repeat;
        }
        gui.frame(&mut app, vec![space], M::NONE);
        assert_eq!(usize::from(rx.try_recv().is_ok()), count);
        assert!(rx.try_recv().is_err());
        if repeat && count == 0 {
            gui.frame(&mut app, vec![release_key(Key::Space, M::NONE)], M::NONE);
        }
    }
}

#[test]
fn activation_filter_refresh_blocks_previous_catalog() {
    let scope = test_settings_scope("filter-refresh");
    let root = test_root("filter-refresh");
    let mut app = scope.app(root.clone(), 50, String::new());
    let paths = [root.join("old.txt"), root.join("folder")];
    prepare(&mut app, &paths);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let (tx, _index) = bounded_request_channel::<IndexRequest>(4);
    app.shell.indexing.tx = tx;
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.idle(&mut app);
    app.shell.runtime.include_files = false;
    app.maybe_reindex_from_filter_toggles(false, true, false, false);
    assert!(app.shell.indexing.in_progress);
    assert!(!app.selection_activation_enabled());
    gui.frame(
        &mut app,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert!(rx.try_recv().is_err());
    app.stop_current_indexing();
    assert!(!app.selection_activation_enabled());
    let (responses, receiver) = mpsc::channel();
    app.shell.indexing.rx = receiver;
    app.restart_current_index();
    let failed = app.shell.indexing.pending_request_id.unwrap();
    responses
        .send(IndexResponse::Failed {
            request_id: failed,
            error: "unavailable".into(),
        })
        .unwrap();
    app.poll_index_response();
    assert!(!app.selection_activation_enabled());
    app.restart_current_index();
    let request_id = app.shell.indexing.pending_request_id.unwrap();
    responses
        .send(IndexResponse::Batch {
            request_id,
            entries: vec![IndexEntry {
                path: paths[1].clone(),
                kind: EntryKind::dir(),
                kind_known: true,
            }],
        })
        .unwrap();
    responses
        .send(IndexResponse::Finished {
            request_id,
            source: IndexSource::Walker,
        })
        .unwrap();
    app.poll_index_response();
    gui.idle(&mut app);
    assert!(app.selection_activation_enabled());
    assert!(rx.try_recv().is_err());
    gui.frame(
        &mut app,
        vec![
            release_key(egui::Key::Enter, egui::Modifiers::NONE),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
        ],
        egui::Modifiers::NONE,
    );
    assert_eq!(rx.try_recv().unwrap().paths, vec![paths[1].clone()]);
    assert!(rx.try_recv().is_err());
}

#[test]
fn history_open_paste_accept_in_one_frame() {
    use egui::{Event, Key, Modifiers as M};
    for paste in ["bet", "zzz"] {
        for (accept, mods) in [(Key::Enter, M::NONE), (Key::J, M::CTRL), (Key::M, M::CTRL)] {
            let scope = test_settings_scope("one-history");
            let root = test_root("one-history");
            let mut app = scope.app(root.clone(), 50, "item".into());
            prepare(&mut app, &[root.join("item")]);
            app.shell.runtime.emacs_keybindings_enabled = true;
            app.shell
                .runtime
                .query_state
                .query_history
                .extend(["beta".into(), "alpha".into()]);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            gui.ctx
                .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
            gui.frame(
                &mut app,
                vec![
                    key_event(Key::R, M::CTRL),
                    release_key(Key::R, M::CTRL),
                    Event::Paste(paste.into()),
                    key_event(accept, mods),
                ],
                M::NONE,
            );
            gui.idle(&mut app);
            if paste == "bet" {
                assert_eq!(app.shell.runtime.query_state.query, "beta");
            } else {
                assert!(app.shell.runtime.query_state.is_history_search_active());
                assert_eq!(app.shell.runtime.query_state.query, "item");
            }
            assert!(rx.try_recv().is_err());
        }
    }
}

#[test]
fn help_open_and_close_consume_space_fallback() {
    use egui::{Key, Modifiers as M};
    let scope = test_settings_scope("help-space");
    let mut app = scope.app(test_root("help-space"), 50, "item".into());
    prepare(&mut app, &[]);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    for _ in 0..2 {
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        gui.frame(
            &mut app,
            vec![key_event(Key::F1, M::NONE), key_event(Key::Space, M::NONE)],
            M::NONE,
        );
        gui.frame(
            &mut app,
            vec![
                release_key(Key::F1, M::NONE),
                release_key(Key::Space, M::NONE),
            ],
            M::NONE,
        );
        assert_eq!(app.shell.runtime.query_state.query, "item");
    }
}

#[test]
fn activation_refresh_never_authorizes_an_interrupted_search_or_sort() {
    for sort in [false, true] {
        let scope = test_settings_scope("activation-interrupted");
        let root = test_root("activation-interrupted");
        let mut app = scope.app(root.clone(), 50, "beta".into());
        prepare(&mut app, &[root.join("alpha")]);
        let (tx, _index) = bounded_request_channel::<IndexRequest>(4);
        app.shell.indexing.tx = tx;
        let (tx, rx) = bounded_request_channel::<ActionRequest>(4);
        app.shell.worker_bus.action.tx = tx;
        let mut gui = Gui::default();
        gui.idle(&mut app);
        app.shell.worker_bus.sort.in_progress = sort;
        app.shell.search.set_in_progress(!sort);
        app.restart_current_index();
        gui.frame(
            &mut app,
            vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert!(rx.try_recv().is_err());
        app.stop_current_indexing();
        assert!(!app.selection_activation_enabled());
    }
}
#[test]
fn activation_deferred_filter_survives_earlier_index_publication() {
    let scope = test_settings_scope("activation-deferred");
    let root = test_root("activation-deferred");
    let mut app = scope.app(root.clone(), 50, "".into());
    let stale = root.join("sub/old.txt");
    prepare(&mut app, std::slice::from_ref(&stale));
    let (tx, _index) = bounded_request_channel::<IndexRequest>(4);
    app.shell.indexing.tx = tx;
    app.request_index_refresh();
    let request_id = app.shell.indexing.pending_request_id.unwrap();
    app.shell.indexing.build.index.entries = vec![file_entry(stale.clone())];
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id,
        source: IndexSource::Walker,
    });
    app.shell.runtime.max_depth = crate::indexer::MaxDepth::limited(1).unwrap();
    app.request_filter_refresh(false);
    assert!(app.try_finish_active_index_after_pending_drain());
    assert!(app.shell.indexing.pending_request_id.unwrap() > request_id);
    assert_eq!(app.shell.runtime.results[0].0, stale);
    assert!(!app.selection_activation_enabled());
}

#[test]
fn activation_background_filelist_refresh_cannot_reenable_interrupted_results() {
    let scope = test_settings_scope("activation-background");
    let root = test_root("activation-background");
    let mut app = scope.app(root.clone(), 50, "beta".into());
    prepare(&mut app, &[root.join("alpha")]);
    let (tx, _index) = bounded_request_channel::<IndexRequest>(4);
    app.shell.indexing.tx = tx;
    let (tx, rx) = bounded_request_channel::<ActionRequest>(4);
    app.shell.worker_bus.action.tx = tx;
    app.shell.search.set_in_progress(true);
    app.create_new_tab();
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert!(app.shell.tabs.get(0).unwrap().search_in_progress);
    app.request_background_index_refresh_for_tab(0);
    app.switch_to_tab_index(0);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha"));
    gui.frame(
        &mut app,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
        egui::Modifiers::NONE,
    );
    assert!(rx.try_recv().is_err());
    assert!(!app.selection_activation_enabled());
}

#[test]
fn activation_pin_key_after_click_never_pins_previous_row() {
    use egui::{Event, Key, Modifiers as M};
    for (key, mods) in [(Key::Tab, M::NONE), (Key::Tab, M::SHIFT), (Key::I, M::CTRL)] {
        for modifier_click in [false, true] {
            let scope = test_settings_scope("activation-pin-click");
            let root = test_root("activation-pin-click");
            let mut app = scope.app(root.clone(), 50, String::new());
            app.shell.runtime.emacs_keybindings_enabled = true;
            let paths = [root.join("alpha.txt"), root.join("beta.txt")];
            prepare(&mut app, &paths);
            let (tx, rx) = bounded_request_channel::<ActionRequest>(4);
            app.shell.worker_bus.action.tx = tx;
            let mut gui = Gui::default();
            gui.idle(&mut app);
            let pos = text_rect(&gui.idle(&mut app), |s| s.ends_with("beta.txt")).center();
            let modifiers = if modifier_click {
                M {
                    command: true,
                    ..gui_shortcut_modifiers(false)
                }
            } else {
                M::NONE
            };
            let click = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers,
            };
            gui.frame(
                &mut app,
                vec![Event::PointerMoved(pos), click(true)],
                modifiers,
            );
            gui.frame(&mut app, vec![click(false), key_event(key, mods)], mods);
            gui.frame(&mut app, vec![release_key(key, mods)], M::NONE);
            assert_eq!(app.shell.runtime.current_row, Some(1));
            assert!(!app.shell.runtime.pinned_paths.contains(&paths[0]));
            assert_eq!(
                app.shell.runtime.pinned_paths.contains(&paths[1]),
                modifier_click
            );
            assert!(rx.try_recv().is_err());
            gui.frame(&mut app, vec![key_event(Key::Enter, M::NONE)], M::NONE);
            assert_eq!(rx.try_recv().unwrap().paths, vec![paths[1].clone()]);
            assert!(rx.try_recv().is_err());
        }
    }
}

#[test]
fn activation_edit_then_pin_does_not_capture_the_pre_edit_row() {
    use egui::{Event, Key, Modifiers as M};
    let scope = test_settings_scope("activation-edit-pin");
    let root = test_root("activation-edit-pin");
    let mut app = scope.app(root.clone(), 50, String::new());
    prepare(&mut app, &[root.join("alpha.txt"), root.join("beta.txt")]);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    gui.ctx
        .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
    gui.frame(
        &mut app,
        vec![Event::Paste("beta".into()), key_event(Key::Tab, M::NONE)],
        M::NONE,
    );
    assert_eq!(app.shell.runtime.query_state.query, "beta");
    assert!(app.shell.runtime.pinned_paths.is_empty());
}

#[test]
fn tab_drag_cannot_retarget_a_neighbor_when_a_shortcut_closes_the_source() {
    use egui::{Event, Modifiers as M};
    for edit in [false, true] {
        let scope = test_settings_scope("close-and-drag");
        let mut app = scope.app(
            test_root("close-and-drag").join("Reports"),
            30,
            String::new(),
        );
        app.create_new_tab();
        app.create_new_tab();
        app.switch_to_tab_index(0);
        app.shell.runtime.ctrl_w_deletes_word_in_query = false;
        let ids = [1, 2].map(|i| app.shell.tabs.get(i).unwrap().id);
        let mut gui = Gui::default();
        gui.idle(&mut app);
        let out = gui.idle(&mut app);
        let start = maybe_text_rect(&out, |s| s == "Reports").unwrap().center();
        let end = start + egui::vec2(220., 0.);
        gui.ctx
            .memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: M::NONE,
        };
        let mut events = vec![Event::PointerMoved(start), button(start, true)];
        if edit {
            events.push(Event::Text("q".into()));
        }
        events.extend([
            key_event(egui::Key::W, gui_shortcut_modifiers(false) | M::COMMAND),
            Event::PointerMoved(end),
            button(end, false),
        ]);
        gui.frame(&mut app, events, M::NONE);
        gui.idle(&mut app);
        assert_eq!(app.shell.tabs.len(), 2);
        assert_eq!(
            [0, 1].map(|i| app.shell.tabs.get(i).unwrap().id),
            ids,
            "edit {edit}"
        );
    }
}

#[test]
fn tc_237_filelist_filter_widgets_keep_identity_when_cache_availability_changes() {
    let scope = test_settings_scope("ux-filelist-filter-identity");
    let root = test_root("ux-filelist-filter-identity");
    let mut app = scope.app(root.clone(), 50, String::new());
    prepare(&mut app, &[]);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.runtime.use_filelist = true;
    app.shell.runtime.set_cached_filelist_filters(true);
    let mut gui = Gui::default();
    gui.idle(&mut app);
    for label in ["Files", "Folders"] {
        let pos = text_rect(&gui.idle(&mut app), |text| text == label).center();
        gui.frame(
            &mut app,
            vec![egui::Event::PointerMoved(pos)],
            egui::Modifiers::NONE,
        );
        let ids = gui.ctx.interaction_snapshot(|s| s.hovered.clone());
        let control = ids
            .iter()
            .filter_map(|&id| gui.ctx.read_response(id))
            .find(|r| r.sense.senses_click() && r.rect.contains(pos) && r.rect.height() < 36.)
            .expect("enabled filter under the pointer");
        for available in [false, true] {
            app.shell.runtime.set_cached_filelist_filters(available);
            // read_response also sees the previous pass. Let it age out.
            gui.idle(&mut app);
            gui.idle(&mut app);
            assert_eq!(app.use_filelist_requires_locked_filters(), !available);
            let current = gui
                .ctx
                .read_response(control.id)
                .unwrap_or_else(|| panic!("{label} changed widget ID"));
            assert_eq!(current.rect, control.rect);
            assert_eq!(current.enabled(), available, "{label}");
        }
    }
}

#[test]
fn tc188_update_progress_replaces_choice_and_allows_search() {
    let scope = test_settings_scope("update-progress");
    let mut app = scope.app(test_root("update-progress"), 50, String::new());
    let (tx, requests) = mpsc::channel();
    app.shell.worker_bus.update.tx = tx;
    let mut gui = Gui::default();
    show_update_choice(&mut app);
    gui.idle(&mut app);
    let choice = gui.idle(&mut app);
    let button = text_rect(&choice, |s| s == "Download and Restart");
    gui.click(&mut app, button.center(), egui::Modifiers::NONE);
    let req = requests.try_recv().expect("one install request");
    assert!(matches!(
        req.kind,
        UpdateRequestKind::DownloadAndApply { .. }
    ));
    gui.idle(&mut app);
    let progress = gui.idle(&mut app);
    assert!(maybe_text_rect(&progress, |s| s == "Update Available"
        || s.contains("replace the current binary")
        || s.starts_with("Don't show again")
        || s == "Download and Restart"
        || s == "Later")
    .is_none());
    text_rect(&progress, |s| {
        s.contains("Downloading and verifying FlistWalker 2.0.0")
    });
    text_rect(&progress, |s| s.contains("restart automatically"));
    assert!(app.gui_surface_snapshot().update_dialogs.is_empty());
    gui.idle(&mut app);
    let query = gui.ctx.read_response(app.shell.ui.query_input_id).unwrap();
    gui.click(&mut app, query.rect.center(), egui::Modifiers::NONE);
    assert!(
        gui.ctx.memory(|m| m.has_focus(app.shell.ui.query_input_id)),
        "query: {query:?}, focused: {:?}",
        gui.ctx.memory(|m| m.focused())
    );
    gui.frame(
        &mut app,
        vec![egui::Event::Text("report".into())],
        egui::Modifiers::NONE,
    );
    assert_eq!(app.shell.runtime.query_state.query, "report");
    assert!(requests.try_recv().is_err());
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0));
    let mut small = || {
        gui.time += 0.02;
        gui.ctx.run_ui(
            egui::RawInput {
                time: Some(gui.time),
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        )
    };
    small();
    let compact = small();
    let title = text_rect(&compact, |s| s.contains("Downloading and verifying"));
    let details = text_rect(&compact, |s| s.contains("restart automatically"));
    assert!(screen.contains_rect(title) && screen.contains_rect(details));
    assert!(
        title.bottom() <= details.top() && details.bottom() <= screen.bottom() - 24.0,
        "{title:?} {details:?}"
    );
}

#[test]
fn double_click_tab_renames_only_its_title_and_empty_restores_root() {
    use egui::{Event, Key, Modifiers as M};
    let scope = test_settings_scope("rename-tab");
    let root = test_root("rename-tab").join("Reports");
    let mut app = scope.app(root.clone(), 50, "item".into());
    prepare(&mut app, &[root.join("item.txt")]);
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    let mut gui = Gui::default();
    let mut edit = |app: &mut FlistWalkerApp, label: &str, text: &str, key: Key| {
        gui.time += 1.;
        gui.idle(app);
        let pos = text_rect(&gui.idle(app), |s| s == label).center();
        gui.click(app, pos, M::NONE);
        assert!(maybe_text_rect(&gui.idle(app), |s| s == "Rename tab").is_none());
        gui.click(app, pos, M::NONE);
        gui.idle(app);
        text_rect(&gui.idle(app), |s| s == "Rename tab");
        gui.frame(
            app,
            vec![Event::Text(text.into()), key_event(key, M::NONE)],
            M::NONE,
        );
        gui.frame(app, vec![key_event(key, M::NONE)], M::NONE);
        gui.frame(app, vec![release_key(key, M::NONE)], M::NONE);
        assert!(
            gui.ctx.memory(|m| m.has_focus(app.shell.ui.query_input_id)),
            "focus must return to the query after {key:?}"
        );
        assert_eq!(app.shell.runtime.query_state.query, "item");
        assert_eq!(app.shell.runtime.root, root);
        assert!(rx.try_recv().is_err());
        gui.idle(app)
    };
    let out = edit(&mut app, "Reports", "  集計  ", Key::Enter);
    text_rect(&out, |s| s == "集計");
    let out = edit(&mut app, "集計", "discard", Key::Escape);
    text_rect(&out, |s| s == "集計");
    let out = edit(&mut app, "集計", " ", Key::Enter);
    text_rect(&out, |s| s == "Reports");
}

#[test]
fn regression_emacs_tab_rename_owns_ime_and_confirmation_on_a_background_tab() {
    use egui::{Event, ImeEvent, Key, Modifiers as M};
    let scope = test_settings_scope("rename-ime");
    let root = test_root("rename-ime").join("Reports");
    let mut app = scope.app(root.clone(), 50, "item".into());
    prepare(&mut app, &[root.join("item.txt")]);
    app.shell.runtime.emacs_keybindings_enabled = true;
    let owner = app.current_tab_id();
    app.create_new_tab();
    let mut gui = Gui::default();
    gui.idle(&mut app);
    let pos = text_rect(&gui.idle(&mut app), |s| s == "Reports").center();
    gui.click(&mut app, pos, M::NONE);
    assert_eq!(app.current_tab_id(), owner);
    gui.click(&mut app, pos, M::NONE);
    gui.idle(&mut app);
    text_rect(&gui.idle(&mut app), |s| s == "Rename tab");
    for event in [
        Event::Ime(ImeEvent::Preedit {
            text: "か".into(),
            active_range_chars: None,
        }),
        Event::Ime(ImeEvent::Commit("課".into())),
    ] {
        gui.frame(
            &mut app,
            vec![event, key_event(Key::Enter, M::NONE)],
            M::NONE,
        );
        gui.frame(&mut app, vec![release_key(Key::Enter, M::NONE)], M::NONE);
        text_rect(&gui.idle(&mut app), |s| s == "Rename tab");
    }
    gui.frame(&mut app, vec![key_event(Key::A, M::CTRL)], M::CTRL);
    gui.frame(&mut app, vec![Event::Text("経理".into())], M::NONE);
    gui.frame(&mut app, vec![key_event(Key::J, M::CTRL)], M::CTRL);
    let out = gui.idle(&mut app);
    text_rect(&out, |s| s == "経理課");
    assert_eq!(app.shell.runtime.query_state.query, "item");
    assert_eq!(app.tab_title(app.shell.tabs.get(1).unwrap(), 1), "Reports");
}

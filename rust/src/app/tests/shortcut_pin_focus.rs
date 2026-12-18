use super::*;

#[test]
fn tab_toggles_pin_without_moving_current_row_when_query_not_focused() {
    let root = test_root("shortcut-tab-pin-no-focus");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    fs::write(&selected, "x").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results =
        vec![(selected.clone(), 0.0), (root.join("next.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_toggles_pin_without_moving_current_row_when_query_focused() {
    let root = test_root("shortcut-tab-pin-query-focus");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    fs::write(&selected, "x").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results =
        vec![(selected.clone(), 0.0), (root.join("next.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_can_toggle_pin_and_move_to_next_row_when_configured() {
    let root = test_root("shortcut-tab-pin-move-next");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    let next = root.join("next.txt");
    fs::write(&selected, "x").expect("write file");
    fs::write(&next, "y").expect("write next file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results =
        vec![(selected.clone(), 0.0), (next.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.tab_pin_moves_to_next_row = true;

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(1));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_tab_shortcut_clears_focus_traversal_target() {
    let root = test_root("regression-tab-focus-traversal");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    fs::write(&selected, "x").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let ctx = egui::Context::default();
    let dummy_focus = egui::Id::new("dummy-focus");
    ctx.memory_mut(|m| m.request_focus(dummy_focus));

    ctx.begin_pass(egui::RawInput {
        modifiers: egui::Modifiers::NONE,
        events: vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    });
    app.handle_shortcuts_with_focus(&ctx, false);
    let focused_after = ctx.memory(|m| m.focused());
    let _ = ctx.end_pass();

    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(focused_after.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_tab_keeps_query_focus_when_query_is_active() {
    let root = test_root("regression-tab-keep-query-focus");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    fs::write(&selected, "x").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(selected.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let ctx = egui::Context::default();
    ctx.memory_mut(|m| m.request_focus(app.shell.ui.query_input_id));

    ctx.begin_pass(egui::RawInput {
        modifiers: egui::Modifiers::NONE,
        events: vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    });
    app.handle_shortcuts_with_focus(&ctx, true);
    let query_still_focused = ctx.memory(|m| m.has_focus(app.shell.ui.query_input_id));
    let _ = ctx.end_pass();

    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert!(query_still_focused);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_primary_l_toggles_query_focus_through_full_frames() {
    let root = test_root("regression-primary-l-toggle-query-focus");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.clear_focus_query_request();
    let ctx = egui::Context::default();
    let dummy_focus = egui::Id::new("primary-l-dummy-focus");
    ctx.memory_mut(|memory| memory.request_focus(dummy_focus));
    let modifiers = gui_shortcut_modifiers(false);
    let primary_l_input = || egui::RawInput {
        modifiers,
        events: vec![egui::Event::Key {
            key: egui::Key::L,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        ..Default::default()
    };

    let _ = ctx.run_ui(primary_l_input(), |ui| app.run_ui_frame(ui));
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));

    let _ = ctx.run_ui(primary_l_input(), |ui| app.run_ui_frame(ui));
    assert!(!ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));

    let _ = ctx.run_ui(primary_l_input(), |ui| app.run_ui_frame(ui));
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_ctrl_i_toggles_pin_regardless_of_query_focus() {
    let root = test_root("regression-ctrl-i-pin-toggle");
    fs::create_dir_all(&root).expect("create dir");
    let selected = root.join("picked.txt");
    fs::write(&selected, "x").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().results =
        vec![(selected.clone(), 0.0), (root.join("next.txt"), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);

    run_shortcuts_frame(
        &mut app,
        true,
        vec![egui::Event::Key {
            key: egui::Key::I,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: emacs_shortcut_modifiers(false),
        }],
    );
    assert!(app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));

    run_shortcuts_frame(
        &mut app,
        false,
        vec![egui::Event::Key {
            key: egui::Key::I,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: emacs_shortcut_modifiers(false),
        }],
    );
    assert!(!app.shell.runtime.pinned_paths.contains(&selected));
    assert_eq!(app.shell.runtime.current_row, Some(0));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn movement_and_pin_follow_event_order_across_frames() {
    use egui::{Event, Key, Modifiers};
    let key = |key, modifiers| Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    };
    for split in [false, true] {
        for emacs in [false, true] {
            for move_first in [true, false] {
                let settings = test_settings_scope("ordered-pin");
                let root = test_root("ordered-pin");
                let mut app = settings.app(root.clone(), 2, String::new());
                app.shell.ui.show_preview = false;
                let a = root.join("a.txt");
                let b = root.join("b.txt");
                app.shell.runtime.committed_for_test_mut().results =
                    vec![(a.clone(), 1.0), (b.clone(), 0.0)];
                app.shell.runtime.committed_for_test_mut().current_row = Some(0);
                app.shell.runtime.emacs_keybindings_enabled = emacs;
                let (tx, rx) = bounded_request_channel::<ActionRequest>(2);
                app.shell.worker_bus.action.tx = tx;
                let movement = if emacs {
                    key(Key::N, emacs_shortcut_modifiers(false))
                } else {
                    key(Key::ArrowDown, Modifiers::NONE)
                };
                let pin = key(Key::Tab, Modifiers::NONE);
                let [first, second] = if move_first {
                    [movement, pin]
                } else {
                    [pin, movement]
                };
                let ctx = egui::Context::default();
                let frame = |app: &mut FlistWalkerApp, events| {
                    let _ = ctx.run_ui(
                        egui::RawInput {
                            events,
                            ..Default::default()
                        },
                        |ui| app.run_ui_frame(ui),
                    );
                };
                frame(&mut app, vec![]);
                if split {
                    frame(&mut app, vec![first]);
                    frame(&mut app, vec![second]);
                } else {
                    frame(&mut app, vec![first, second]);
                }
                assert_eq!(app.shell.runtime.current_row, Some(1));
                let expected = if move_first { b } else { a };
                assert!(app.shell.runtime.pinned_paths.contains(&expected));
                frame(&mut app, vec![key(Key::Enter, Modifiers::NONE)]);
                assert_eq!(
                    rx.try_recv().unwrap().paths,
                    vec![expected],
                    "split={split}, emacs={emacs}, move_first={move_first}"
                );
                assert!(rx.try_recv().is_err());
            }
        }
    }
}

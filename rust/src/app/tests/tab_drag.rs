use super::*;

#[test]
fn move_tab_reorders_tabs_and_preserves_active_tab_identity() {
    let root_a = test_root("move-tab-root-a");
    let root_b = test_root("move-tab-root-b");
    let root_c = test_root("move-tab-root-c");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    fs::create_dir_all(&root_c).expect("create root c");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.sync_active_tab_state();
    app.create_new_tab();
    app.shell.runtime.root = root_c.clone();
    app.sync_active_tab_state();
    assert_eq!(app.shell.tabs.active_tab, 2);

    app.move_tab(2, 0);

    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.runtime.root, root_c);
    assert_eq!(app.shell.tabs.get(0).expect("tab 0").root, root_c);
    assert_eq!(app.shell.tabs.get(1).expect("tab 1").root, root_a);
    assert_eq!(app.shell.tabs.get(2).expect("tab 2").root, root_b);

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
    let _ = fs::remove_dir_all(&root_c);
}

#[test]
fn move_tab_updates_active_index_when_other_tab_crosses_it() {
    let root_a = test_root("move-tab-cross-root-a");
    let root_b = test_root("move-tab-cross-root-b");
    let root_c = test_root("move-tab-cross-root-c");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    fs::create_dir_all(&root_c).expect("create root c");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.sync_active_tab_state();
    app.create_new_tab();
    app.shell.runtime.root = root_c.clone();
    app.sync_active_tab_state();
    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.tabs.active_tab, 1);

    app.move_tab(0, 2);

    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.tabs.get(0).expect("tab 0").root, root_b);
    assert_eq!(app.shell.tabs.get(1).expect("tab 1").root, root_c);
    assert_eq!(app.shell.tabs.get(2).expect("tab 2").root, root_a);

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
    let _ = fs::remove_dir_all(&root_c);
}

#[test]
fn move_tab_ignores_invalid_or_noop_indices() {
    let root = test_root("move-tab-ignore-invalid");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let original_ids: Vec<u64> = app.shell.tabs.iter().map(|tab| tab.id).collect();
    let original_active = app.shell.tabs.active_tab;

    app.move_tab(1, 1);
    app.move_tab(99, 0);
    app.move_tab(0, 99);

    assert_eq!(
        app.shell.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
        original_ids
    );
    assert_eq!(app.shell.tabs.active_tab, original_active);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn move_tab_preserves_per_tab_state_carryover_after_reorder() {
    let root_a = test_root("move-tab-carryover-a");
    let root_b = test_root("move-tab-carryover-b");
    let root_c = test_root("move-tab-carryover-c");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    fs::create_dir_all(&root_c).expect("create root c");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, "alpha".to_string());

    app.shell.runtime.include_dirs = false;
    app.shell.runtime.committed_for_test_mut().preview = "preview-a".to_string();
    app.shell.ui.focus_query_requested = true;
    app.shell.ui.unfocus_query_requested = false;
    app.sync_active_tab_state();

    app.create_new_tab();
    app.shell.runtime.root = root_b.clone();
    app.shell.runtime.query_state.query = "beta".to_string();
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.shell.runtime.committed_for_test_mut().preview = "preview-b".to_string();
    app.shell.ui.focus_query_requested = false;
    app.shell.ui.unfocus_query_requested = true;
    app.sync_active_tab_state();

    app.create_new_tab();
    app.shell.runtime.root = root_c.clone();
    app.shell.runtime.query_state.query = "gamma".to_string();
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.shell.runtime.committed_for_test_mut().preview = "preview-c".to_string();
    app.shell.ui.focus_query_requested = true;
    app.shell.ui.unfocus_query_requested = false;
    app.sync_active_tab_state();

    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.runtime.query_state.query, "beta");
    let expected_active_root = app.shell.runtime.root.clone();
    let expected_active_query = app.shell.runtime.query_state.query.clone();
    let expected_active_preview = app.shell.runtime.preview.clone();
    let expected_active_include_files = app.shell.runtime.include_files;
    let expected_active_include_dirs = app.shell.runtime.include_dirs;
    let expected_active_focus = app.shell.ui.focus_query_requested;
    let expected_active_unfocus = app.shell.ui.unfocus_query_requested;
    let expected_tab_b = app.shell.tabs.get(1).expect("tab 1").clone();
    let expected_tab_c = app.shell.tabs.get(2).expect("tab 2").clone();
    let expected_tab_a = app.shell.tabs.get(0).expect("tab 0").clone();

    app.move_tab(0, 2);

    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.runtime.root, expected_active_root);
    assert_eq!(app.shell.runtime.query_state.query, expected_active_query);
    assert_eq!(app.shell.runtime.preview, expected_active_preview);
    assert_eq!(
        app.shell.runtime.include_files,
        expected_active_include_files
    );
    assert_eq!(app.shell.runtime.include_dirs, expected_active_include_dirs);
    assert_eq!(app.shell.ui.focus_query_requested, expected_active_focus);
    assert_eq!(
        app.shell.ui.unfocus_query_requested,
        expected_active_unfocus
    );

    assert_eq!(
        app.shell.tabs.get(0).expect("tab 0").root,
        expected_tab_b.root
    );
    assert_eq!(
        app.shell.tabs.get(0).expect("tab 0").query_state.query,
        expected_tab_b.query_state.query
    );
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("tab 0")
            .result_state
            .committed
            .preview,
        expected_tab_b.result_state.committed.preview
    );
    assert_eq!(
        app.shell.tabs.get(1).expect("tab 1").root,
        expected_tab_c.root
    );
    assert_eq!(
        app.shell.tabs.get(1).expect("tab 1").query_state.query,
        expected_tab_c.query_state.query
    );
    assert_eq!(
        app.shell
            .tabs
            .get(1)
            .expect("tab 1")
            .result_state
            .committed
            .preview,
        expected_tab_c.result_state.committed.preview
    );
    assert_eq!(
        app.shell.tabs.get(2).expect("tab 2").root,
        expected_tab_a.root
    );
    assert_eq!(
        app.shell.tabs.get(2).expect("tab 2").query_state.query,
        expected_tab_a.query_state.query
    );
    assert_eq!(
        app.shell
            .tabs
            .get(2)
            .expect("tab 2")
            .result_state
            .committed
            .preview,
        expected_tab_a.result_state.committed.preview
    );

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
    let _ = fs::remove_dir_all(&root_c);
}

#[test]
fn move_tab_clears_drag_state_on_direct_reorder() {
    let root = test_root("move-tab-clears-drag-state");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.shell.ui.tab_drag_state = Some(TabDragState {
        source_index: 2,
        hover_index: 0,
        press_pos: egui::pos2(10.0, 12.0),
        dragging: true,
    });

    app.move_tab(2, 0);

    assert_eq!(app.shell.ui.tab_drag_state, None);
    app.switch_to_tab_index(1);
    assert_eq!(app.shell.ui.tab_drag_state, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_drag_below_threshold_does_not_reorder_on_release() {
    let root = test_root("tab-drag-below-threshold");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let tab_rects = vec![
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 24.0)),
        egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(100.0, 24.0)),
    ];
    let mut state = TabDragState {
        source_index: 0,
        hover_index: 0,
        press_pos: egui::pos2(10.0, 12.0),
        dragging: false,
    };

    let dragging = super::render_tabs::update_tab_drag_state(
        &mut app,
        &mut state,
        &tab_rects,
        Some(egui::pos2(13.0, 12.0)),
        true,
    );
    assert_eq!(dragging, None);
    assert!(!state.dragging);
    assert_eq!(app.shell.ui.tab_drag_state, Some(state));

    let released = super::render_tabs::update_tab_drag_state(
        &mut app,
        &mut state,
        &tab_rects,
        Some(egui::pos2(13.0, 12.0)),
        false,
    );
    assert_eq!(released, None);
    assert_eq!(app.shell.ui.tab_drag_state, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_drag_returning_to_press_cancels_even_after_crossing_the_next_title() {
    let scope = test_settings_scope("tab-drag-return");
    let mut app = scope.app(test_root("tab-drag-return"), 30, String::new());
    app.create_new_tab();
    let tabs =
        [0., 200.].map(|x| egui::Rect::from_min_size(egui::pos2(x, 0.), egui::vec2(200., 24.)));
    // Right half of a long title. Its x alone would map to the next slot.
    let press = egui::pos2(130., 12.);
    for split in [false, true] {
        let mut state = TabDragState {
            source_index: 0,
            hover_index: 0,
            press_pos: press,
            dragging: false,
        };
        if split {
            assert_eq!(
                render_tabs::update_tab_drag_state(
                    &mut app,
                    &mut state,
                    &tabs,
                    Some(tabs[1].center()),
                    true
                ),
                None
            );
            assert!(state.dragging);
        }
        assert_eq!(
            render_tabs::update_tab_drag_state(&mut app, &mut state, &tabs, Some(press), false),
            None
        );
        assert!(app.shell.ui.tab_drag_state.is_none());
    }
}

#[test]
fn tab_drag_above_threshold_reorders_on_release() {
    let root = test_root("tab-drag-above-threshold");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let tab_rects = vec![
        egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 24.0)),
        egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(100.0, 24.0)),
    ];
    let mut state = TabDragState {
        source_index: 0,
        hover_index: 0,
        press_pos: egui::pos2(10.0, 12.0),
        dragging: false,
    };

    let dragging = super::render_tabs::update_tab_drag_state(
        &mut app,
        &mut state,
        &tab_rects,
        Some(egui::pos2(140.0, 12.0)),
        true,
    );
    assert_eq!(dragging, None);
    assert!(state.dragging);
    assert_eq!(state.hover_index, 1);
    assert_eq!(app.shell.ui.tab_drag_state, Some(state));

    let released = super::render_tabs::update_tab_drag_state(
        &mut app,
        &mut state,
        &tab_rects,
        Some(egui::pos2(140.0, 12.0)),
        false,
    );
    assert_eq!(released, Some((0, 1)));
    assert_eq!(app.shell.ui.tab_drag_state, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_bar_keeps_release_light_colors_and_explicit_accents() {
    use crate::app::{render_panels, render_theme};
    use crate::runtime_config::ThemeMode;
    let mut app = FlistWalkerApp::new(test_root("tab-bar-colors"), 50, String::new());
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
    let light_bar = egui::Color32::from_gray(248);
    for theme in [ThemeMode::Light, ThemeMode::Dark] {
        let dark = theme == ThemeMode::Dark;
        render_theme::apply_theme(&ctx, theme);
        for accent in [None, Some(TabAccentColor::Teal)] {
            app.shell.tabs.get_mut(0).unwrap().tab_accent = accent;
            let mut frame = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| render_panels::render_top_panel(&mut app, ui),
                )
            };
            frame();
            let output = frame();
            let active = ctx
                .data(|data| {
                    data.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe"))
                })
                .unwrap()
                .active
                .unwrap();
            let palette = accent.map(|color| color.palette(dark));
            let fill = match palette {
                Some(palette) => palette.background,
                None if dark => egui::Color32::from_rgb(48, 53, 62),
                None => egui::Color32::from_rgb(228, 232, 238),
            };
            let border = palette
                .unwrap_or_else(|| TabAccentPalette::clear_outline(dark))
                .border;
            assert!(
                output.shapes.iter().any(|s| matches!(
                    &s.shape, egui::Shape::Rect(r) if r.fill == fill && r.stroke.color == border
                        && r.rect.contains(active.center())
                )),
                "{theme:?} {accent:?}: expected active tab fill {fill:?}"
            );

            let strip = output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == light_bar && r.rect.contains(active.center()) => {
                    Some(r.rect.intersect(s.clip_rect))
                }
                _ => None,
            });
            if dark {
                assert!(strip.is_none());
            } else {
                let strip = strip.expect("light toolbar background");
                assert!(strip.left() <= screen.left() && strip.right() >= screen.right());
                assert!(strip.top() <= screen.top() && strip.bottom() >= active.bottom());
                let root_label_top = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == "Root:" => Some(t.pos.y),
                        _ => None,
                    })
                    .expect("root toolbar label");
                assert!(strip.bottom() <= root_label_top);
            }
        }
    }
}

#[test]
fn regression_gui_tabs_overflow_keeps_settings_and_active_tab_visible() {
    let mut app = FlistWalkerApp::new(test_root("tab-overflow"), 50, String::new());
    for i in 0..14 {
        app.create_new_tab();
        app.shell.runtime.root = PathBuf::from(format!("/root/long-directory-label-{i}"));
        app.sync_active_tab_state();
    }
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
    let frame = |app: &mut FlistWalkerApp| {
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| render_tabs::render_tab_bar(app, ui),
        );
        ctx.data(|data| {
            data.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe"))
        })
        .unwrap()
    };
    frame(&mut app);
    frame(&mut app);
    let last = frame(&mut app);
    assert!(
        last.settings.right() <= 640.0 && last.settings.left() >= 0.0,
        "{last:?}"
    );
    assert!(last.viewport.intersects(last.active.unwrap()), "{last:?}");
    assert!(last.viewport.contains_rect(last.add), "{last:?}");
    assert!(
        last.add.left() >= last.last_tab.unwrap().right(),
        "{last:?}"
    );
    assert!(
        last.add.left() - last.last_tab.unwrap().right() < 12.0,
        "{last:?}"
    );
    app.switch_to_tab_index(0);
    frame(&mut app);
    let first = frame(&mut app);
    assert!(
        first.viewport.intersects(first.active.unwrap()),
        "{first:?}"
    );
}

#[test]
fn regression_gui_tabs_overflow_keeps_add_horizontally_visible_at_fractional_widths() {
    let scope = test_settings_scope("tab-overflow-fractional-widths");
    let mut app = scope.app(PathBuf::from("/root/initial"), 50, String::new());
    for i in 0..14 {
        app.create_new_tab();
        app.shell.runtime.root = PathBuf::from(format!("/root/long-directory-label-{i}"));
        app.sync_active_tab_state();
    }
    for (width, pixels_per_point) in [640.0, 640.125, 640.25, 640.5, 640.75, 641.0]
        .into_iter()
        .flat_map(|width| [1.0, 1.25, 1.5, 2.0].map(|scale| (width, scale)))
    {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
        for _ in 0..3 {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 400.0),
                )),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(pixels_per_point);
            let _ = ctx.run_ui(input, |ui| render_tabs::render_tab_bar(&mut app, ui));
        }
        let probe = ctx
            .data(|data| {
                data.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe"))
            })
            .unwrap();
        assert!(
            probe.viewport.left() <= probe.add.left()
                && probe.add.right() <= probe.viewport.right(),
            "width {width}, scale {pixels_per_point}: {probe:?}"
        );
    }
}

#[test]
fn regression_gui_add_button_follows_last_tab_with_spare_space() {
    let mut app = FlistWalkerApp::new(test_root("tab-add-position"), 50, String::new());
    let ctx = egui::Context::default();
    for count in 1..=2 {
        for _ in 0..3 {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ui| render_tabs::render_tab_bar(&mut app, ui),
            );
        }
        let probe = ctx
            .data(|data| {
                data.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe"))
            })
            .unwrap();
        let gap = probe.add.left() - probe.last_tab.unwrap().right();
        assert!((0.0..12.0).contains(&gap), "{count} tabs: {probe:?}");
        assert!(probe.settings.left() > 1100.0, "{probe:?}");
        assert!(probe.viewport.contains_rect(probe.add), "{probe:?}");
        if count == 1 {
            app.create_new_tab();
        }
    }
}

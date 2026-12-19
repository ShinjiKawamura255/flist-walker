use super::*;
use crate::runtime_config::ThemeMode;

#[test]
fn preset_editor_combo_captions_and_popup_rows_align_with_controls() {
    use crate::search_catalog::{PresetEntryType, PresetSortMode, PresetSource};

    let scope = test_settings_scope("preset-combo-ink");
    let mut app = scope.app(test_root("preset-combo-ink"), 30, String::new());
    app.shell.features.presets.picker.open = true;
    app.start_add_preset();
    let editor = &mut app.shell.features.presets.picker.editor;
    editor.entry_type = PresetEntryType::File;
    editor.sort = PresetSortMode::Score;
    for (scale, offset) in [(1.0, -4.0), (1.25, 0.0), (2.0, 4.0)] {
        app.shell.features.presets.picker.editor.source = PresetSource::Walker;
        let ctx = typography_context(scale, 16.0, offset);
        let font = egui::FontId::proportional(16.0);
        ctx.all_styles_mut(|style| {
            style
                .text_styles
                .insert(egui::TextStyle::Body, font.clone());
        });
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| crate::app::render_dialogs::render_preset_picker_dialog(&mut app, ui.ctx()),
            )
        };
        frame(vec![]);
        frame(vec![]);
        let output = frame(vec![]);
        let cap = ctx
            .fonts_mut(|fonts| fonts.layout_no_wrap("H".into(), font.clone(), egui::Color32::WHITE))
            .mesh_bounds
            .center()
            .y;
        let mut source_arrow = egui::Pos2::ZERO;
        for (caption, value) in [
            ("Named root", "Path snapshot"),
            ("Entry type", "Files"),
            ("Source", "Walker"),
            ("Sort", "Score"),
        ] {
            let (text, _) = painted_text(&output, value);
            let arrow = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Path(path) if path.closed && path.points.len() == 3 => {
                        Some(egui::Rect::from_points(&path.points).center())
                    }
                    _ => None,
                })
                .filter(|point| point.x > text.pos.x)
                .min_by(|a, b| {
                    let y = text.visual_bounding_rect().center().y;
                    (a.y - y).abs().total_cmp(&(b.y - y).abs())
                })
                .expect("preset dropdown arrow");
            for label in [caption, value] {
                let (text, clip) = painted_text(&output, label);
                assert_vertical_ink_visible(text, clip);
                assert!(
                    (text.pos.y + cap - arrow.y).abs() <= 1.0 / scale,
                    "{label} at {scale}× offset {offset}: cap center {}, arrow {}",
                    text.pos.y + cap,
                    arrow.y
                );
            }
            if caption == "Source" {
                source_arrow = arrow;
            }
        }
        let click = |pos, pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        frame(click(source_arrow, true));
        frame(click(source_arrow, false));
        frame(vec![]);
        let popup = frame(vec![]);
        let option = painted_text(&popup, "FileList")
            .0
            .visual_bounding_rect()
            .center();
        let hovered = frame(vec![egui::Event::PointerMoved(option)]);
        let (text, clip) = painted_text(&hovered, "FileList");
        assert_vertical_ink_visible(text, clip);
        let row = hovered
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.contains(option) => Some(r.rect),
                _ => None,
            })
            .min_by(|a, b| a.height().total_cmp(&b.height()))
            .expect("hovered popup row background");
        assert!(
            (text.pos.y + cap - row.center().y).abs() <= 1.0 / scale,
            "popup at {scale}× offset {offset}: cap center {}, row {row:?}",
            text.pos.y + cap
        );
        frame(click(option, true));
        frame(click(option, false));
        assert_eq!(
            app.shell.features.presets.picker.editor.source,
            PresetSource::Filelist
        );
    }
}

#[test]
fn single_line_labels_escape_line_separators_without_changing_ordinary_paths() {
    use crate::app::render::single_line_display_text;
    let ordinary = r"C:\work\日本語\literal\n";
    assert!(matches!(
        single_line_display_text(ordinary),
        std::borrow::Cow::Borrowed(value) if value == ordinary
    ));
    assert_eq!(
        single_line_display_text("/a\r\nb\u{85}c\u{2028}d\u{2029}e"),
        r"/a\r\nb\u{85}c\u{2028}d\u{2029}e"
    );
}

fn typography_context(pixels_per_point: f32, font_size: f32, glyph_offset: f32) -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(pixels_per_point);
    let mut fonts = egui::FontDefinitions::default();
    // Model platform font ink extending beyond the nominal line box without
    // depending on a proprietary Windows font being installed on the test host.
    for font in fonts.font_data.values_mut() {
        Arc::make_mut(font).tweak.y_offset = glyph_offset;
    }
    ctx.set_fonts(fonts);
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::proportional(font_size),
        );
    });
    ctx
}

fn painted_text<'a>(
    output: &'a egui::FullOutput,
    label: &str,
) -> (&'a egui::epaint::TextShape, egui::Rect) {
    fn find<'a>(shape: &'a egui::Shape, label: &str) -> Option<&'a egui::epaint::TextShape> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, label).map(|text| (text, shape.clip_rect)))
        .unwrap_or_else(|| panic!("missing painted text: {label}"))
}

fn assert_vertical_ink_visible(text: &egui::epaint::TextShape, clip: egui::Rect) {
    let ink = text.visual_bounding_rect();
    assert!(
        ink.top() >= clip.top() && ink.bottom() <= clip.bottom(),
        "glyph ink must fit vertically: label={}, ink={ink:?}, clip={clip:?}",
        text.galley.text()
    );
}

#[test]
fn tab_title_and_symbols_center_visible_ink_in_their_controls() {
    let scope = test_settings_scope("tab-title-ink");
    let mut app = scope.app(test_root("tab-title-ink").join("docs"), 30, String::new());
    for (scale, offset) in [(1.0, -4.0), (1.25, 0.0), (2.0, 4.0)] {
        let ctx = typography_context(scale, 16.0, offset);
        let frame = |app: &mut FlistWalkerApp| {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                render_tabs::render_tab_bar(app, ui);
            })
        };
        frame(&mut app);
        let output = frame(&mut app);
        let controls = ctx
            .data(|data| {
                data.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe"))
            })
            .unwrap();
        let tab = controls.active.unwrap();
        for (label, rect) in [
            ("docs", tab),
            ("×", tab),
            ("+", controls.add),
            ("⚙", controls.settings),
        ] {
            let (text, clip) = painted_text(&output, label);
            let ink = text.visual_bounding_rect();
            assert_vertical_ink_visible(text, clip);
            assert!(
                (ink.center().y - rect.center().y).abs() * scale <= 1.0,
                "{label} at {scale}× offset {offset}: ink {ink:?}, control {rect:?}"
            );
        }
    }
}

#[test]
fn single_line_editor_uses_its_padding_to_center_text_with_the_caret() {
    let scope = test_settings_scope("editor-ink");
    let mut app = scope.app(test_root("editor-ink"), 30, "Report".to_owned());
    let ctx = typography_context(1.0, 14.0, -3.0);
    let mut frame = || {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            render_panels::render_top_panel(&mut app, ui);
        })
    };
    frame();
    let output = frame();
    let (text, clip) = painted_text(&output, "Report");
    let field = ctx
        .read_response(app.shell.ui.query_input_id())
        .unwrap()
        .rect;
    let ink = text.visual_bounding_rect();
    assert_vertical_ink_visible(text, clip);
    assert!(
        (ink.center().y - field.center().y).abs() <= 1.0,
        "ink={ink:?}, field={field:?}"
    );
    let ime = output
        .platform_output
        .ime
        .expect("focused query editor reports its caret");
    assert!(field.contains_rect(ime.rect));
    let line = text.galley.pos_from_cursor(egui::text::CCursor::new(0));
    assert!((ime.cursor_rect.center().y - (text.pos.y + line.center().y)).abs() <= 1.0);
    assert!(ime.cursor_rect.bottom() >= ink.bottom());
}

#[test]
fn compact_checkbox_centers_its_icon_and_visible_label_across_font_metrics() {
    for scale in [1.0, 1.25, 2.0] {
        for offset in [-4.0, 0.0, 4.0] {
            let ctx = typography_context(scale, 16.0, offset);
            let mut controls = Vec::new();
            let mut checked = false;
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.horizontal(|ui| {
                    for label in ["Regex", "Files", "Ignore Case", "Use FileList"] {
                        controls.push((
                            label,
                            render_panels::centered_checkbox(ui, &mut checked, label).rect,
                        ));
                    }
                });
            });
            let mut previous_checkbox_y = None;
            for (label, rect) in controls {
                let (text, clip) = painted_text(&output, label);
                let checkbox = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Rect(shape)
                            if rect.contains(shape.rect.center())
                                && shape.rect.right() < text.pos.x =>
                        {
                            Some(shape.rect)
                        }
                        _ => None,
                    })
                    .expect("painted checkbox frame");
                let ink = text.visual_bounding_rect();
                if let Some(y) = previous_checkbox_y {
                    assert_eq!(
                        checkbox.center().y,
                        y,
                        "checkboxes in one row must line up at {scale}×"
                    );
                }
                previous_checkbox_y = Some(checkbox.center().y);
                // Capitals and descending letters on a shared baseline have
                // slightly different ink centers. Allow a point plus raster rounding.
                assert!(
                    (checkbox.center().y - ink.center().y).abs() <= 1.0 + 0.5 / scale,
                    "checkbox={checkbox:?}, ink={ink:?}, scale={scale}, offset={offset}"
                );
                assert!(rect.contains_rect(checkbox) && rect.contains_rect(ink));
                assert_vertical_ink_visible(text, clip);
            }
        }
    }
}

#[test]
fn results_and_preview_headings_align_with_the_results_header() {
    let scope = test_settings_scope("panel-heading-centers");
    let mut app = scope.app(test_root("panel-heading-centers"), 30, String::new());
    app.shell.ui.set_show_preview(true);
    for (scale, offset) in [(1.0, -4.0), (1.25, 0.0), (2.0, 4.0)] {
        let ctx = typography_context(scale, 14.0, offset);
        let frame = |app: &mut FlistWalkerApp| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| render_panels::render_results_and_preview(app, ui),
            )
        };
        frame(&mut app);
        let output = frame(&mut app);
        let (sort, _) = painted_text(&output, "Score");
        for label in ["Results", "Preview"] {
            let (heading, clip) = painted_text(&output, label);
            let center = heading.visual_bounding_rect().center().y;
            let sort_center = sort.visual_bounding_rect().center().y;
            assert!(
                (center - sort_center).abs() <= 1.0 / scale,
                "heading {label} center={center}, sort={sort_center} at {scale}×, offset={offset}"
            );
            assert_vertical_ink_visible(heading, clip);
        }
    }
}

// Assert relationships in the actual paint output, rather than reproducing
// the layout algorithm or fixing all widget coordinates in a golden file.
fn assert_toolbar_run(
    output: &egui::FullOutput,
    labels: &[&str],
    screen: egui::Rect,
    scale: f32,
) -> egui::Rect {
    let mut bounds = egui::Rect::NOTHING;
    let mut previous: Option<&egui::epaint::TextShape> = None;
    let baseline = |text: &egui::epaint::TextShape| {
        let row = &text.galley.rows[0];
        text.pos.y + row.pos.y + row.glyphs[0].pos.y
    };
    for label in labels {
        let (text, clip) = painted_text(output, label);
        let ink = text.visual_bounding_rect();
        assert_eq!(text.galley.rows.len(), 1, "single-line control: {label}");
        assert_vertical_ink_visible(text, clip);
        assert!(
            screen.contains_rect(ink) && clip.contains_rect(ink),
            "toolbar text must fit: label={label}, ink={ink:?}, clip={clip:?}, screen={screen:?}"
        );
        if let Some(previous) = previous {
            let previous_ink = previous.visual_bounding_rect();
            if ink.left() > previous_ink.left() {
                assert!(
                    (baseline(text) - baseline(previous)).abs() <= 1.0 / scale,
                    "same-row toolbar baselines: {} -> {label}",
                    previous.galley.text()
                );
                assert!(previous_ink.right() < ink.left(), "no overlap: {label}");
            } else {
                assert!(
                    previous_ink.bottom() < ink.top(),
                    "controls must retain reading order when wrapping: {} -> {label}",
                    previous.galley.text()
                );
            }
        }
        bounds = bounds.union(ink);
        previous = Some(text);
    }
    bounds
}

#[test]
fn top_toolbar_geometry_preserves_order_baselines_and_query_space() {
    let scope = test_settings_scope("top-toolbar-geometry");
    let mut app = scope.app(test_root("top-toolbar-geometry-root"), 30, String::new());
    reset_index_request_state_for_test(&mut app);
    // These are the reviewed existing surface order, deliberately independent
    // of top_action_labels() so a renderer reorder cannot change the oracle.
    let filters = [
        "Use FileList",
        "Regex",
        "Ignore Case",
        "Use Ignore List",
        "Files",
        "Folders",
        "Follow links",
        "Preview",
    ];
    let actions = [
        "Open / Execute",
        "Copy Path(s)",
        "Clear Selected",
        "File List...",
        "Index...",
        "Presets...",
        "Help",
    ];
    for size in [egui::vec2(640.0, 400.0), egui::vec2(1200.0, 800.0)] {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for theme in [ThemeMode::Light, ThemeMode::Dark] {
                let ctx = typography_context(scale, 14.0, 0.0);
                render_theme::apply_theme(&ctx, theme);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let mut output = egui::FullOutput::default();
                for _ in 0..4 {
                    output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ui| crate::app::render_panels::render_top_panel(&mut app, ui),
                    );
                }
                let filters = assert_toolbar_run(&output, &filters, screen, scale);
                let actions = assert_toolbar_run(&output, &actions, screen, scale);
                let root_actions = assert_toolbar_run(
                    &output,
                    &["Browse...", "Set as default", "Manage list"],
                    screen,
                    scale,
                );
                assert!(
                    root_actions.bottom() < filters.top(),
                    "filters must remain below Root actions: {root_actions:?}, {filters:?}"
                );
                let query = ctx
                    .read_response(app.shell.ui.query_input_id)
                    .expect("query response")
                    .rect;
                assert!(
                    screen.contains_rect(query),
                    "query stays visible: {query:?}"
                );
                assert!(filters.bottom() < query.top() && query.bottom() < actions.top(),
                    "filters, query, actions retain vertical order: {filters:?}, {query:?}, {actions:?}");
                if size.x == 640.0 {
                    app.shell.runtime.pinned_paths.insert(test_root("pin"));
                    let mut output = egui::FullOutput::default();
                    for _ in 0..4 {
                        output = ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                ..Default::default()
                            },
                            |ui| crate::app::render_panels::render_top_panel(&mut app, ui),
                        );
                    }
                    app.shell.runtime.pinned_paths.clear();
                    assert_toolbar_run(
                        &output,
                        &[
                            "Open selected (1)",
                            "Copy selected (1)",
                            "Pinned (1)...",
                            "Clear Selected",
                            "File List...",
                            "Index...",
                            "Presets...",
                            "Help",
                        ],
                        screen,
                        scale,
                    );
                    let (first, _) = painted_text(&output, "Open selected (1)");
                    let (last, _) = painted_text(&output, "Help");
                    assert!(
                        last.pos.y > first.pos.y,
                        "narrow case must exercise wrapping"
                    );
                }
            }
        }
    }
}

#[test]
fn root_selector_preserves_vertical_glyph_ink_across_font_metrics_and_dpi() {
    let root = test_root("typography-Ågj-日本語");
    fs::create_dir_all(&root).expect("fixture root");
    let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for size in [14.0, 22.0] {
            for offset in [-4.0, 0.0, 4.0] {
                let ctx = typography_context(scale, size, offset);
                let mut output = egui::FullOutput::default();
                for _ in 0..3 {
                    output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1200.0, 800.0),
                            )),
                            ..Default::default()
                        },
                        |ui| crate::app::render_panels::render_top_panel(&mut app, ui),
                    );
                }
                let (text, clip) = painted_text(&output, &app.root_display_text());
                assert_vertical_ink_visible(text, clip);
                assert!((text.visual_bounding_rect().center().y - clip.center().y).abs() <= 1.0 / scale,
                    "root text must be centered in its button: scale={scale}, size={size}, offset={offset}");
                let (browse, _) = painted_text(&output, "Browse...");
                assert!(clip.right() < browse.pos.x, "root must stay before actions");
            }
        }
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn selectable_path_rows_preserve_ink_and_parent_clip_across_font_metrics_and_dpi() {
    let label = format!("C:\\Ågj_日本語\\{}", "long-path-".repeat(20));
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for size in [14.0, 22.0] {
            for offset in [-4.0, 0.0, 4.0] {
                let ctx = typography_context(scale, size, offset);
                let mut row = egui::Rect::NOTHING;
                let mut parent_clip = egui::Rect::NOTHING;
                let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let mut clip = ui.clip_rect();
                    clip.max.x = 160.0;
                    ui.set_clip_rect(clip);
                    parent_clip = ui.clip_rect();
                    row = FlistWalkerApp::selectable_row(ui, true, &label).rect;
                });
                let (text, clip) = painted_text(&output, &label);
                assert_vertical_ink_visible(text, clip);
                assert!(row.contains_rect(clip), "keep horizontal row clipping");
                assert!(
                    parent_clip.contains_rect(clip),
                    "honor scroll viewport clipping"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn regression_multiline_root_keeps_query_visible_and_preserves_the_path() {
    let root = test_root(&format!("multiline-root-{}end", "x\n".repeat(40)));
    fs::create_dir_all(&root).expect("create valid POSIX directory with newlines");
    let mut app = FlistWalkerApp::new(root.clone(), 30, String::new());
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0));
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
    let query = ctx
        .read_response(app.shell.ui.query_input_id)
        .expect("query response");
    assert!(
        screen.contains_rect(query.rect),
        "Root must not push the query out of the client area: {:?}",
        query.rect
    );
    let expected_label = app.root_display_text().replace('\n', "\\n");
    let (text, clip) = painted_text(&output, &expected_label);
    assert_eq!(text.galley.rows.len(), 1);
    assert_vertical_ink_visible(text, clip);
    assert_eq!(app.shell.runtime.root, root, "escape display text only");
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_offscreen_selectable_rows_do_not_fill_the_text_layout_cache() {
    for count in [100, 10_000] {
        let ctx = typography_context(1.0, 14.0, 0.0);
        for scale in [1.0, 1.5] {
            ctx.set_pixels_per_point(scale);
            for offset in [0.0, count as f32 * 10.0] {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(640.0, 400.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .vertical_scroll_offset(offset)
                            .show(ui, |ui| {
                                for index in 0..count {
                                    FlistWalkerApp::selectable_row(
                                        ui,
                                        false,
                                        &format!("C:\\Ågj_日本語\\root-{index:05}"),
                                    );
                                }
                            });
                    },
                );
                let cached = ctx.fonts_mut(|fonts| fonts.num_galleys_in_cache());
                assert!(
                    cached < 64,
                    "only viewport-sized text should be laid out, including after DPI changes: \
                 count={count}, scale={scale}, offset={offset}, cached={cached}, shapes={}",
                    output.shapes.len()
                );
            }
        }
    }
}

#[test]
fn selectable_row_heights_stay_stable_for_labels_and_font_overrides() {
    let ctx = typography_context(1.25, 14.0, -4.0);
    for override_font in [None, Some(egui::FontId::proportional(28.0))] {
        ctx.all_styles_mut(|style| style.override_font_id = override_font.clone());
        let labels = ["plain", "Ågj_日本語", "line\r\nbreak", ""];
        let mut heights = Vec::new();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for label in labels {
                heights.push(
                    FlistWalkerApp::selectable_row(ui, false, label)
                        .rect
                        .height(),
                );
            }
        });
        assert!(heights.iter().all(|height| *height == heights[0]));
        for label in &labels[..3] {
            let label = crate::app::render::single_line_display_text(label);
            let (text, clip) = painted_text(&output, &label);
            assert_eq!(text.galley.rows.len(), 1);
            assert_vertical_ink_visible(text, clip);
        }
    }
}

#[test]
fn results_header_controls_align_with_shown_text_across_fonts_and_dpi() {
    let scope = test_settings_scope("results-header-alignment");
    let mut app = scope.app(
        test_root("results-header-alignment-root"),
        30,
        String::new(),
    );
    reset_index_request_state_for_test(&mut app);
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for size in [14.0, 22.0] {
            for offset in [-4.0, 0.0, 4.0] {
                let ctx = typography_context(scale, size, offset);
                ctx.all_styles_mut(|style| {
                    style
                        .text_styles
                        .insert(egui::TextStyle::Body, egui::FontId::proportional(size));
                    style.text_styles.insert(
                        egui::TextStyle::Heading,
                        egui::FontId::proportional(size + 4.0),
                    );
                });
                let mut output = egui::FullOutput::default();
                for _ in 0..3 {
                    output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1400.0, 800.0),
                            )),
                            ..Default::default()
                        },
                        |ui| crate::app::render_panels::render_results_list(&mut app, ui),
                    );
                }
                let (shown, _) = painted_text(&output, "0 shown");
                let baseline = |text: &egui::epaint::TextShape| {
                    let row = &text.galley.rows[0];
                    text.pos.y + row.pos.y + row.glyphs[0].pos.y
                };
                for label in ["Sorted by", "Score", "Scope", "Shown results"] {
                    let (text, clip) = painted_text(&output, label);
                    assert!((baseline(text) - baseline(shown)).abs() <= 1.0 / scale,
                        "Results controls must share shown-text baseline: label={label}, scale={scale}, size={size}, offset={offset}, shown={}, actual={}, shown_pos={:?}, text_pos={:?}", baseline(shown), baseline(text), shown.pos, text.pos);
                    assert_vertical_ink_visible(text, clip);
                    if matches!(label, "Score" | "Shown results") {
                        let arrow = output
                            .shapes
                            .iter()
                            .filter_map(|shape| match &shape.shape {
                                egui::Shape::Path(path)
                                    if path.closed && path.points.len() == 3 =>
                                {
                                    Some(egui::Rect::from_points(&path.points))
                                }
                                _ => None,
                            })
                            .filter(|arrow| {
                                arrow.left() >= clip.right()
                                    && (arrow.center().y - text.visual_bounding_rect().center().y)
                                        .abs()
                                        < 20.0
                            })
                            .min_by(|a, b| a.left().total_cmp(&b.left()))
                            .expect("dropdown arrow");
                        assert!((text.visual_bounding_rect().center().y - arrow.center().y).abs() <= 1.0 / scale,
                            "dropdown ink and arrow centers: label={label}, scale={scale}, size={size}, offset={offset}, ink={:?}, arrow={arrow:?}", text.visual_bounding_rect());
                    }
                }
            }
        }
    }
}

#[test]
fn ordinary_buttons_keep_a_common_baseline_and_center_cap_height() {
    let scope = test_settings_scope("button-ink-baseline");
    let app = scope.app(test_root("button-ink-baseline"), 30, String::new());
    for (scale, offset) in [(1.0, -4.0), (1.25, 0.0), (2.0, 4.0)] {
        let ctx = typography_context(scale, 16.0, offset);
        let mut center = 0.0;
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.horizontal(|ui| {
                center = app.dialog_button(ui, "H", false).rect.center().y;
                app.dialog_button(ui, "Apply", true);
            });
        });
        let (cap, _) = painted_text(&output, "H");
        let (apply, clip) = painted_text(&output, "Apply");
        assert!(
            (cap.visual_bounding_rect().center().y - center).abs() <= 1.0 / scale,
            "ordinary cap ink at scale {scale} offset {offset}: {:?}, center={center}",
            cap.visual_bounding_rect()
        );
        assert!(
            (cap.pos.y - apply.pos.y).abs() <= 1.0 / scale,
            "different baselines"
        );
        assert_vertical_ink_visible(apply, clip);
    }
}

#[test]
fn toolbar_menus_share_baseline_even_with_font_offset() {
    let scope = test_settings_scope("auto-update-ink");
    let mut app = scope.app(test_root("auto-update-ink"), 30, String::new());
    for (scale, offset) in [(1.0, -4.0), (1.25, 0.0), (2.0, 4.0)] {
        let ctx = typography_context(scale, 16.0, offset);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 800.0));
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    crate::app::render_panels::render_top_panel(&mut app, ui);
                },
            );
        }
        assert_toolbar_run(&output, &["File List...", "Index..."], screen, scale);
        let (text, _) = painted_text(&output, "Index...");
        let ink = text.visual_bounding_rect();
        let frame = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.contains(ink.center()) => Some(r.rect),
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap();
        assert!(frame.contains_rect(ink), "ink={ink:?} button={frame:?}");
        assert!(
            (frame.center().y - ink.center().y).abs() * scale <= 1.5,
            "ink={ink:?} button={frame:?}"
        );
    }
}

#[test]
fn tab_menu_protection_blocks_middle_click_and_shortcut_until_unprotected() {
    let scope = test_settings_scope("protect-menu");
    let mut app = scope.app(test_root("protect-menu").join("Reports"), 30, String::new());
    app.create_new_tab();
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, events| {
        let output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                render_tabs::render_tab_bar(app, ui);
            },
        );
        app.dispatch_render_commands(&ctx);
        output
    };
    let click = |app: &mut FlistWalkerApp, pos, button| {
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    };
    frame(&mut app, vec![]);
    for (label, protected) in [("Protect tab", true), ("Unprotect tab", false)] {
        let output = frame(&mut app, vec![]);
        let title = painted_text(&output, "Reports")
            .0
            .visual_bounding_rect()
            .center();
        click(&mut app, title, egui::PointerButton::Secondary);
        frame(&mut app, vec![]);
        let menu = frame(&mut app, vec![]);
        let ink = painted_text(&menu, label).0.visual_bounding_rect();
        let lock = menu
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Path(p)
                    if p.points.len() > 8
                        && p.points.iter().all(|pt| {
                            pt.x < ink.left()
                                && pt.x > ink.left() - 30.
                                && (pt.y - ink.center().y).abs() < 12.
                        }) =>
                {
                    Some(&p.points)
                }
                _ => None,
            })
            .expect("lock next to caption");
        assert_eq!(lock.first().unwrap().y == lock.last().unwrap().y, protected);
        let item = if protected { lock[0] } else { ink.center() };
        click(&mut app, item, egui::PointerButton::Primary);
        assert_eq!(app.shell.tabs.get(0).unwrap().protected, protected);
        app.switch_to_tab_index(0);
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        let title = painted_text(&output, "Reports")
            .0
            .visual_bounding_rect()
            .center();
        click(&mut app, title, egui::PointerButton::Middle);
        if protected {
            assert_eq!(app.shell.tabs.len(), 2);
            run_shortcuts_frame(
                &mut app,
                false,
                vec![egui::Event::Key {
                    key: egui::Key::W,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: gui_shortcut_modifiers(false),
                }],
            );
            assert_eq!(app.shell.tabs.len(), 2);
        }
    }
    assert_eq!(app.shell.tabs.len(), 1);
}

#[test]
fn depth_popup_owns_numeric_editor_keys_until_closed() {
    use egui::{Event, Key, Modifiers};
    for pin in [false, true] {
        let settings = test_settings_scope("depth-popup");
        let root = test_root("depth-popup");
        let mut app = settings.app(root.clone(), 20, "visible".into());
        let visible = root.join("visible.txt");
        let hidden = root.join("hidden.txt");
        app.shell.runtime.committed_for_test_mut().results = vec![(visible.clone(), 1.0)];
        app.shell.runtime.committed_for_test_mut().current_row = Some(0);
        if pin {
            app.shell.runtime.pinned_paths.insert(hidden.clone());
        }
        app.shell.runtime.emacs_keybindings_enabled = true;
        let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
        app.shell.worker_bus.action.tx = tx;
        let ctx = egui::Context::default();
        let frame = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| app.run_ui_frame(ui),
            )
        };
        let click = |app: &mut FlistWalkerApp, label: &str| {
            frame(app, vec![]);
            let output = frame(app, vec![]);
            let pos = painted_text(&output, label)
                .0
                .visual_bounding_rect()
                .center();
            for pressed in [true, false] {
                frame(
                    app,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        let key = |key, modifiers| Event::Key {
            key,
            modifiers,
            pressed: true,
            repeat: false,
            physical_key: None,
        };
        let before = app.shell.indexing.next_request_id;
        click(&mut app, "Depth: All");
        click(&mut app, "Unlimited");
        assert_eq!(app.shell.ui.max_depth_draft, 1);
        click(&mut app, "1");
        frame(&mut app, vec![Event::Text("2".into())]);
        assert_eq!(app.shell.ui.max_depth_draft, 2);
        for (code, modifiers) in [
            (Key::Enter, Modifiers::NONE),
            (Key::Enter, Modifiers::SHIFT),
            (Key::J, emacs_shortcut_modifiers(false)),
            (Key::M, emacs_shortcut_modifiers(false)),
            (Key::Tab, Modifiers::NONE),
        ] {
            let release = Event::Key {
                key: code,
                modifiers,
                pressed: false,
                repeat: false,
                physical_key: None,
            };
            frame(&mut app, vec![key(code, modifiers), release]);
            assert!(rx.try_recv().is_err(), "unexpected action for {code:?}");
            assert_eq!(app.shell.runtime.pinned_paths.len(), usize::from(pin));
        }
        click(&mut app, "Cancel");
        assert_eq!(app.shell.runtime.max_depth.value(), None);
        assert_eq!(app.shell.indexing.next_request_id, before);
        frame(&mut app, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(
            rx.try_recv().unwrap().paths,
            vec![if pin { hidden } else { visible }]
        );
        assert!(rx.try_recv().is_err());

        click(&mut app, "Depth: All");
        click(&mut app, "Unlimited");
        click(&mut app, "Apply");
        assert_eq!(app.shell.runtime.max_depth.value(), Some(1));
        assert_eq!(app.shell.indexing.next_request_id, before + 1);
    }
}

#[test]
fn toolbar_execute_rejects_a_row_repainted_while_pressed() {
    let settings = test_settings_scope("execute-press");
    let root = test_root("execute-press");
    let mut app = settings.app(root.clone(), 1, String::new());
    app.shell.runtime.committed_for_test_mut().results = vec![(root.join("a.txt"), 0.)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    let (tx, actions) = bounded_request_channel::<ActionRequest>(2);
    app.shell.worker_bus.action.tx = tx;
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 800.),
                )),
                events,
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        )
    };
    frame(&mut app, vec![]);
    let output = frame(&mut app, vec![]);
    let pos = painted_text(&output, "Open / Execute")
        .0
        .visual_bounding_rect()
        .center();
    let button = |pressed| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    frame(&mut app, button(true));
    let replacement = root.join("b.txt");
    app.shell.runtime.committed_for_test_mut().results = vec![(replacement.clone(), 0.)];
    frame(&mut app, vec![]);
    frame(&mut app, button(false));
    assert!(
        actions.try_recv().is_err(),
        "replacement dispatched on release"
    );
    frame(&mut app, button(true));
    frame(&mut app, button(false));
    assert_eq!(actions.try_recv().unwrap().paths, vec![replacement]);
    assert!(actions.try_recv().is_err());
}

#[test]
fn tab_menu_grid_keeps_cells_stable_and_edits_only_its_owner() {
    let scope = test_settings_scope("tab-menu-grid");
    for (scale, offset, dark) in [(1.0, -3.0, false), (1.25, 0.0, true), (2.0, 3.0, false)] {
        let mut app = scope.app(
            test_root("tab-menu-grid").join("Reports"),
            30,
            String::new(),
        );
        app.create_new_tab();
        let active = app.current_tab_id();
        let ctx = typography_context(scale, 16.0, offset);
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        let frame = |app: &mut FlistWalkerApp, events| {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640., 480.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    render_tabs::render_tab_bar(app, ui);
                },
            );
            app.dispatch_render_commands(&ctx);
            output
        };
        let click = |app: &mut FlistWalkerApp, pos, button| {
            for pressed in [true, false] {
                frame(
                    app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        frame(&mut app, vec![]);
        let mut previous = None;
        let choices = TabAccentColor::ALL
            .map(Some)
            .into_iter()
            .chain([None])
            .collect::<Vec<_>>();
        for &choice in &choices {
            let output = frame(&mut app, vec![]);
            let title = painted_text(&output, "Reports")
                .0
                .visual_bounding_rect()
                .center();
            click(&mut app, title, egui::PointerButton::Secondary);
            frame(&mut app, vec![]);
            let menu = frame(&mut app, vec![]);
            let button = |label: &str| {
                let (text, clip) = painted_text(&menu, label);
                let ink = text.visual_bounding_rect();
                assert!(clip.contains_rect(ink), "{label} {ink:?} {clip:?}");
                let rect = menu
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(r) if r.rect.contains(ink.center()) && r.fill.a() > 0 => {
                            Some(r)
                        }
                        _ => None,
                    })
                    .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
                    .unwrap();
                assert!(
                    rect.rect.contains_rect(ink),
                    "{label} {ink:?} {:?}",
                    rect.rect
                );
                // Align the cap height. Descenders such as the g in Magenta
                // must not shift the whole caption above its neighbors.
                let font = text.galley.job.sections[0].format.font_id.clone();
                let cap_y = ctx.fonts_mut(|fonts| {
                    fonts
                        .layout_no_wrap("H".into(), font, egui::Color32::WHITE)
                        .mesh_bounds
                        .center()
                        .y
                });
                assert!(
                    (rect.rect.center().y - (text.pos.y + cap_y)).abs() * scale <= 1.,
                    "{label} {ink:?} {:?}",
                    rect.rect
                );
                rect
            };
            let cells = choices
                .iter()
                .map(|c| button(c.map_or("No color", TabAccentColor::label)))
                .collect::<Vec<_>>();
            for labels in [
                ["Teal", "Indigo", "Azure"],
                ["Amber", "Olive", "Emerald"],
                ["Crimson", "Magenta", "No color"],
            ] {
                assert_toolbar_run(
                    &menu,
                    &labels,
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640., 480.)),
                    scale,
                );
            }
            let first = cells[0].rect;
            let protection = button("Protect tab").rect;
            assert!(
                (protection.left() - first.left()).abs() < 1.
                    && (protection.right() - cells[2].rect.right()).abs() < 1.
            );
            assert!(protection.bottom() < first.top());
            for (i, cell) in cells.iter().enumerate() {
                assert!(
                    (cell.rect.size() - first.size()).length() < 1.,
                    "{i} {:?} {first:?}",
                    cell.rect
                );
                assert!((cell.rect.left() - cells[i % 3].rect.left()).abs() < 1.);
                assert!((cell.rect.top() - cells[i / 3 * 3].rect.top()).abs() < 1.);
                assert!(cells[..i]
                    .iter()
                    .all(|other| !other.rect.intersects(cell.rect)));
                let selected = app.shell.tabs.get(0).unwrap().tab_accent == choices[i];
                assert_eq!(cell.stroke.width >= 2., selected);
                let check = menu.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Path(p)
                        if p.points.len() == 3
                            && p.points.iter().all(|pt| cell.rect.contains(*pt)) =>
                    {
                        Some(&p.points)
                    }
                    _ => None,
                });
                assert_eq!(check.is_some(), selected);
                if let Some(points) = check {
                    let ink =
                        painted_text(&menu, choices[i].map_or("No color", TabAccentColor::label))
                            .0
                            .visual_bounding_rect();
                    assert!(
                        points.iter().all(|p| p.x + 3. < ink.left()),
                        "check overlaps {ink:?}"
                    );
                }
            }
            let geometry = cells.iter().map(|cell| cell.rect).collect::<Vec<_>>();
            if let Some(prev) = previous {
                assert_eq!(geometry, prev);
            }
            let idx = choices.iter().position(|c| *c == choice).unwrap();
            click(
                &mut app,
                geometry[idx].center(),
                egui::PointerButton::Primary,
            );
            previous = Some(geometry);
            assert_eq!(app.shell.tabs.get(0).unwrap().tab_accent, choice);
            assert_eq!(app.current_tab_id(), active);
            assert_eq!(app.shell.tabs.get(1).unwrap().tab_accent, None);
            assert!(!egui::Popup::is_any_open(&ctx));
        }
    }
}

#[test]
fn tab_menu_commands_follow_tab_identity_across_reorder_and_close() {
    use crate::app::render::{RenderCommand, RenderTabBarCommand};
    let scope = test_settings_scope("tab-menu-owner");
    let mut app = scope.app(test_root("tab-menu-owner"), 30, String::new());
    let tab_id = app.current_tab_id().unwrap();
    app.create_new_tab();
    let ctx = egui::Context::default();
    let command =
        |accent| RenderCommand::TabBar(RenderTabBarCommand::SetTabAccent { tab_id, accent });
    app.queue_render_command(command(Some(TabAccentColor::Azure)));
    app.move_tab(0, 1);
    app.dispatch_render_commands(&ctx);
    assert_eq!(
        app.shell.tabs.get(1).unwrap().tab_accent,
        Some(TabAccentColor::Azure)
    );
    assert_eq!(app.shell.tabs.get(0).unwrap().tab_accent, None);
    app.queue_render_command(command(None));
    app.close_tab_index(1);
    app.create_new_tab();
    app.set_tab_accent(1, Some(TabAccentColor::Amber));
    app.dispatch_render_commands(&ctx);
    assert_eq!(
        app.shell.tabs.get(1).unwrap().tab_accent,
        Some(TabAccentColor::Amber)
    );
}

#[test]
fn tab_drag_uses_title_press_and_release_even_without_intermediate_motion_frame() {
    swift_tab_drag(Some(0), None);
}

#[test]
fn tab_drag_handles_a_whole_gesture_in_one_frame() {
    swift_tab_drag(None, None);
}

#[test]
fn tab_drag_owns_the_press_when_motion_arrives_before_the_first_paint() {
    for moves in [1, 2] {
        swift_tab_drag(Some(moves), None);
    }
}

#[test]
fn tab_drag_rejects_focus_loss_and_mixed_buttons() {
    swift_tab_drag(Some(0), Some(egui::Event::WindowFocused(false)));
    swift_tab_drag(
        None,
        Some(egui::Event::PointerButton {
            pos: egui::pos2(10., 10.),
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }),
    );
}

fn swift_tab_drag(moves_before_split: Option<usize>, interruption: Option<egui::Event>) {
    let scope = test_settings_scope("swift-tab-drag");
    let mut app = scope.app(
        test_root("swift-tab-drag").join("Reports"),
        30,
        String::new(),
    );
    app.create_new_tab();
    app.set_tab_accent(0, Some(TabAccentColor::Olive));
    let owner = app.shell.tabs.get(0).unwrap().id;
    app.set_tab_protected(owner, true);
    let active = app.shell.tabs.get(1).unwrap().id;
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, events| {
        let output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                render_tabs::render_tab_bar(app, ui);
            },
        );
        app.dispatch_render_commands(&ctx);
        output
    };
    frame(&mut app, vec![]);
    let out = frame(&mut app, vec![]);
    let start = painted_text(&out, "Reports")
        .0
        .visual_bounding_rect()
        .center();
    let end = ctx
        .data(|d| d.get_temp::<render_tabs::TabBarRenderProbe>(egui::Id::new("tab-bar-probe")))
        .unwrap()
        .last_tab
        .unwrap()
        .center();
    let event = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut events = vec![egui::Event::PointerMoved(start), event(start, true)];
    if let Some(count) = moves_before_split {
        // The first frame can end at the press, between titles, or over the
        // other tab. The release and subsequent hover share the next frame.
        let moves = [start.lerp(end, 0.5), end];
        events.extend(moves.into_iter().take(count).map(egui::Event::PointerMoved));
        frame(&mut app, std::mem::take(&mut events));
    }
    let expected = usize::from(interruption.is_none());
    events.extend(interruption);
    events.extend([
        egui::Event::PointerMoved(end),
        event(end, false),
        egui::Event::PointerMoved(start),
    ]);
    frame(&mut app, events);
    assert_eq!(app.shell.tabs.get(expected).unwrap().id, owner);
    assert!(app.shell.tabs.get(expected).unwrap().protected);
    assert_eq!(
        app.shell.tabs.get(expected).unwrap().tab_accent,
        Some(TabAccentColor::Olive)
    );
    assert_eq!(
        app.shell
            .tabs
            .get(app.shell.tabs.active_tab_index())
            .unwrap()
            .id,
        active
    );
    assert!(app.shell.ui.tab_drag_state.is_none());
}

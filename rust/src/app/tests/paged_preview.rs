use super::*;
use crate::app::paged_preview_flow::PreviewAction;
use crate::ui_model::{PagedTextPreview, PreviewPageError, PreviewPageState};

fn settle_preview(app: &mut FlistWalkerApp) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.shell.worker_bus.preview.in_progress {
        app.poll_preview_response();
        assert!(Instant::now() < deadline, "preview worker did not settle");
        thread::yield_now();
    }
}

#[test]
fn gui_preview_renders_worker_prepared_local_timestamps() {
    fn contains_text(shape: &egui::Shape, label: &str) -> bool {
        match shape {
            egui::Shape::Text(text) => text.galley.text() == label,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| contains_text(shape, label)),
            _ => false,
        }
    }
    let (mut app, ctx, root) = preview_focus_fixture("preview-local-time-render");
    let document = app.paged_preview_for_current().expect("worker document");
    let labels: Vec<_> = document
        .header
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("Created:") || line.starts_with("Updated:"))
        .collect();
    assert_eq!(labels.len(), 2);
    assert!(labels.iter().all(|line| line == "Created: <unavailable>"
        || line.contains(" UTC+")
        || line.contains(" UTC-")));
    for width in [640.0, 1100.0] {
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| app.run_ui_frame(ui),
            );
        }
        for label in &labels {
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|shape| contains_text(&shape.shape, label)),
                "{width}px: missing {label}"
            );
        }
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn gui_initial_body_errors_keep_file_information_and_reload_updates_it() {
    let root = test_root("preview-file-information");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.bin");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::file());
    for (body, size, reason) in [
        (&b"\0binary"[..], "7 B", PreviewPageError::Binary),
        (&b""[..], "0 B", PreviewPageError::Empty),
    ] {
        fs::write(&path, body).expect("write fixture");
        if app.initial_preview_reload_available() {
            app.apply_preview_action(PreviewAction::Reload);
        } else {
            app.reload_paged_preview();
        }
        settle_preview(&mut app);
        assert!(app.initial_preview_reload_available());
        assert_eq!(app.paged_preview_view.error, Some(reason));
        let preview = &app.shell.runtime.preview;
        assert!(
            preview.contains(&format!("File: {}", path.display())),
            "{preview}"
        );
        assert!(preview.contains(&format!("Size: {size}")), "{preview}");
        assert!(preview.contains("Created:"), "{preview}");
        assert!(preview.contains("Updated:"), "{preview}");
        assert!(
            preview.contains(super::super::paged_preview_flow::page_error_label(reason)),
            "{preview}"
        );
    }
    fs::write(&path, "text after reload\n").expect("replace fixture");
    app.reload_paged_preview();
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current()
            .expect("text document")
            .body(),
        "text after reload\n"
    );
    fs::remove_file(&path).expect("delete fixture");
    app.reload_paged_preview();
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_view.error,
        Some(PreviewPageError::NotFound)
    );
    let preview = &app.shell.runtime.preview;
    assert!(preview.contains("Size: <unavailable>"), "{preview}");
    assert!(preview.contains("Created: <unavailable>"), "{preview}");
    assert!(preview.contains("Updated: <unavailable>"), "{preview}");
    assert!(!preview.contains("text after reload"));
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_paged_preview_loads_initial_and_more_without_duplication() {
    let root = test_root("paged-preview-gui");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.txt");
    let body = (1..=601)
        .map(|index| format!("line {index}\n"))
        .collect::<String>();
    fs::write(&path, &body).expect("create fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::file());
    app.request_preview_for_current();
    settle_preview(&mut app);
    let first = app.paged_preview_for_current().expect("first document");
    assert_eq!(first.line_count(), 100);
    assert_eq!(first.state(), PreviewPageState::More);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let second = app.paged_preview_for_current().expect("second document");
    assert_eq!(second.line_count(), 600);
    assert_eq!(second.line(100), Some("line 101"));
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let final_page = app.paged_preview_for_current().expect("final document");
    assert_eq!(final_page.body(), body);
    assert_eq!(final_page.state(), PreviewPageState::Eof);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_paged_preview_failed_more_keeps_prior_document_and_requires_reload() {
    let root = test_root("paged-preview-late-binary");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.txt");
    let mut input = "safe\n".repeat(100).into_bytes();
    input.extend_from_slice(b"\0binary\n");
    fs::write(&path, input).expect("create fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::file());
    app.request_preview_for_current();
    settle_preview(&mut app);
    let before = app
        .paged_preview_for_current()
        .expect("first document")
        .body()
        .to_owned();
    app.request_paged_preview_more();
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current()
            .expect("retained document")
            .body(),
        before
    );
    assert_eq!(app.paged_preview_view.error, Some(PreviewPageError::Binary));
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_view.error, Some(PreviewPageError::Binary));
    assert_eq!(
        app.shell.runtime.preview_page_error,
        Some(PreviewPageError::Binary)
    );
    app.request_paged_preview_more();
    assert!(!app.shell.worker_bus.preview.in_progress);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_preview_navigation_keeps_one_worker_request_and_only_latest_pending_target() {
    let root = test_root("paged-preview-latest-only");
    fs::create_dir_all(&root).expect("create root");
    let paths = (0..3)
        .map(|index| root.join(format!("{index}.txt")))
        .collect::<Vec<_>>();
    for path in &paths {
        fs::write(path, "content").expect("write fixture");
    }
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results =
        paths.iter().cloned().map(|path| (path, 0.0)).collect();
    for path in &paths {
        app.set_entry_kind(path, EntryKind::file());
    }
    let (request_tx, request_rx) = std::sync::mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = request_tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    for row in 0..3 {
        app.shell.runtime.committed_for_test_mut().current_row = Some(row);
        app.request_preview_for_current();
    }
    let first = request_rx.try_recv().expect("first dispatched");
    assert_eq!(first.path, paths[0]);
    assert!(request_rx.try_recv().is_err());
    assert_eq!(
        app.shell
            .worker_bus
            .preview
            .latest_request
            .as_ref()
            .map(|request| request.path.as_path()),
        Some(paths[2].as_path())
    );
    assert_eq!(
        app.preview_request_tab(first.request_id),
        Some(app.current_tab_id().unwrap())
    );
    app.apply_background_preview_response(PreviewResponse {
        canceled: true,
        request_id: first.request_id,
        path: paths[0].clone(),
        preview: String::new(),
        document: None,
        page_error: None,
        is_more: false,
    });
    let latest = request_rx
        .try_recv()
        .expect("latest dispatched after first settles");
    assert_eq!(latest.path, paths[2]);
    assert!(request_rx.try_recv().is_err());
    assert!(app.shell.worker_bus.preview.latest_request.is_none());
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_preview_copy_layout_contains_only_body_and_color_toggle_preserves_text() {
    let root = test_root("paged-preview-copy-layout");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.rs");
    fs::write(&path, "fn main() { println!(\"日本語\"); }\n").expect("write fixture");
    let document = PagedTextPreview::initial(&path, &|| false).expect("preview");
    let ctx = egui::Context::default();
    let mut colored = None;
    let mut plain = None;
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        colored = Some(crate::app::render_panels::preview_line_job(
            &document, 0, true, ui,
        ));
        plain = Some(crate::app::render_panels::preview_line_job(
            &document, 0, false, ui,
        ));
    });
    let colored = colored.expect("colored job");
    let plain = plain.expect("plain job");
    assert_eq!(colored.text, document.line(0).unwrap());
    assert_eq!(plain.text, colored.text);
    assert!(
        !colored.text.starts_with("    1"),
        "line number must be a separate nonselectable label"
    );
    assert!(colored.sections.len() > 1);
    assert_eq!(plain.sections.len(), 1);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_paged_preview_body_uses_the_cjk_primary_text_style() {
    let root = test_root("paged-preview-cjk-text-style");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.rs");
    fs::write(&path, "fn main() { let value = \"English 日本語\"; }\n").expect("write fixture");
    let document = PagedTextPreview::initial(&path, &|| false).expect("preview");
    let ctx = egui::Context::default();
    let mut body_font = None;
    let mut plain_fonts = None;
    let mut colored_fonts = None;
    let mut colored_section_count = None;
    let mut body_row_height = None;
    let mut preview_row_height = None;
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(18.0));
        ui.style_mut()
            .text_styles
            .insert(egui::TextStyle::Monospace, egui::FontId::monospace(12.0));
        body_font = Some(egui::TextStyle::Body.resolve(ui.style()));
        plain_fonts = Some(
            crate::app::render_panels::preview_line_job(&document, 0, false, ui)
                .sections
                .iter()
                .map(|section| section.format.font_id.clone())
                .collect::<Vec<_>>(),
        );
        let colored = crate::app::render_panels::preview_line_job(&document, 0, true, ui);
        colored_section_count = Some(colored.sections.len());
        colored_fonts = Some(
            colored
                .sections
                .iter()
                .map(|section| section.format.font_id.clone())
                .collect::<Vec<_>>(),
        );
        body_row_height = Some(ui.text_style_height(&egui::TextStyle::Body) + 4.0);
        preview_row_height = Some(crate::app::render_panels::preview_paged_row_height(ui));
    });
    let body_font = body_font.expect("body font");
    for (label, fonts) in [
        ("plain", plain_fonts.expect("plain fonts")),
        ("colored", colored_fonts.expect("colored fonts")),
    ] {
        assert!(
            !fonts.is_empty() && fonts.iter().all(|font| *font == body_font),
            "{label} mixed Japanese/Latin preview text must share the CJK-primary font metrics"
        );
    }
    assert!(
        colored_section_count.expect("colored section count") > 1,
        "syntax-highlighted preview must exercise multiple text sections"
    );
    assert_eq!(
        preview_row_height, body_row_height,
        "virtualized preview row height must use the same text style as its body"
    );
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_long_line_copy_layout_excludes_truncation_marker() {
    let root = test_root("paged-preview-long-line-copy");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("long.txt");
    fs::write(&path, format!("{}尾\n", "a".repeat(4_096))).expect("write fixture");
    let document = PagedTextPreview::initial(&path, &|| false).expect("preview");
    let ctx = egui::Context::default();
    let mut selected_body = None;
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        selected_body = Some(crate::app::render_panels::preview_line_job(
            &document, 0, false, ui,
        ));
    });
    let selected_body = selected_body.expect("body layout");
    assert_eq!(selected_body.text, "a".repeat(4_096));
    assert!(!selected_body.text.contains("truncated"));
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn background_more_failure_preserves_tab_document_and_error_is_tab_scoped() {
    let root = test_root("paged-preview-background-error");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.txt");
    fs::write(&path, "safe\n".repeat(101)).expect("write fixture");
    let document = Arc::new(PagedTextPreview::initial(&path, &|| false).expect("first page"));
    let original_body = document.body().to_owned();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.committed_for_test_mut().preview_document = Some(document);
    let first_tab_id = app.current_tab_id().expect("tab id");
    app.create_new_tab();
    let request_id = 70_001;
    let first_tab = app.shell.tabs.get_mut(0).expect("background tab");
    first_tab.pending_preview_request_id = Some(request_id);
    first_tab.preview_in_progress = true;
    app.bind_preview_request_to_tab(request_id, first_tab_id);
    app.apply_background_preview_response(PreviewResponse {
        request_id,
        path: path.clone(),
        preview: String::new(),
        document: None,
        page_error: Some(PreviewPageError::Binary),
        canceled: false,
        is_more: true,
    });
    let first_tab = app.shell.tabs.get(0).expect("background tab");
    assert_eq!(
        first_tab
            .result_state
            .committed
            .preview_document
            .as_ref()
            .map(|doc| doc.body()),
        Some(original_body.as_str())
    );
    app.switch_to_tab_index(0);
    assert_eq!(app.paged_preview_view.error, Some(PreviewPageError::Binary));
    assert_eq!(
        app.paged_preview_for_current()
            .expect("retained document")
            .body(),
        original_body
    );
    app.switch_to_tab_index(1);
    assert_eq!(app.paged_preview_view.error, None);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn preview_resident_budget_deduplicates_shared_documents_and_evicts_cold_tabs() {
    let root = test_root("paged-preview-resident-budget");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..4 {
        app.create_new_tab();
    }
    let mut documents = Vec::new();
    for index in 0..5 {
        let path = root.join(format!("{index}.txt"));
        fs::write(&path, "small\n").expect("write fixture");
        let mut document = PagedTextPreview::initial(&path, &|| false).expect("document");
        document.reserve_body_capacity_for_test(7 * 1024 * 1024);
        assert!(document.capacity_bytes() <= 8 * 1024 * 1024);
        documents.push(Arc::new(document));
    }
    app.shell
        .runtime
        .set_preview_document(Arc::clone(&documents[0]))
        .expect("active");
    for (index, document) in documents.iter().enumerate().skip(1) {
        app.shell
            .tabs
            .get_mut(index - 1)
            .expect("inactive tab")
            .result_state
            .committed
            .preview_document = Some(Arc::clone(document));
    }
    let counted = app.shell.tabs.preview_resident_bytes(
        app.shell.runtime.preview_document.as_ref(),
        None,
        &[],
    );
    assert!(counted > 32 * 1024 * 1024);
    assert!(app.enforce_preview_payload_budget(None, false));
    let after = app.shell.tabs.preview_resident_bytes(
        app.shell.runtime.preview_document.as_ref(),
        None,
        &[],
    );
    assert!(after <= 32 * 1024 * 1024);
    assert!(app.shell.tabs.iter().any(|tab| tab.preview_reload_pending));
    // The same allocation held by two tabs is counted once.
    let evicted_index = app
        .shell
        .tabs
        .iter()
        .position(|tab| tab.preview_reload_pending)
        .expect("evicted tab");
    app.shell
        .tabs
        .get_mut(evicted_index)
        .expect("evicted tab")
        .result_state
        .committed
        .preview_document = Some(Arc::clone(&documents[0]));
    let shared = app.shell.tabs.preview_resident_bytes(
        app.shell.runtime.preview_document.as_ref(),
        None,
        &[],
    );
    assert_eq!(shared, after);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn worker_input_capacity_participates_in_preview_admission_and_quiesces() {
    const MIB: usize = 1024 * 1024;
    let root = test_root("paged-preview-accounted-worker-input");
    fs::create_dir_all(&root).expect("create root");
    let mut documents = Vec::new();
    for index in 0..4 {
        let path = root.join(format!("{index}.txt"));
        fs::write(&path, "line\n").expect("write fixture");
        let mut document = PagedTextPreview::initial(&path, &|| false).expect("document");
        document.reserve_body_capacity_for_test(7 * MIB);
        assert!(document.capacity_bytes() <= 8 * MIB);
        documents.push(Arc::new(document));
    }
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell
        .runtime
        .set_preview_document(Arc::clone(&documents[0]))
        .expect("active");
    let mut reclaimer = TabResourceReclaimer::paused_for_test();
    let handle = reclaimer.preview_handle();
    app.shell.runtime.install_preview_retirement(handle.clone());
    handle
        .try_retire_preview(Arc::clone(&documents[1]))
        .expect("retire");
    let (tx, rx) = std::sync::mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    let request = |id: u64, document: &Arc<PagedTextPreview>| PreviewRequest {
        revalidate: false,
        request_id: id,
        path: document.header.path.clone(),
        is_dir: false,
        document: Some(Arc::clone(document)),
    };
    assert!(app
        .shell
        .worker_bus
        .preview
        .queue_request(request(81_001, &documents[2]))
        .unwrap_or_else(|_| panic!("send"))
        .is_none());
    let first = rx.try_recv().expect("first dispatched");
    assert_eq!(
        app.shell.worker_bus.preview.worker_input_document_bytes,
        documents[2].capacity_bytes()
    );
    let expected = documents[0].capacity_bytes()
        + documents[1].capacity_bytes()
        + documents[2].capacity_bytes()
        + 16 * MIB;
    assert_eq!(app.preview_accounted_payload_bytes(None, false), expected);
    assert!(app.enforce_preview_payload_budget(None, false));
    assert!(expected <= 96 * MIB);

    assert!(app
        .shell
        .worker_bus
        .preview
        .queue_request(request(81_002, &documents[3]))
        .unwrap_or_else(|_| panic!("queue latest"))
        .is_none());
    assert_eq!(
        app.shell.worker_bus.preview.worker_input_document_bytes,
        documents[2].capacity_bytes()
    );
    drop(first); // canceled/stale input can be released before terminal settlement.
    app.shell
        .worker_bus
        .preview
        .settle_response(81_001)
        .unwrap_or_else(|_| panic!("dispatch latest"));
    let second = rx.try_recv().expect("latest dispatched");
    assert_eq!(second.request_id, 81_002);
    assert_eq!(
        app.shell.worker_bus.preview.worker_input_document_bytes,
        documents[3].capacity_bytes()
    );
    assert_eq!(
        app.preview_accounted_payload_bytes(None, false),
        documents[0].capacity_bytes()
            + documents[1].capacity_bytes()
            + documents[3].capacity_bytes()
            + 16 * MIB
    );
    drop(second);
    app.shell
        .worker_bus
        .preview
        .settle_response(81_002)
        .unwrap_or_else(|_| panic!("settle canceled latest"));
    assert_eq!(app.shell.worker_bus.preview.worker_input_document_bytes, 0);
    assert!(reclaimer.drain_one_paused_for_test());
    assert_eq!(reclaimer.preview_retirement_bytes(), 0);
    assert_eq!(
        app.preview_accounted_payload_bytes(None, false),
        documents[0].capacity_bytes() + 16 * MIB
    );
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn preview_retirement_backpressure_keeps_ui_owned_documents() {
    let root = test_root("paged-preview-retirement-backpressure");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.txt");
    fs::write(&path, "sample\n").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let reclaimer = TabResourceReclaimer::paused_for_test();
    let handle = reclaimer.preview_handle();
    app.shell.runtime.install_preview_retirement(handle.clone());
    let seed = Arc::new(PagedTextPreview::initial(&path, &|| false).expect("seed"));
    for _ in 0..4 {
        handle
            .try_retire_preview(Arc::clone(&seed))
            .expect("fill reclaimer");
    }
    app.shell
        .runtime
        .set_preview_document(Arc::new(
            PagedTextPreview::initial(&path, &|| false).expect("active"),
        ))
        .expect("active document");
    app.shell.runtime.clear_preview();
    assert!(app.shell.runtime.preview_stale);
    assert!(app.shell.runtime.preview_document.is_some());
    assert!(app
        .shell
        .runtime
        .set_preview_document(Arc::new(
            PagedTextPreview::initial(&path, &|| false).expect("next")
        ))
        .is_err());
    assert!(app.shell.runtime.preview_document.is_some());

    let (tx, rx) = std::sync::mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    let first = PreviewRequest {
        revalidate: false,
        request_id: 80_001,
        path: path.clone(),
        is_dir: false,
        document: None,
    };
    let pending = PreviewRequest {
        revalidate: false,
        request_id: 80_002,
        path: path.clone(),
        is_dir: false,
        document: Some(Arc::new(
            PagedTextPreview::initial(&path, &|| false).expect("pending"),
        )),
    };
    let latest = PreviewRequest {
        revalidate: false,
        request_id: 80_003,
        path: path.clone(),
        is_dir: false,
        document: None,
    };
    assert!(app.queue_preview_request(first));
    assert!(app.queue_preview_request(pending));
    assert!(app.queue_preview_request(latest));
    assert!(app.parked_preview_request.is_some());
    assert_eq!(
        app.shell
            .worker_bus
            .preview
            .latest_request
            .as_ref()
            .map(|request| request.request_id),
        Some(80_003)
    );
    assert_eq!(rx.try_recv().expect("inflight").request_id, 80_001);
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn active_more_response_after_tab_roundtrip_keeps_and_extends_prior_body() {
    let root = test_root("paged-preview-tab-roundtrip");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.txt");
    fs::write(&path, "safe\n".repeat(101)).expect("write fixture");
    let initial = Arc::new(PagedTextPreview::initial(&path, &|| false).expect("initial"));
    let next = Arc::new(initial.read_more(&path, &|| false).expect("more"));
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell
        .runtime
        .set_preview_document(initial)
        .expect("active document");
    app.create_new_tab();
    app.switch_to_tab_index(0);
    let (tx, _rx) = std::sync::mpsc::channel::<PreviewRequest>();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    app.request_paged_preview_more();
    let request_id = app
        .shell
        .worker_bus
        .preview
        .pending_request_id
        .expect("request");
    app.switch_to_tab_index(1);
    app.switch_to_tab_index(0);
    assert_eq!(
        app.shell.worker_bus.preview.pending_request_id,
        Some(request_id)
    );
    assert!(app.apply_active_preview_response(&PreviewResponse {
        request_id,
        path: path.clone(),
        preview: String::new(),
        document: Some(next),
        page_error: None,
        canceled: false,
        is_more: true,
    }));
    assert_eq!(
        app.paged_preview_for_current()
            .expect("extended document")
            .line_count(),
        101
    );
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn repeated_more_across_tabs_while_reclaimer_is_full_keeps_one_parked_document() {
    let root = test_root("paged-preview-bounded-parking");
    fs::create_dir_all(&root).expect("create root");
    let paths = [root.join("a.txt"), root.join("b.txt")];
    for path in &paths {
        fs::write(path, "line\n".repeat(101)).expect("fixture");
    }
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (preview_request_tx, preview_request_rx) = std::sync::mpsc::channel::<PreviewRequest>();
    let (preview_response_tx, preview_response_rx) = std::sync::mpsc::channel::<PreviewResponse>();
    app.shell.worker_bus.preview.tx = preview_request_tx;
    app.shell.worker_bus.preview.rx = preview_response_rx;
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(paths[0].clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell
        .runtime
        .set_preview_document(Arc::new(
            PagedTextPreview::initial(&paths[0], &|| false).expect("A"),
        ))
        .expect("A document");
    app.create_new_tab();
    app.shell.runtime.committed_for_test_mut().results = vec![(paths[1].clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell
        .runtime
        .set_preview_document(Arc::new(
            PagedTextPreview::initial(&paths[1], &|| false).expect("B"),
        ))
        .expect("B document");
    let mut reclaimer = TabResourceReclaimer::paused_for_test();
    let handle = reclaimer.preview_handle();
    app.shell.runtime.install_preview_retirement(handle.clone());
    let seed = Arc::new(PagedTextPreview::initial(&paths[0], &|| false).expect("seed"));
    for _ in 0..4 {
        handle.try_retire_preview(Arc::clone(&seed)).expect("fill");
    }
    app.parked_preview_request = Some(PreviewRequest {
        revalidate: false,
        request_id: 99_001,
        path: paths[0].clone(),
        is_dir: false,
        document: Some(Arc::new(
            PagedTextPreview::initial(&paths[0], &|| false).expect("parked"),
        )),
    });
    for index in [1, 0, 1, 0] {
        app.switch_to_tab_index(index);
        for _ in 0..10 {
            app.request_paged_preview_more();
        }
        assert!(app.parked_preview_request.is_some());
        assert!(app
            .deferred_latest_preview_request
            .as_ref()
            .is_none_or(|request| request.document.is_none()));
        assert!(app
            .parked_preview_request
            .as_ref()
            .unwrap()
            .document
            .is_some());
    }
    assert!(reclaimer.drain_one_paused_for_test());
    app.poll_preview_response();
    assert!(
        app.parked_preview_request.is_none(),
        "parked request retires after capacity returns"
    );
    let more_request = preview_request_rx
        .try_recv()
        .expect("deferred More intent reaches the controlled worker");
    assert_eq!(more_request.path, paths[0]);
    let request_document = more_request
        .document
        .as_ref()
        .expect("More request retains its active document");
    let expected_retirement_bytes = request_document.capacity_bytes();
    let more_document = Arc::new(
        request_document
            .read_more(&more_request.path, &|| false)
            .expect("build deterministic More response"),
    );
    preview_response_tx
        .send(PreviewResponse {
            request_id: more_request.request_id,
            path: more_request.path.clone(),
            preview: String::new(),
            document: Some(more_document),
            page_error: None,
            canceled: false,
            is_more: true,
        })
        .expect("controlled worker response");
    drop(more_request);
    while reclaimer.drain_one_paused_for_test() {}
    app.poll_preview_response();
    assert_eq!(
        reclaimer.preview_retirement_bytes(),
        expected_retirement_bytes,
        "the settled More response queues the prior active document for reclamation"
    );
    while reclaimer.drain_one_paused_for_test() {}
    assert_eq!(reclaimer.preview_retirement_bytes(), 0);
    assert!(
        app.deferred_more_intent.is_none(),
        "latest retry intent settles"
    );
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn gui_preview_worker_disconnect_settles_latest_and_future_requests() {
    let root = test_root("paged-preview-worker-disconnect");
    fs::create_dir_all(&root).expect("create root");
    let paths = [root.join("first.txt"), root.join("latest.txt")];
    for path in &paths {
        fs::write(path, "content\n").expect("write fixture");
    }
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results =
        paths.iter().cloned().map(|path| (path, 0.0)).collect();
    for path in &paths {
        app.set_entry_kind(path, EntryKind::file());
    }
    let (request_tx, request_rx) = std::sync::mpsc::channel::<PreviewRequest>();
    let (response_tx, response_rx) = std::sync::mpsc::channel::<PreviewResponse>();
    app.shell.worker_bus.preview.tx = request_tx;
    app.shell.worker_bus.preview.rx = response_rx;
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    let first = request_rx.try_recv().expect("first request dispatched");
    app.shell.runtime.committed_for_test_mut().current_row = Some(1);
    app.request_preview_for_current();
    let latest = app
        .shell
        .worker_bus
        .preview
        .latest_request
        .as_ref()
        .expect("latest request queued")
        .request_id;
    assert!(app.paged_preview_view.busy);

    drop(response_tx);
    app.poll_preview_response();
    assert!(!app.shell.worker_bus.preview.in_progress);
    assert_eq!(
        app.shell.worker_bus.preview.worker_inflight_request_id,
        None
    );
    assert!(app.shell.worker_bus.preview.latest_request.is_none());
    assert!(!app.paged_preview_view.busy);
    assert_eq!(app.preview_request_tab(first.request_id), None);
    assert_eq!(app.preview_request_tab(latest), None);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Preview worker is unavailable"));

    drop(request_rx);
    app.request_preview_for_current();
    assert!(!app.shell.worker_bus.preview.in_progress);
    assert!(!app.paged_preview_view.busy);
    fs::remove_dir_all(root).expect("cleanup root");
}

fn preview_focus_fixture(name: &str) -> (FlistWalkerApp, egui::Context, PathBuf) {
    let root = test_root(name);
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("sample.rs");
    fs::write(&path, "fn main() {}\n".repeat(700)).expect("fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::file());
    app.request_preview_for_current();
    settle_preview(&mut app);
    let ctx = egui::Context::default();
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
    ctx.memory_mut(|memory| memory.request_focus(app.shell.ui.query_input_id));
    (app, ctx, root)
}

fn preview_key_frame(
    app: &mut FlistWalkerApp,
    ctx: &egui::Context,
    key: egui::Key,
    modifiers: egui::Modifiers,
    repeat: bool,
) {
    let _ = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            modifiers,
            events: if repeat {
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat,
                    modifiers,
                }]
            } else {
                vec![
                    egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers,
                    },
                    egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ]
            },
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
}

#[test]
fn regression_preview_focus_full_frames_toggle_color_and_return_preserve_selection() {
    let (mut app, ctx, root) = preview_focus_fixture("preview-focus-controls");
    let path = app.shell.runtime.results[0].0.clone();
    app.toggle_pin_current_from_tab();
    let before_pins = app.shell.runtime.pinned_paths.clone();
    app.shell.runtime.query_state.query = "sample".to_owned();
    let before_query = app.shell.runtime.query_state.query.clone();
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    assert!(
        !ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)),
        "preview chord must leave focused query"
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Space,
        egui::Modifiers::NONE,
        false,
    );
    assert!(
        !app.paged_preview_view.color_enabled,
        "Space must activate Color without text editing"
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Space,
        egui::Modifiers::NONE,
        true,
    );
    assert!(
        !app.paged_preview_view.color_enabled,
        "repeat must not toggle color"
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Escape,
        egui::Modifiers::NONE,
        false,
    );
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));
    assert_eq!(app.shell.runtime.query_state.query, before_query);
    assert_eq!(app.shell.runtime.pinned_paths, before_pins);
    assert_eq!(
        app.shell.runtime.results[app.shell.runtime.current_row.unwrap()].0,
        path
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_preview_focus_full_frames_more_busy_emacs_and_pin() {
    let (mut app, ctx, root) = preview_focus_fixture("preview-focus-more");
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::ArrowRight,
        egui::Modifiers::NONE,
        false,
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Enter,
        egui::Modifiers::NONE,
        false,
    );
    assert!(app.paged_preview_view.busy);
    let request_id = app.shell.worker_bus.preview.pending_request_id;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Enter,
        egui::Modifiers::NONE,
        true,
    );
    assert_eq!(app.shell.worker_bus.preview.pending_request_id, request_id);
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 600);
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::J,
        emacs_shortcut_modifiers(false),
        false,
    );
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().state(),
        PreviewPageState::Eof
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::M,
        emacs_shortcut_modifiers(false),
        false,
    );
    assert!(
        !app.paged_preview_view.busy,
        "EOF disables More for every accept key"
    );
    preview_key_frame(&mut app, &ctx, egui::Key::Tab, egui::Modifiers::NONE, false);
    assert_eq!(app.shell.runtime.pinned_paths.len(), 1);
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Tab,
        egui::Modifiers::SHIFT,
        false,
    );
    assert!(app.shell.runtime.pinned_paths.is_empty());
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::ArrowRight,
        egui::Modifiers::NONE,
        false,
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Space,
        egui::Modifiers::NONE,
        false,
    );
    assert!(app.paged_preview_view.busy, "Reload shares preview command");
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 100);
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(false),
        false,
    );
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_preview_focus_full_frames_blocks_history_modal_ime_and_missing_document() {
    for block in ["history", "modal", "ime", "missing", "hidden"] {
        let (mut app, ctx, root) = preview_focus_fixture(&format!("preview-focus-block-{block}"));
        match block {
            "history" => app.start_history_search(),
            "modal" => app.shell.ui.help_open = true,
            "ime" => app.shell.ui.ime_composition_active = true,
            "missing" => app.shell.runtime.clear_preview(),
            "hidden" => app.shell.ui.show_preview = false,
            _ => unreachable!(),
        }
        preview_key_frame(
            &mut app,
            &ctx,
            egui::Key::L,
            gui_shortcut_modifiers(true),
            false,
        );
        preview_key_frame(
            &mut app,
            &ctx,
            egui::Key::Space,
            egui::Modifiers::NONE,
            false,
        );
        assert!(
            app.paged_preview_view.color_enabled,
            "{block} must block background preview actions"
        );
        fs::remove_dir_all(root).expect("cleanup");
    }
}

#[test]
fn regression_preview_focus_full_frames_scroll_toggle_repeat_and_disabled_accept() {
    let (mut app, ctx, root) = preview_focus_fixture("preview-focus-scroll-repeat");
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    assert!(app.paged_preview_view.controls_focused);
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        true,
    );
    assert!(
        app.paged_preview_view.controls_focused,
        "held focus chord must not toggle back"
    );
    let before_row = app.shell.runtime.current_row;
    let before_scroll = app.paged_preview_view.scroll_offset;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::PageDown,
        egui::Modifiers::NONE,
        false,
    );
    assert!(
        app.paged_preview_view.scroll_offset > before_scroll,
        "PageDown must scroll preview body"
    );
    assert_eq!(app.shell.runtime.current_row, before_row);
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::PageUp,
        egui::Modifiers::NONE,
        false,
    );
    assert_eq!(app.paged_preview_view.scroll_offset, before_scroll);
    app.shell.runtime.emacs_keybindings_enabled = false;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::J,
        emacs_shortcut_modifiers(false),
        false,
    );
    assert!(
        app.paged_preview_view.color_enabled,
        "disabled Emacs accept must not activate Color"
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::M,
        emacs_shortcut_modifiers(false),
        false,
    );
    assert!(app.paged_preview_view.color_enabled);
    app.shell.ui.help_open = true;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Space,
        egui::Modifiers::NONE,
        false,
    );
    assert!(
        app.paged_preview_view.color_enabled,
        "modal blocks already-focused preview"
    );
    app.shell.ui.help_open = false;
    app.shell.ui.ime_composition_active = true;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Space,
        egui::Modifiers::NONE,
        false,
    );
    assert!(
        app.paged_preview_view.color_enabled,
        "IME blocks already-focused preview"
    );
    app.shell.ui.ime_composition_active = false;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    assert!(!app.paged_preview_view.controls_focused);
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn preview_control_availability_is_shared_for_busy_eof_error_and_plain_text() {
    use crate::app::paged_preview_flow::PreviewAction;
    let root = test_root("preview-control-availability");
    fs::create_dir_all(&root).expect("root");
    let path = root.join("plain.txt");
    fs::write(&path, "line\n".repeat(200)).expect("fixture");
    let document = PagedTextPreview::initial(&path, &|| false).expect("preview");
    assert!(!PreviewAction::ToggleColor.available(&document, false, None));
    assert!(PreviewAction::More.available(&document, false, None));
    assert!(!PreviewAction::More.available(&document, true, None));
    assert!(!PreviewAction::Reload.available(&document, true, None));
    assert!(!PreviewAction::More.available(&document, false, Some(PreviewPageError::Changed)));
    assert!(PreviewAction::Reload.available(&document, false, Some(PreviewPageError::Changed)));
    let completed = document.read_more(&path, &|| false).expect("append");
    assert!(!PreviewAction::More.available(&completed, false, None));
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_preview_focus_normal_render_shows_focus_and_pointer_uses_same_command() {
    use crate::app::paged_preview_flow::PreviewAction;
    use crate::app::render_panels::{begin_preview_control_probe, take_preview_control_probe};
    let (mut app, ctx, root) = preview_focus_fixture("preview-focus-render-pointer");
    begin_preview_control_probe();
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    let controls = take_preview_control_probe();
    assert_eq!(
        controls.iter().filter(|control| control.selected).count(),
        1
    );
    let color = controls
        .iter()
        .find(|control| control.action == PreviewAction::ToggleColor)
        .unwrap();
    assert!(
        color.enabled && color.selected,
        "normal render must highlight active enabled Color button"
    );
    let position = color.rect.center();
    for pressed in [true, false] {
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(position),
                    egui::Event::PointerButton {
                        pos: position,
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
    assert!(
        !app.paged_preview_view.color_enabled,
        "pointer invokes shared Color command"
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Enter,
        egui::Modifiers::NONE,
        false,
    );
    assert!(
        app.paged_preview_view.color_enabled,
        "keyboard invokes same Color command"
    );
    app.paged_preview_view.busy = true;
    begin_preview_control_probe();
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::ArrowRight,
        egui::Modifiers::NONE,
        false,
    );
    let controls = take_preview_control_probe();
    let more = controls
        .iter()
        .find(|control| control.action == PreviewAction::More)
        .unwrap();
    assert!(
        !more.enabled && more.selected,
        "disabled More retains a visible selected control"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

fn assert_preview_exit_hold_isolated(name: &str, key: egui::Key, modifiers: egui::Modifiers) {
    let (mut app, ctx, root) = preview_focus_fixture(name);
    app.toggle_pin_current_from_tab();
    app.shell.runtime.query_state.query = "sample".to_owned();
    let pins = app.shell.runtime.pinned_paths.clone();
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    preview_key_frame(&mut app, &ctx, key, modifiers, false);
    assert!(!app.paged_preview_view.controls_focused);
    assert!(ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)));
    for _ in 0..2 {
        preview_key_frame(&mut app, &ctx, key, modifiers, true);
        assert_eq!(
            app.shell.runtime.query_state.query, "sample",
            "held preview exit must not clear query in subsequent normal frames"
        );
        assert_eq!(
            app.shell.runtime.pinned_paths, pins,
            "held preview exit must not clear pins"
        );
        assert!(
            ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)),
            "held Primary+L must not toggle query focus again"
        );
    }
    let _ = ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Text("x".to_owned())],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(
        app.shell.runtime.query_state.query, "samplex",
        "suppressing the held exit must not freeze other query input"
    );
    let _ = ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    preview_key_frame(&mut app, &ctx, key, modifiers, false);
    if key == egui::Key::L {
        assert!(
            !ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)),
            "fresh normal Primary+L retains its focus toggle"
        );
        assert_eq!(app.shell.runtime.query_state.query, "samplex");
        assert_eq!(app.shell.runtime.pinned_paths, pins);
    } else {
        assert!(
            app.shell.runtime.query_state.query.is_empty(),
            "fresh normal cancel may clear query"
        );
        assert!(
            app.shell.runtime.pinned_paths.is_empty(),
            "fresh normal cancel may clear pins"
        );
    }
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_preview_focus_exit_escape_repeats_do_not_clear_search() {
    assert_preview_exit_hold_isolated(
        "preview-exit-held-escape",
        egui::Key::Escape,
        egui::Modifiers::NONE,
    );
}

#[test]
fn regression_preview_focus_exit_ctrl_g_repeats_do_not_clear_search() {
    assert_preview_exit_hold_isolated(
        "preview-exit-held-ctrl-g",
        egui::Key::G,
        emacs_shortcut_modifiers(false),
    );
}

#[test]
fn regression_preview_focus_exit_primary_l_repeats_do_not_toggle_search() {
    assert_preview_exit_hold_isolated(
        "preview-exit-held-primary-l",
        egui::Key::L,
        gui_shortcut_modifiers(false),
    );
}

#[test]
fn regression_preview_focus_exit_requires_fresh_press_and_emacs_enabled() {
    for (key, modifiers) in [
        (egui::Key::Escape, egui::Modifiers::NONE),
        (egui::Key::G, emacs_shortcut_modifiers(false)),
        (egui::Key::L, gui_shortcut_modifiers(false)),
    ] {
        let (mut app, ctx, root) = preview_focus_fixture(&format!("preview-exit-fresh-{key:?}"));
        preview_key_frame(
            &mut app,
            &ctx,
            egui::Key::L,
            gui_shortcut_modifiers(true),
            false,
        );
        // The press began in a modal; only its repeat reaches the preview owner.
        app.shell.ui.help_open = true;
        preview_key_frame(&mut app, &ctx, key, modifiers, false);
        app.shell.ui.help_open = false;
        preview_key_frame(&mut app, &ctx, key, modifiers, true);
        assert!(
            app.paged_preview_view.controls_focused,
            "an exit key repeat must not end preview focus: {key:?}"
        );
        if key == egui::Key::G {
            app.shell.runtime.emacs_keybindings_enabled = false;
            preview_key_frame(&mut app, &ctx, key, modifiers, false);
            assert!(
                app.paged_preview_view.controls_focused,
                "disabled Ctrl+G must not exit preview"
            );
        }
        fs::remove_dir_all(root).expect("cleanup");
    }
}

#[test]
fn regression_preview_focus_exit_held_escape_does_not_refocus_behind_modal() {
    let (mut app, ctx, root) = preview_focus_fixture("preview-exit-held-modal-focus");
    app.toggle_pin_current_from_tab();
    app.shell.runtime.query_state.query = "sample".to_owned();
    let pins = app.shell.runtime.pinned_paths.clone();
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::L,
        gui_shortcut_modifiers(true),
        false,
    );
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Escape,
        egui::Modifiers::NONE,
        false,
    );
    app.shell.ui.help_open = true;
    preview_key_frame(
        &mut app,
        &ctx,
        egui::Key::Escape,
        egui::Modifiers::NONE,
        true,
    );
    assert!(
        app.shell.ui.help_open,
        "held preview exit must not cancel the new modal"
    );
    assert!(
        !ctx.memory(|memory| memory.has_focus(app.shell.ui.query_input_id)),
        "held-key focus repair must not refocus the query behind a modal"
    );
    assert_eq!(app.shell.runtime.query_state.query, "sample");
    assert_eq!(app.shell.runtime.pinned_paths, pins);
    fs::remove_dir_all(root).expect("cleanup");
}

#[test]
fn regression_short_preview_scroll_reaches_all_controls() {
    use crate::app::render_panels::{begin_preview_control_probe, take_preview_control_probe};
    for (size, width) in [
        (egui::vec2(640.0, 400.0), 440.0),
        (egui::vec2(760.0, 560.0), 220.0),
    ] {
        let (mut app, ctx, root) =
            preview_focus_fixture(&format!("short-preview-{}", "long-".repeat(15)));
        app.shell.ui.set_preview_panel_width(width);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let pointer = egui::pos2(size.x - 80.0, size.y - 90.0);
        let mut controls = Vec::new();
        for frame in 0..12 {
            begin_preview_control_probe();
            let events = if frame < 3 {
                Vec::new()
            } else {
                vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        phase: egui::TouchPhase::Move,
                        delta: egui::vec2(0.0, -600.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(frame as f64 * 0.1),
                    events,
                    ..Default::default()
                },
                |ui| app.run_ui_frame(ui),
            );
            controls = take_preview_control_probe();
        }
        assert_eq!(controls.len(), 3);
        for control in controls {
            assert!(screen.contains_rect(control.rect), "short/narrow Preview controls must be reachable by scrolling: size={size:?}, width={width}, action={:?}, rect={:?}", control.action, control.rect);
        }
        fs::remove_dir_all(root).expect("cleanup");
    }
}

#[test]
fn regression_short_preview_keyboard_focus_reveals_selected_control() {
    use crate::app::render_panels::{begin_preview_control_probe, take_preview_control_probe};
    let (mut app, ctx, root) = preview_focus_fixture("short-preview-keyboard-control");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0));
    let mut controls = Vec::new();
    for frame in 0..8 {
        begin_preview_control_probe();
        let events = if frame == 2 {
            vec![egui::Event::Key {
                key: egui::Key::L,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: gui_shortcut_modifiers(true),
            }]
        } else {
            Vec::new()
        };
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 * 0.1),
                events,
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        );
        controls = take_preview_control_probe();
    }
    let selected = controls
        .iter()
        .find(|control| control.selected)
        .expect("preview focused control");
    assert!(
        screen.contains_rect(selected.rect),
        "application keyboard route must reveal selected Preview control: {:?}",
        selected.rect
    );
    fs::remove_dir_all(root).expect("cleanup");
}

#[cfg(unix)]
#[test]
fn gui_body_permission_error_keeps_metadata_and_broken_link_keeps_target() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let root = test_root("preview-permissions-links");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("read-denied.bin");
    fs::write(&path, b"\0binary").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::file());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).expect("deny body read");
    app.request_preview_for_current();
    settle_preview(&mut app);
    let error = app.paged_preview_view.error;
    let preview = app.shell.runtime.preview.clone();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("restore permission");
    assert_eq!(error, Some(PreviewPageError::PermissionDenied));
    assert!(preview.contains("Size: 7 B"), "{preview}");
    assert!(preview.contains("Updated:"), "{preview}");
    assert!(preview.contains("Attributes: Read-only"), "{preview}");

    let link = root.join("link.bin");
    symlink("read-denied.bin", &link).expect("create link");
    app.shell.runtime.committed_for_test_mut().results = vec![(link.clone(), 0.0)];
    app.set_entry_kind(&link, EntryKind::link(false));
    app.request_preview_for_current();
    settle_preview(&mut app);
    let preview = &app.shell.runtime.preview;
    assert!(preview.contains("Target Size: 7 B"), "{preview}");
    assert!(preview.contains("Target: read-denied.bin"), "{preview}");
    fs::remove_file(&path).expect("break link");
    app.set_entry_kind(&link, EntryKind::link_unknown());
    app.apply_preview_action(PreviewAction::Reload);
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_view.error,
        Some(PreviewPageError::NotFound)
    );
    let preview = &app.shell.runtime.preview;
    assert!(preview.contains("Target Size: <unavailable>"), "{preview}");
    assert!(
        preview.contains("Target Created: <unavailable>"),
        "{preview}"
    );
    assert!(preview.contains("Target: read-denied.bin"), "{preview}");
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn initial_error_header_is_request_path_and_tab_scoped() {
    let root = test_root("preview-header-ownership");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("a.bin");
    fs::write(&path, b"\0").expect("write fixture");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.set_preview("current".into());
    app.prepare_paged_preview_initial(&path, 9002);
    let mut response = PreviewResponse {
        request_id: 9001,
        path: path.clone(),
        preview: "File: stale\nSize: 1 B".into(),
        document: None,
        page_error: Some(PreviewPageError::Binary),
        canceled: false,
        is_more: false,
    };
    app.apply_paged_preview_response(&response);
    assert_eq!(app.shell.runtime.preview, "current");
    response.request_id = 9002;
    response.path = root.join("wrong.bin");
    app.apply_paged_preview_response(&response);
    assert_eq!(app.shell.runtime.preview, "current");

    let first_tab = app.current_tab_id().expect("first tab");
    app.create_new_tab();
    let active_preview = app.shell.runtime.preview.clone();
    let background_before = app
        .shell
        .tabs
        .get(0)
        .expect("background tab")
        .result_state
        .committed
        .preview
        .clone();
    for request_id in [9003, 9004] {
        let tab = app.shell.tabs.get_mut(0).expect("background tab");
        tab.pending_preview_request_id = Some(request_id);
        tab.preview_in_progress = true;
        app.bind_preview_request_to_tab(request_id, first_tab);
        response.request_id = request_id;
        response.path = if request_id == 9003 {
            root.join("wrong.bin")
        } else {
            path.clone()
        };
        response.preview = "File: owned\nSize: 7 B\nCreated: <unavailable>".into();
        app.apply_background_preview_response(response.clone());
        assert_eq!(app.shell.runtime.preview, active_preview);
        let background = &app
            .shell
            .tabs
            .get(0)
            .expect("background tab")
            .result_state
            .committed
            .preview;
        if request_id == 9003 {
            assert_eq!(background, &background_before);
        } else {
            assert!(background.contains("File: owned"));
            assert!(background.contains("Size: 7 B"));
            assert!(background.contains("binary content"));
        }
    }
    fs::remove_dir_all(root).expect("cleanup root");
}

fn text_shape<'a>(shape: &'a egui::Shape, label: &str) -> Option<&'a egui::epaint::TextShape> {
    match shape {
        egui::Shape::Text(text) if text.galley.text() == label => Some(text),
        egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_shape(shape, label)),
        _ => None,
    }
}

#[test]
fn initial_error_reload_stays_visible_but_disabled_during_same_path_refresh() {
    let root = test_root("preview-stable-error-reload");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.bin");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    let results = vec![(path.clone(), 0.0)];
    for (body, size) in [
        (&b"\0binary"[..], [1200.0, 800.0]),
        (&b""[..], [640.0, 400.0]),
    ] {
        fs::write(&path, body).unwrap();
        app.replace_results_snapshot(results.clone(), true);
        settle_preview(&mut app);
        let ctx = egui::Context::default();
        // Render without polling the worker so even fast disks exercise the waiting frames.
        let frame = |app: &mut FlistWalkerApp| {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                    ..Default::default()
                },
                |ui| crate::app::render_panels::render_results_and_preview(app, ui),
            );
            output
                .shapes
                .iter()
                .find_map(|shape| text_shape(&shape.shape, "Reload"))
                .map(|text| (text.pos, text.fallback_color.a()))
        };
        frame(&mut app);
        let (pos, opacity) = frame(&mut app).expect("settled Reload");
        let preview = app.shell.runtime.preview.clone();
        app.replace_results_snapshot(results.clone(), true);
        let request = app.shell.worker_bus.preview.pending_request_id.unwrap();
        for _ in 0..3 {
            app.replace_results_snapshot(results.clone(), true);
            let (waiting_pos, waiting_opacity) = frame(&mut app).expect("Reload during refresh");
            assert_eq!(waiting_pos, pos);
            assert!(waiting_opacity > 0 && waiting_opacity < opacity);
            assert!(!app.initial_preview_reload_available());
            app.apply_preview_action(PreviewAction::Reload);
            assert_eq!(
                app.shell.worker_bus.preview.pending_request_id,
                Some(request)
            );
            assert_eq!(app.shell.runtime.preview, preview);
        }
        settle_preview(&mut app);
        assert_eq!(frame(&mut app), Some((pos, opacity)));
        assert!(app.initial_preview_reload_available());
        fs::write(&path, "readable again").unwrap();
        app.replace_results_snapshot(results.clone(), true);
        settle_preview(&mut app);
        assert!(app.paged_preview_for_current().is_some());
        assert_eq!(frame(&mut app), None);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn initial_error_reload_button_dispatches_and_rapid_selection_keeps_latest_information() {
    let root = test_root("preview-header-pointer-reload");
    fs::create_dir_all(&root).expect("create root");
    let paths = [
        root.join("binary.bin"),
        root.join("empty.txt"),
        root.join("text.txt"),
    ];
    fs::write(&paths[0], b"\0binary").expect("binary");
    fs::write(&paths[1], b"").expect("empty");
    fs::write(&paths[2], b"latest text\n").expect("text");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results =
        paths.iter().cloned().map(|path| (path, 0.0)).collect();
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    for path in &paths {
        app.set_entry_kind(path, EntryKind::file());
    }
    app.request_preview_for_current();
    settle_preview(&mut app);
    assert!(app.initial_preview_reload_available());
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 800.0));
    let mut output = egui::FullOutput::default();
    for _ in 0..3 {
        output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                crate::app::render_panels::render_results_and_preview(&mut app, ui);
            },
        );
    }
    let button = output
        .shapes
        .iter()
        .find_map(|shape| text_shape(&shape.shape, "Reload"))
        .expect("visible Reload button");
    let pos = button.pos + button.galley.rect.center().to_vec2();
    fs::write(&paths[0], b"\0changed binary").expect("update size");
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
            |ui| crate::app::render_panels::render_results_and_preview(&mut app, ui),
        );
    }
    assert!(
        app.shell.worker_bus.preview.in_progress,
        "pointer Reload must dispatch"
    );
    settle_preview(&mut app);
    assert!(app.shell.runtime.preview.contains("Size: 15 B"));
    for row in (0..30).map(|step| step % 3) {
        app.shell.runtime.committed_for_test_mut().current_row = Some(row);
        app.request_preview_for_current();
    }
    settle_preview(&mut app);
    let document = app
        .paged_preview_for_current()
        .expect("latest text document");
    assert_eq!(document.header.path, paths[2]);
    assert_eq!(document.header.size, Some(12));
    assert_eq!(document.body(), "latest text\n");
    assert!(!app.shell.runtime.preview.contains("changed binary"));
    fs::remove_dir_all(root).expect("cleanup root");
}

#[cfg(unix)]
#[test]
fn unresolved_directory_and_fifo_links_do_not_open_nonregular_bodies() {
    use std::ffi::CString;
    use std::os::unix::fs::symlink;
    let root = test_root("preview-nonregular-links");
    fs::create_dir_all(root.join("folder")).expect("create folder");
    fs::write(root.join("folder/child.txt"), "child").expect("child fixture");
    let fifo = root.join("pipe");
    let fifo_name = CString::new(fifo.as_os_str().as_encoded_bytes()).expect("fifo path");
    assert_eq!(
        unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) },
        0,
        "create FIFO"
    );
    let directory_link = root.join("directory-link");
    let fifo_link = root.join("fifo-link");
    symlink("folder", &directory_link).expect("directory link");
    symlink("pipe", &fifo_link).expect("fifo link");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results =
        vec![(fifo_link.clone(), 0.0), (directory_link.clone(), 0.0)];
    for path in [&fifo_link, &directory_link] {
        app.set_entry_kind(path, EntryKind::link_unknown());
    }
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_view.error,
        Some(PreviewPageError::ReadFailed)
    );
    assert!(app.shell.runtime.preview.contains("Target: pipe"));
    assert!(app
        .shell
        .runtime
        .preview
        .contains("Target Size: <unavailable>"));
    app.shell.runtime.committed_for_test_mut().current_row = Some(1);
    app.request_preview_for_current();
    settle_preview(&mut app);
    assert!(app.shell.runtime.preview.contains("Directory:"));
    assert!(app.shell.runtime.preview.contains("Target: folder"));
    assert!(app.shell.runtime.preview.contains("child.txt"));
    fs::remove_dir_all(root).expect("cleanup root");
}

#[test]
fn results_refresh_keeps_same_preview_and_loaded_pages_until_real_change() {
    let root = test_root("stable-index-preview");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(
        &path,
        (0..700).map(|n| format!("line {n}\n")).collect::<String>(),
    )
    .unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    let generation = app.paged_preview_view.display_generation;
    for _ in 0..3 {
        app.replace_results_snapshot(vec![(path.clone(), 1.0)], true);
        assert!(Arc::ptr_eq(
            app.paged_preview_for_current().unwrap(),
            &before
        ));
        settle_preview(&mut app);
        assert!(Arc::ptr_eq(
            app.paged_preview_for_current().unwrap(),
            &before
        ));
        assert_eq!(app.paged_preview_view.display_generation, generation);
    }
    fs::write(&path, "changed content\n").unwrap();
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "changed content\n"
    );
    fs::remove_file(&path).unwrap();
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert!(app.paged_preview_for_current().is_none());
    assert!(app.shell.runtime.preview.contains("file not found"));
    app.replace_results_snapshot(Vec::new(), true);
    assert!(app.shell.runtime.preview.is_empty());
    fs::remove_dir_all(root).unwrap();
}

fn complete_index_for_preview_test(app: &mut FlistWalkerApp, paths: &[PathBuf]) {
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    app.shell.indexing.pending_request_id = Some(7001);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.build.index.entries = paths
        .iter()
        .map(|path| Entry {
            path: path.clone(),
            kind: Some(EntryKind::file()),
        })
        .collect();
    tx.send(IndexResponse::Finished {
        request_id: 7001,
        source: IndexSource::Walker,
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        app.poll_index_response();
        app.poll_search_response();
        app.poll_sort_response();
        app.poll_preview_response();
        if app.shell.indexing.pending_request_id.is_none()
            && !app.shell.search.in_progress()
            && !app.shell.worker_bus.sort.in_progress
            && !app.shell.worker_bus.preview.in_progress
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "completion did not settle: {}",
            app.shell.runtime.notice
        );
        thread::yield_now();
    }
}

// Exercise terminal resource retirement and its actual search/revalidation responses.
#[test]
fn index_completion_retains_loaded_preview_pages_through_revalidation() {
    let settings = super::support::TestSettingsScope::new("preview-terminal-pages");
    let root = test_root("preview-index-terminal-pages");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    for query in ["", "'sample.txt"] {
        for mode in [ResultSortMode::Score, ResultSortMode::NameAsc] {
            for busy in [false, true] {
                let mut app = settings.app(root.clone(), 50, query.into());
                app.shell.ui.show_preview = true;
                app.shell.ui.ignore_list_enabled = false;
                app.shell.runtime.include_files = true;
                app.shell.runtime.include_dirs = true;
                app.shell.runtime.result_sort_mode = mode;
                app.set_entry_kind(&path, EntryKind::file());
                app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
                settle_preview(&mut app);
                app.request_paged_preview_more();
                settle_preview(&mut app);
                let before = app.paged_preview_for_current().unwrap().clone();
                assert_eq!(before.line_count(), 600);
                let generation = app.paged_preview_view.display_generation;
                if busy {
                    app.refresh_preview_for_current();
                }
                complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
                let after = app.paged_preview_for_current().unwrap();
                assert_eq!(
                    after.line_count(),
                    600,
                    "query={query}, mode={mode:?}, busy={busy}"
                );
                assert!(Arc::ptr_eq(after, &before));
                assert_eq!(app.paged_preview_view.display_generation, generation);
                assert_eq!(app.shell.runtime.preview_display_id, generation);
                assert!(!app.paged_preview_view.revalidate_pending);
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn result_refresh_rechecks_directory_errors_and_rejects_old_target_responses() {
    let root = test_root("preview-refresh-targets");
    fs::create_dir_all(&root).unwrap();
    let dir = root.join("directory");
    fs::create_dir_all(&dir).unwrap();
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    fs::write(&a, "old text\n").unwrap();
    fs::write(&b, "new target\n").unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&dir, EntryKind::dir());
    app.set_entry_kind(&a, EntryKind::file());
    app.set_entry_kind(&b, EntryKind::file());
    app.replace_results_snapshot(vec![(dir.clone(), 0.0)], true);
    settle_preview(&mut app);
    let previous = app.shell.runtime.preview.clone();
    fs::write(dir.join("added.txt"), "child").unwrap();
    app.replace_results_snapshot(vec![(dir, 0.0)], true);
    assert_eq!(app.shell.runtime.preview, previous);
    settle_preview(&mut app);
    assert!(app.shell.runtime.preview.contains("added.txt"));
    app.replace_results_snapshot(vec![(a.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.replace_results_snapshot(vec![(a.clone(), 0.0)], true);
    let stale_id = app.shell.worker_bus.preview.pending_request_id.unwrap();
    app.replace_results_snapshot(vec![(b.clone(), 0.0)], true);
    assert!(app.paged_preview_for_current().is_none());
    let stale = PreviewResponse {
        canceled: false,
        request_id: stale_id,
        path: a,
        preview: "stale".into(),
        document: None,
        page_error: None,
        is_more: false,
    };
    assert!(!app.apply_active_preview_response(&stale));
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "new target\n"
    );
    fs::write(&b, b"\0binary").unwrap();
    app.replace_results_snapshot(vec![(b.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_view.error, Some(PreviewPageError::Binary));
    fs::write(&b, "recovered\n").unwrap();
    app.replace_results_snapshot(vec![(b, 0.0)], true);
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "recovered\n"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn result_refresh_coalesces_busy_requests_but_rechecks_after_last_update() {
    let root = test_root("preview-refresh-busy");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(&path, "first\n").unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    let initial_id = app.shell.worker_bus.preview.pending_request_id;
    for _ in 0..3 {
        app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
        assert_eq!(app.shell.worker_bus.preview.pending_request_id, initial_id);
    }
    // Even a final update received while an older response waits in the mailbox is checked.
    fs::write(&path, "last version\n").unwrap();
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "last version\n"
    );
    assert!(!app.paged_preview_view.revalidate_pending);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn result_refresh_revalidates_kind_when_the_same_path_is_replaced() {
    let root = test_root("preview-refresh-kind-change");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("entry");
    fs::create_dir(&path).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::dir());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert!(app.shell.runtime.preview.contains("Directory:"));
    fs::remove_dir(&path).unwrap();
    fs::write(&path, "replacement text\n").unwrap();
    // Kind discovery can lag behind the result batch; preview must use current metadata.
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "replacement text\n"
    );
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("child.txt"), "child").unwrap();
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    assert!(app.paged_preview_for_current().is_none());
    assert!(app.shell.runtime.preview.contains("child.txt"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn result_refresh_keeps_pending_more_and_reloads_metadata_only_changes() {
    let root = test_root("preview-refresh-more-metadata");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(&path, "text\n".repeat(700)).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    let more_id = app.shell.worker_bus.preview.pending_request_id;
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    assert_eq!(app.shell.worker_bus.preview.pending_request_id, more_id);
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    assert_eq!(before.line_count(), 600);
    let modified = before.header.modified.unwrap() + Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    settle_preview(&mut app);
    let after = app.paged_preview_for_current().unwrap();
    assert!(!Arc::ptr_eq(after, &before));
    assert_eq!(after.header.modified, Some(modified));
    assert_eq!(after.line(0), Some("text"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_151_filelist_advance_count_revalidates_loaded_pages_at_completion() {
    let settings = super::support::TestSettingsScope::new("preview-filelist-count");
    let root = test_root("preview-filelist-count");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    for deleted in [false, true] {
        fs::write(&path, "original\n".repeat(900)).unwrap();
        let mut app = settings.app(root.clone(), 1, String::new());
        reset_index_request_state_for_test(&mut app);
        app.shell.ui.show_preview = true;
        app.shell.ui.ignore_list_enabled = false;
        app.shell.runtime.include_files = true;
        app.shell.runtime.include_dirs = true;
        app.shell.indexing.pending_request_id = Some(7001);
        app.shell.indexing.in_progress = true;
        let source = IndexSource::FileList(root.join("FileList.txt"));
        app.shell.indexing.build.index.source = source.clone();
        app.set_entry_kind(&path, EntryKind::file());
        let append = |app: &mut FlistWalkerApp, path| {
            app.queue_index_batch(
                7001,
                vec![IndexEntry {
                    path,
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            );
            assert!(app.drain_queued_index_entries(7001, 1));
            app.apply_incremental_empty_query_results();
        };
        append(&mut app, path.clone());
        settle_preview(&mut app);
        app.request_paged_preview_more();
        settle_preview(&mut app);
        let before = app.paged_preview_for_current().unwrap().clone();
        assert_eq!(before.line_count(), 600);
        if deleted {
            fs::remove_file(&path).unwrap();
        } else {
            fs::write(&path, "changed\n").unwrap();
        }
        append(&mut app, root.join("later.txt"));
        assert_eq!(app.shell.runtime.total_match_count, 2);
        assert!(!app.shell.worker_bus.preview.in_progress);
        assert!(Arc::ptr_eq(
            app.paged_preview_for_current().unwrap(),
            &before
        ));
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: 7001,
            source,
        });
        app.shell.indexing.in_progress = false;
        assert!(app.try_finish_active_index_after_pending_drain());
        settle_preview(&mut app);
        if deleted {
            assert!(app.paged_preview_for_current().is_none());
            assert!(app.shell.runtime.preview.contains("file not found"));
        } else {
            assert_eq!(app.paged_preview_for_current().unwrap().body(), "changed\n");
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn index_completion_revalidation_reflects_real_changes_and_disappearance() {
    let settings = super::support::TestSettingsScope::new("preview-terminal-changes");
    let root = test_root("preview-terminal-changes");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(&path, "original\n".repeat(900)).unwrap();
    let mut app = settings.app(root.clone(), 50, "'sample.txt".into());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    assert_eq!(before.line_count(), 600);
    fs::write(&path, "actual replacement\n").unwrap();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    let changed = app.paged_preview_for_current().unwrap().clone();
    assert!(!Arc::ptr_eq(&before, &changed));
    assert_eq!(changed.body(), "actual replacement\n");
    let modified = changed.header.modified.unwrap() + Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    let metadata_changed = app.paged_preview_for_current().unwrap();
    assert!(!Arc::ptr_eq(&changed, metadata_changed));
    assert_eq!(metadata_changed.header.modified, Some(modified));
    fs::remove_file(&path).unwrap();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    assert!(app.paged_preview_for_current().is_none());
    assert!(app.shell.runtime.preview.contains("file not found"));
    fs::write(&path, "recovered\n").unwrap();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "recovered\n"
    );
    complete_index_for_preview_test(&mut app, &[]);
    assert!(app.shell.runtime.preview.is_empty());
    assert!(app.paged_preview_for_current().is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn index_completion_keeps_pending_more_and_rejects_previous_target_response() {
    let settings = super::support::TestSettingsScope::new("preview-terminal-more");
    let root = test_root("preview-terminal-more");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    let other = root.join("other.txt");
    fs::write(&path, "original\n".repeat(900)).unwrap();
    fs::write(&other, "other target\n").unwrap();
    let mut app = settings.app(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.set_entry_kind(&other, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 600);
    app.refresh_preview_for_current();
    let stale_id = app.shell.worker_bus.preview.pending_request_id.unwrap();
    let stale_document = app.paged_preview_for_current().unwrap().clone();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&other));
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "other target\n"
    );
    assert!(!app.apply_active_preview_response(&PreviewResponse {
        request_id: stale_id,
        path,
        canceled: false,
        preview: String::new(),
        document: Some(stale_document),
        page_error: None,
        is_more: false,
    }));
    assert_eq!(
        app.paged_preview_for_current().unwrap().body(),
        "other target\n"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn index_completion_backpressure_restores_preview_and_page_error() {
    let settings = super::support::TestSettingsScope::new("preview-terminal-backpressure");
    let root = test_root("preview-terminal-backpressure");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    let mut app = settings.app(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    app.shell
        .runtime
        .set_preview_page_error(Some(PreviewPageError::ReadFailed));
    app.shell.tabs.pause_resource_reclaimer();
    for n in 0..super::super::tab_resources::TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut queued = app.capture_active_tab_state(9_000 + n as u64);
        queued.result_state.committed.all_entries = Arc::new(vec![Entry {
            path: root.join(format!("queued-{n}")),
            kind: Some(EntryKind::file()),
        }]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(queued.take_heavy_resources())
            .unwrap();
    }
    app.shell.indexing.pending_request_id = Some(7001);
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id: 7001,
        source: IndexSource::Walker,
    });
    app.shell.indexing.build.index.entries = vec![Entry {
        path: path.clone(),
        kind: Some(EntryKind::file()),
    }];
    assert!(!app.try_finish_active_index_after_pending_drain());
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    assert_eq!(
        app.shell.runtime.preview_page_error,
        Some(PreviewPageError::ReadFailed)
    );
    app.shell.tabs.resume_resource_reclaimer();
    complete_index_for_preview_test(&mut app, std::slice::from_ref(&path));
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_index_completion_revalidates_on_return_without_losing_loaded_pages() {
    let settings = super::support::TestSettingsScope::new("preview-background-terminal");
    let root = test_root("preview-background-terminal");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt");
    for query in ["'sample.txt", ""] {
        for mode in [ResultSortMode::Score, ResultSortMode::NameAsc] {
            for change in ["unchanged", "changed", "deleted"] {
                fs::write(&path, "original\n".repeat(900)).unwrap();
                let mut app = settings.app(root.clone(), 50, query.into());
                app.shell.ui.show_preview = true;
                app.shell.runtime.result_sort_mode = mode;
                app.set_entry_kind(&path, EntryKind::file());
                app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
                settle_preview(&mut app);
                app.request_paged_preview_more();
                settle_preview(&mut app);
                let before = app.paged_preview_for_current().unwrap().clone();
                app.create_new_tab();
                super::support::reset_index_request_state_for_test(&mut app);
                if change == "changed" {
                    fs::write(&path, "changed in background\n").unwrap();
                }
                if change == "deleted" {
                    fs::remove_file(&path).unwrap();
                }
                let tab = app.shell.tabs.get_mut(0).unwrap();
                tab.index_state.apply_resource_transition(
                    super::super::tab_state::TabResourceTransition::Success,
                );
                tab.index_state.pending_index_request_id = Some(7002);
                tab.index_state.build.index.entries = vec![Entry {
                    path: path.clone(),
                    kind: Some(EntryKind::file()),
                }];
                app.handle_background_index_response(
                    0,
                    IndexResponse::Finished {
                        request_id: 7002,
                        source: IndexSource::Walker,
                    },
                );
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    app.poll_index_response();
                    app.poll_search_response();
                    let tab = app.shell.tabs.get(0).unwrap();
                    if tab.index_state.pending_index_request_id.is_none() && !tab.search_in_progress
                    {
                        break;
                    }
                    assert!(Instant::now() < deadline, "background did not settle");
                    thread::yield_now();
                }
                app.switch_to_tab_index(0);
                settle_preview(&mut app);
                match change {
                    "unchanged" => assert!(
                        Arc::ptr_eq(app.paged_preview_for_current().unwrap(), &before),
                        "query={query}"
                    ),
                    "changed" => assert_eq!(
                        app.paged_preview_for_current().unwrap().body(),
                        "changed in background\n"
                    ),
                    "deleted" => {
                        assert!(app.paged_preview_for_current().is_none());
                        assert!(app.shell.runtime.preview.contains("file not found"));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn foreground_refresh_then_background_real_filelist_preserves_loaded_pages() {
    let settings = super::support::TestSettingsScope::new("preview-real-background-refresh");
    let root = test_root("preview-real-background-refresh");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("B-preview.txt");
    fs::write(root.join("A-preview.txt"), "other target\n").unwrap();
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    fs::write(root.join("FileList.txt"), "A-preview.txt\nB-preview.txt\n").unwrap();
    let mut app = settings.app(root.clone(), 50, "'B-preview.txt".into());
    app.shell.ui.show_preview = true;
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_runtime_events();
        if app.shell.indexing.pending_request_id.is_none()
            && !app.shell.search.in_progress()
            && app.paged_preview_for_current().is_some()
            && !app.shell.worker_bus.preview.in_progress
        {
            break;
        }
        assert!(Instant::now() < deadline, "initial FileList did not settle");
        thread::yield_now();
    }
    // Match native: load pages before creating/returning from the other tab.
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    assert_eq!(before.line_count(), 600);
    app.create_new_tab();
    app.switch_to_tab_index(0);
    settle_preview(&mut app);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    let restored_identity = app.preview_view_matches_current(&path);
    app.shell.tabs.mark_active_tab_meaningfully_engaged();
    app.restart_current_index();
    assert!(
        Arc::ptr_eq(
            app.paged_preview_for_current()
                .expect("Refresh admission must retain the loaded document"),
            &before
        ),
        "Refresh admission must not replace the retained document before background work"
    );
    assert!(
        restored_identity,
        "Ready tab return must restore the retained document display identity"
    );
    app.switch_to_tab_index(1);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_runtime_events();
        let tab = app.shell.tabs.get(0).unwrap();
        if tab.index_state.pending_index_request_id.is_none() && !tab.search_in_progress {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background FileList did not settle"
        );
        thread::yield_now();
    }
    app.switch_to_tab_index(0);
    settle_preview(&mut app);
    let after = app.paged_preview_for_current().unwrap();
    assert_eq!(after.line_count(), 600);
    assert!(Arc::ptr_eq(after, &before));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ready_tab_return_revalidation_keeps_loaded_document() {
    let settings = super::support::TestSettingsScope::new("preview-ready-return-revalidation");
    let root = test_root("preview-ready-return-revalidation");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("B-preview.txt");
    fs::write(root.join("A-preview.txt"), "other target\n").unwrap();
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    fs::write(root.join("FileList.txt"), "A-preview.txt\nB-preview.txt\n").unwrap();
    let mut app = settings.app(root.clone(), 50, "'B-preview.txt".into());
    app.shell.ui.show_preview = true;
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_runtime_events();
        if app.shell.indexing.pending_request_id.is_none()
            && !app.shell.search.in_progress()
            && app.paged_preview_for_current().is_some()
            && !app.shell.worker_bus.preview.in_progress
        {
            break;
        }
        assert!(Instant::now() < deadline, "initial FileList did not settle");
        thread::yield_now();
    }
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    assert_eq!(before.line_count(), 600);
    app.create_new_tab();
    app.switch_to_tab_index(0);
    settle_preview(&mut app);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));

    // The inherited tab can have started a preview before the immediate
    // switch back. Drain its canceled terminal before replacing the receiver.
    let deadline = Instant::now() + Duration::from_secs(3);
    while app
        .shell
        .worker_bus
        .preview
        .worker_inflight_request_id
        .is_some()
    {
        app.poll_preview_response();
        assert!(
            Instant::now() < deadline,
            "inherited preview did not settle"
        );
        thread::yield_now();
    }
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));

    // Observe the same revalidation entry point used when Refresh reapplies results.
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.rx = rx;
    app.refresh_preview_for_current();
    let request = requests.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(request.revalidate);
    assert!(Arc::ptr_eq(
        request
            .document
            .as_ref()
            .expect("Ready return must send the retained pages for revalidation"),
        &before
    ));
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    responses
        .send(PreviewResponse {
            request_id: request.request_id,
            path,
            canceled: false,
            preview: String::new(),
            document: Some(before.clone()),
            page_error: None,
            is_more: false,
        })
        .unwrap();
    settle_preview(&mut app);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn canceled_revalidation_delivered_after_tab_return_keeps_loaded_preview() {
    let settings = super::support::TestSettingsScope::new("preview-cancel-return");
    let root = test_root("preview-cancel-return");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("B-preview.txt");
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    let mut app = settings.app(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.create_new_tab();
    app.switch_to_tab_index(0);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    assert_eq!(before.line_count(), 600);
    // Hold one real request's terminal until its owning tab has returned.
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.rx = rx;
    app.refresh_preview_for_current();
    let first = requests.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(first.revalidate);
    assert!(Arc::ptr_eq(first.document.as_ref().unwrap(), &before));
    app.switch_to_tab_index(1);
    app.shell
        .tabs
        .get_mut(0)
        .unwrap()
        .mark_preview_reload_pending();
    app.switch_to_tab_index(0);
    responses
        .send(PreviewResponse {
            request_id: first.request_id,
            path: path.clone(),
            canceled: true,
            preview: String::new(),
            document: None,
            page_error: None,
            is_more: false,
        })
        .unwrap();
    app.poll_preview_response();
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current()
            .expect("cancellation must keep the committed document"),
        &before
    ));
    let retry = requests.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(retry.revalidate);
    assert!(Arc::ptr_eq(retry.document.as_ref().unwrap(), &before));
    responses
        .send(PreviewResponse {
            request_id: retry.request_id,
            path,
            canceled: false,
            preview: String::new(),
            document: Some(before.clone()),
            page_error: None,
            is_more: false,
        })
        .unwrap();
    settle_preview(&mut app);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn canceled_more_keeps_the_coalesced_revalidation_and_loaded_pages() {
    let settings = super::support::TestSettingsScope::new("preview-cancel-more");
    let root = test_root("preview-cancel-more");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("B-preview.txt");
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    let mut app = settings.app(root.clone(), 50, String::new());
    app.shell.ui.show_preview = true;
    app.set_entry_kind(&path, EntryKind::file());
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    settle_preview(&mut app);
    app.request_paged_preview_more();
    settle_preview(&mut app);
    let before = app.paged_preview_for_current().unwrap().clone();
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.preview.tx = tx;
    app.shell.worker_bus.preview.rx = rx;
    app.request_paged_preview_more();
    let more = requests.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(!more.revalidate);
    app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
    assert!(app.paged_preview_view.revalidate_pending);
    responses
        .send(PreviewResponse {
            request_id: more.request_id,
            path: path.clone(),
            canceled: true,
            preview: String::new(),
            document: None,
            page_error: None,
            is_more: true,
        })
        .unwrap();
    app.poll_preview_response();
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    let retry = requests
        .recv_timeout(Duration::from_secs(1))
        .expect("index refresh revalidation must survive a canceled continuation");
    assert!(retry.revalidate);
    assert!(Arc::ptr_eq(retry.document.as_ref().unwrap(), &before));
    responses
        .send(PreviewResponse {
            request_id: retry.request_id,
            path,
            canceled: false,
            preview: String::new(),
            document: Some(before.clone()),
            page_error: None,
            is_more: false,
        })
        .unwrap();
    settle_preview(&mut app);
    assert!(Arc::ptr_eq(
        app.paged_preview_for_current().unwrap(),
        &before
    ));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn canceled_preview_revalidation_waits_for_retirement_capacity() {
    let settings = super::support::TestSettingsScope::new("preview-cancel-pressure");
    let root = test_root("preview-cancel-pressure");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("B-preview.txt");
    fs::write(&path, "unchanged\n".repeat(900)).unwrap();
    for is_more in [false, true] {
        let mut app = settings.app(root.clone(), 50, String::new());
        app.shell.ui.show_preview = true;
        app.set_entry_kind(&path, EntryKind::file());
        app.replace_results_snapshot(vec![(path.clone(), 0.0)], true);
        settle_preview(&mut app);
        app.request_paged_preview_more();
        settle_preview(&mut app);
        let before = app.paged_preview_for_current().unwrap().clone();
        let (tx, requests) = mpsc::channel();
        let (responses, rx) = mpsc::channel();
        app.shell.worker_bus.preview.tx = tx;
        app.shell.worker_bus.preview.rx = rx;
        if is_more {
            app.request_paged_preview_more();
        } else {
            app.refresh_preview_for_current();
        }
        let pending = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        app.refresh_preview_for_current(); // a newer index update while the request is busy
        let mut reclaimer = TabResourceReclaimer::paused_for_test();
        let handle = reclaimer.preview_handle();
        app.shell.runtime.install_preview_retirement(handle.clone());
        for _ in 0..4 {
            handle.try_retire_preview(before.clone()).unwrap();
        }
        // A superseded input document can already occupy the one parked slot.
        app.parked_preview_request = Some(PreviewRequest {
            request_id: 90_001,
            revalidate: true,
            path: path.clone(),
            is_dir: false,
            document: Some(before.clone()),
        });
        responses
            .send(PreviewResponse {
                request_id: pending.request_id,
                path: path.clone(),
                canceled: true,
                preview: String::new(),
                document: None,
                page_error: None,
                is_more,
            })
            .unwrap();
        app.poll_preview_response();
        assert!(Arc::ptr_eq(
            app.paged_preview_for_current().unwrap(),
            &before
        ));
        assert!(app.parked_preview_request.is_some());
        assert!(app.paged_preview_view.revalidate_pending);
        assert!(
            requests.try_recv().is_err(),
            "retention must defer instead of enqueueing another document"
        );
        assert!(reclaimer.drain_one_paused_for_test());
        app.poll_preview_response();
        assert!(app.parked_preview_request.is_none());
        let retry = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(retry.revalidate);
        assert!(Arc::ptr_eq(retry.document.as_ref().unwrap(), &before));
        responses
            .send(PreviewResponse {
                request_id: retry.request_id,
                path: path.clone(),
                canceled: false,
                preview: String::new(),
                document: Some(before.clone()),
                page_error: None,
                is_more: false,
            })
            .unwrap();
        settle_preview(&mut app);
        assert!(Arc::ptr_eq(
            app.paged_preview_for_current().unwrap(),
            &before
        ));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retirement_deferred_revalidation_survives_tab_switch_and_rechecks_changes() {
    let settings = super::support::TestSettingsScope::new("preview-deferred-tab");
    let root = test_root("preview-deferred-tab");
    fs::create_dir_all(&root).unwrap();
    let a = root.join("A-preview.txt");
    let b = root.join("B-preview.txt");
    fs::write(&a, "other target\n").unwrap();
    for change in ["unchanged", "changed", "deleted"] {
        fs::write(&b, "unchanged\n".repeat(900)).unwrap();
        fs::write(root.join("FileList.txt"), "A-preview.txt\nB-preview.txt\n").unwrap();
        let mut app = settings.app(root.clone(), 50, "'B-preview.txt".into());
        app.shell.ui.show_preview = true;
        app.request_index_refresh();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            app.poll_runtime_events();
            if app.shell.indexing.pending_request_id.is_none()
                && !app.shell.search.in_progress()
                && app.paged_preview_for_current().is_some()
                && !app.shell.worker_bus.preview.in_progress
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        app.set_entry_kind(&a, EntryKind::file());
        app.create_new_tab(); // ready second tab selects A
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            app.poll_runtime_events();
            if app.paged_preview_for_current().is_some()
                && !app.shell.worker_bus.preview.in_progress
            {
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        app.switch_to_tab_index(0);
        settle_preview(&mut app);
        app.request_paged_preview_more();
        settle_preview(&mut app);
        assert!(app.shell.indexing.pending_request_id.is_none());
        let before = app.paged_preview_for_current().unwrap().clone();
        assert_eq!(before.line_count(), 600);
        let (tx, requests) = mpsc::channel();
        let (responses, rx) = mpsc::channel();
        let real_tx = std::mem::replace(&mut app.shell.worker_bus.preview.tx, tx);
        let real_rx = std::mem::replace(&mut app.shell.worker_bus.preview.rx, rx);
        app.refresh_preview_for_current();
        let pending = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut reclaimer = TabResourceReclaimer::paused_for_test();
        let handle = reclaimer.preview_handle();
        app.shell.runtime.install_preview_retirement(handle.clone());
        for _ in 0..4 {
            handle.try_retire_preview(before.clone()).unwrap();
        }
        app.parked_preview_request = Some(PreviewRequest {
            request_id: 90_002,
            revalidate: true,
            path: b.clone(),
            is_dir: false,
            document: Some(before.clone()),
        });
        responses
            .send(PreviewResponse {
                request_id: pending.request_id,
                path: b.clone(),
                canceled: true,
                preview: String::new(),
                document: None,
                page_error: None,
                is_more: false,
            })
            .unwrap();
        app.poll_preview_response();
        assert!(app.paged_preview_view.revalidate_pending);
        app.switch_to_tab_index(1);
        assert!(
            app.shell.tabs.get(0).unwrap().preview_reload_pending,
            "deactivation must retain a document revalidation intent without a request ID"
        );
        assert!(reclaimer.drain_one_paused_for_test());
        app.poll_preview_response();
        match change {
            "changed" => fs::write(&b, "changed while deferred\n").unwrap(),
            "deleted" => fs::remove_file(&b).unwrap(),
            _ => (),
        }
        app.switch_to_tab_index(0);
        assert!(
            app.shell.indexing.pending_request_id.is_none(),
            "ready tab must not need reindex to recover preview freshness"
        );
        let retry = requests.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(retry.revalidate);
        assert!(Arc::ptr_eq(retry.document.as_ref().unwrap(), &before));
        assert!(reclaimer.drain_one_paused_for_test());
        // Restore the real worker transport to check actual current bytes/metadata.
        app.shell.worker_bus.preview.tx = real_tx;
        app.shell.worker_bus.preview.rx = real_rx;
        app.shell.worker_bus.preview.tx.send(retry).unwrap();
        settle_preview(&mut app);
        match change {
            "unchanged" => assert!(Arc::ptr_eq(
                app.paged_preview_for_current().unwrap(),
                &before
            )),
            "changed" => assert_eq!(
                app.paged_preview_for_current().unwrap().body(),
                "changed while deferred\n"
            ),
            "deleted" => {
                assert!(app.paged_preview_for_current().is_none());
                assert!(app.shell.runtime.preview.contains("file not found"));
            }
            _ => unreachable!(),
        }
    }
    fs::remove_dir_all(root).unwrap();
}

fn comparison_preview_fixture(
    settings: &super::support::TestSettingsScope,
) -> (FlistWalkerApp, PathBuf) {
    let root = test_root("comparison-preview");
    fs::create_dir_all(&root).unwrap();
    for prefix in ["a", "b"] {
        let body: String = (1..=601)
            .map(|line| format!("{prefix}-line-{line}\n"))
            .collect();
        fs::write(root.join(format!("{prefix}.txt")), body).unwrap();
    }
    fs::write(root.join("FileList.txt"), "a.txt\nb.txt\n").unwrap();
    let mut app = settings.app(root.clone(), 50, "'b.txt".into());
    app.shell.ui.show_preview = true;
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_runtime_events();
        if app.shell.indexing.pending_request_id.is_none()
            && !app.shell.search.in_progress()
            && app.paged_preview_for_current().is_some()
            && !app.shell.worker_bus.preview.in_progress
        {
            break;
        }
        assert!(Instant::now() < deadline, "initial search did not settle");
        thread::yield_now();
    }
    app.request_paged_preview_more();
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 600);
    (app, root)
}

#[test]
fn preview_reading_position_is_per_tab_and_document() {
    let settings = test_settings_scope("preview-read-position");
    let (mut app, root) = comparison_preview_fixture(&settings);
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, prefix: &str| {
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| app.run_ui_frame(ui),
        );
        let first_line = out
            .shapes
            .iter()
            .filter_map(|item| {
                let egui::Shape::Text(text) = &item.shape else {
                    return None;
                };
                if !item.clip_rect.intersects(text.visual_bounding_rect()) {
                    return None;
                }
                text.galley
                    .text()
                    .strip_prefix(prefix)?
                    .parse::<usize>()
                    .ok()
            })
            .min()
            .expect("visible numbered text");
        (first_line, app.paged_preview_view.scroll_offset)
    };
    frame(&mut app, "b-line-");
    app.paged_preview_view.scroll_pages = 1;
    let (page, _) = frame(&mut app, "b-line-");
    assert!(page > 1);
    app.paged_preview_view.scroll_pages = (350 / (page - 1) - 1) as i32;
    let before = frame(&mut app, "b-line-");
    assert!((280..=410).contains(&before.0), "{before:?}");
    app.set_entry_kind(&root.join("a.txt"), EntryKind::file());
    app.create_new_tab();
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.paged_preview_for_current().is_none() || app.shell.worker_bus.preview.in_progress {
        app.poll_runtime_events();
        assert!(Instant::now() < deadline, "second tab did not load");
        thread::yield_now();
    }
    frame(&mut app, "a-line-");
    app.paged_preview_view.scroll_pages = 1;
    let other = frame(&mut app, "a-line-");
    assert!(other.0 > 1 && other.0 < 100);
    app.move_tab(0, 1);
    app.switch_to_tab_index(1);
    settle_preview(&mut app);
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 600);
    assert_eq!(frame(&mut app, "b-line-"), before);
    app.reload_paged_preview();
    settle_preview(&mut app);
    assert_eq!(frame(&mut app, "b-line-"), (1, 0.0));
    app.switch_to_tab_index(0);
    settle_preview(&mut app);
    assert_eq!(frame(&mut app, "a-line-"), other);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_search_rechecks_retained_preview_on_return() {
    for change in ["changed", "deleted", "unchanged"] {
        let settings = test_settings_scope("preview-on-return");
        let (mut app, root) = comparison_preview_fixture(&settings);
        let path = root.join("b.txt");
        let before = app.paged_preview_for_current().unwrap().clone();
        let (tx, requests) = mpsc::channel();
        let (responses, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.search.rx = rx;
        app.shell.runtime.query_state.query = "b".into();
        app.enqueue_search_request();
        let request = requests.try_recv().unwrap();
        app.create_new_tab();
        settle_preview(&mut app);
        match change {
            "changed" => fs::write(&path, "replacement body\n").unwrap(),
            "deleted" => fs::remove_file(&path).unwrap(),
            _ => {}
        }
        responses
            .send(SearchResponse {
                request_id: request.request_id,
                results: vec![(path, 1.0)],
                total_match_count: 1,
                sort_mode: request.sort_mode,
                sort_scope: request.sort_scope,
                error: None,
            })
            .unwrap();
        app.poll_search_response();
        assert!(!app.shell.tabs.get(0).unwrap().search_in_progress);
        app.switch_to_tab_index(0);
        settle_preview(&mut app);
        let current = app.paged_preview_for_current();
        match change {
            "changed" => assert!(
                current.unwrap().body() == "replacement body\n",
                "retained obsolete text"
            ),
            "deleted" => {
                assert!(current.is_none());
                assert!(app.shell.runtime.preview.contains("file not found"));
            }
            _ => assert!(Arc::ptr_eq(&before, current.unwrap())),
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn preview_checkbox_reopens_current_row_and_discards_hidden_response() {
    let settings = test_settings_scope("preview-toggle");
    let root = test_root("preview-toggle");
    fs::create_dir_all(&root).unwrap();
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    fs::write(&a, "old body\n").unwrap();
    fs::write(&b, "current body\n").unwrap();
    let mut app = settings.app(root.clone(), 20, String::new());
    app.shell.ui.show_preview = true;
    for path in [&a, &b] {
        app.set_entry_kind(path, EntryKind::file());
    }
    app.replace_results_snapshot(vec![(a.clone(), 1.), (b.clone(), 0.)], true);
    let old_request = app.shell.worker_bus.preview.pending_request_id.unwrap();
    let ctx = egui::Context::default();
    let toggle = |app: &mut FlistWalkerApp| {
        let frame = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| app.run_ui_frame(ui),
            )
        };
        frame(app, vec![]);
        let output = frame(app, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|item| {
                text_shape(&item.shape, "Preview").map(|text| text.visual_bounding_rect().center())
            })
            .unwrap();
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    };
    toggle(&mut app);
    assert!(!app.shell.ui.show_preview);
    assert!(app.shell.worker_bus.preview.pending_request_id.is_none());
    assert!(app.preview_request_tab(old_request).is_none());
    app.move_row(1);
    app.poll_preview_response();
    assert!(app.paged_preview_for_current().is_none());
    let before = app.shell.worker_bus.preview.next_request_id;
    toggle(&mut app);
    assert!(app.shell.ui.show_preview);
    settle_preview(&mut app);
    assert_eq!(app.shell.worker_bus.preview.next_request_id, before + 1);
    let current = app.paged_preview_for_current().unwrap();
    assert_eq!(current.header.path, b);
    assert_eq!(current.body(), "current body\n");
    toggle(&mut app);
    app.replace_results_snapshot(vec![], true);
    toggle(&mut app);
    assert_eq!(app.shell.worker_bus.preview.next_request_id, before + 1);
    fs::remove_dir_all(root).unwrap();
}

fn preview_copy_frame(
    ctx: &egui::Context,
    app: &mut FlistWalkerApp,
    events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> egui::FullOutput {
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 900.),
            )),
            modifiers,
            events,
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    )
}

fn select_preview_text(ctx: &egui::Context, app: &mut FlistWalkerApp, header: bool) {
    use egui::{Event, Modifiers as M};
    for _ in 0..2 {
        preview_copy_frame(ctx, app, vec![], M::NONE);
    }
    let out = preview_copy_frame(ctx, app, vec![], M::NONE);
    let line = |n: usize| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if if header {
                        t.galley.text().starts_with("File: ")
                    } else {
                        t.galley.text() == format!("b-line-{n}")
                    } =>
                {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .unwrap()
    };
    let down = line(2).left_center() + egui::vec2(1., 0.);
    let up = line(6).right_center();
    let hit = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: M::NONE,
    };
    for event in [
        Event::PointerMoved(down),
        hit(down, true),
        Event::PointerMoved(up),
        hit(up, false),
    ] {
        preview_copy_frame(ctx, app, vec![event], M::NONE);
    }
}

#[test]
fn tc_219_preview_selection_follows_text_across_visible_slots() {
    use super::support::copied;
    use egui::{Event, Modifiers as M};

    let settings = test_settings_scope("preview-copy-scroll");
    let (mut app, root) = comparison_preview_fixture(&settings);
    let ctx = egui::Context::default();
    select_preview_text(&ctx, &mut app, false);
    let copy = |app: &mut FlistWalkerApp| {
        copied(preview_copy_frame(
            &ctx,
            app,
            vec![Event::Copy],
            M {
                command: true,
                ..gui_shortcut_modifiers(false)
            },
        ))
    };
    let selected = copy(&mut app);
    assert_eq!(selected.len(), 1);
    assert!(selected[0].contains("b-line-3"));

    // The pointer is still over line 6. Move line 2 to the first visible slot.
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        let stride =
            crate::app::render_panels::preview_paged_row_height(ui) + ui.spacing().item_spacing.y;
        ui.input_mut(|input| input.smooth_scroll_delta.y = -stride);
        app.run_ui_frame(ui);
    });
    let out = preview_copy_frame(&ctx, &mut app, vec![], M::NONE);
    let first = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text().starts_with("b-line-") => Some(t.galley.text()),
        _ => None,
    });
    assert_eq!(first, Some("b-line-2"));
    assert_eq!(copy(&mut app), selected);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn input_ownership_preview_path_copy_preserves_body_selection_and_focus() {
    use super::support::{copied, key_event};
    use egui::{Event, Key, Modifiers as M};

    let settings = test_settings_scope("preview-copy");
    let (mut app, root) = comparison_preview_fixture(&settings);
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, events, modifiers| {
        preview_copy_frame(&ctx, app, events, modifiers)
    };
    let primary = M {
        command: true,
        ..gui_shortcut_modifiers(false)
    };
    let shifted = M {
        shift: true,
        ..primary
    };
    select_preview_text(&ctx, &mut app, false);
    let body = copied(frame(&mut app, vec![Event::Copy], primary));
    assert_eq!(body.len(), 1);
    assert!(body[0].contains("b-line-3"));
    preview_key_frame(&mut app, &ctx, Key::L, shifted, false);
    for (events, modifiers) in [
        (vec![Event::Copy], shifted),
        (vec![key_event(Key::C, shifted)], shifted),
        (vec![key_event(Key::C, shifted), Event::Copy], shifted),
        // Shift can be released after the key event but before rendering.
        (vec![key_event(Key::C, shifted), Event::Copy], primary),
    ] {
        assert_eq!(
            copied(frame(&mut app, events, modifiers)),
            vec![normalize_path_for_display(&root.join("b.txt"))]
        );
        assert_eq!(copied(frame(&mut app, vec![Event::Copy], primary)), body);
        assert!(app.paged_preview_view.controls_focused);
    }
    app.shell.runtime.pinned_paths.insert(root.join("a.txt"));
    assert_eq!(
        copied(frame(&mut app, vec![Event::Copy], shifted)),
        vec![normalize_path_for_display(&root.join("a.txt"))]
    );
    assert_eq!(
        copied(frame(
            &mut app,
            vec![
                key_event(Key::C, shifted),
                Event::Copy,
                key_event(Key::Escape, M::NONE)
            ],
            M::NONE
        )),
        vec![normalize_path_for_display(&root.join("a.txt"))]
    );
    assert!(!app.paged_preview_view.controls_focused);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn input_ownership_preview_accept_does_not_escape_when_pin_moves_to_directory() {
    use super::support::key_event;
    use egui::{Key, Modifiers as M};
    let (mut app, ctx, root) = preview_focus_fixture("pin-leaves-preview");
    let next = root.join("folder");
    app.shell
        .runtime
        .committed_for_test_mut()
        .results
        .push((next.clone(), 0.0));
    app.set_entry_kind(&next, EntryKind::dir());
    app.shell
        .cache
        .preview
        .insert_bounded(next, "folder".into(), 4096);
    app.shell.runtime.tab_pin_moves_to_next_row = true;
    let (tx, rx) = bounded_request_channel::<ActionRequest>(8);
    app.shell.worker_bus.action.tx = tx;
    preview_key_frame(&mut app, &ctx, Key::L, gui_shortcut_modifiers(true), false);
    assert!(app.paged_preview_view.controls_focused);
    let _ = ctx.run_ui(
        egui::RawInput {
            events: vec![key_event(Key::Enter, M::NONE), key_event(Key::Tab, M::NONE)],
            ..Default::default()
        },
        |ui| app.run_ui_frame(ui),
    );
    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert!(app
        .shell
        .runtime
        .pinned_paths
        .contains(&root.join("sample.rs")));
    assert!(
        rx.try_recv().is_err(),
        "preview Enter escaped to the pinned file"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn activation_failed_preview_reload_does_not_forward_accept_to_pins() {
    for disconnect in [false, true] {
        use egui::{Key, Modifiers as M};
        let (mut app, ctx, root) = preview_focus_fixture("failing-reload-probe");
        let (tx, rx) = bounded_request_channel::<ActionRequest>(4);
        app.shell.worker_bus.action.tx = tx;
        let pin = root.join("other.rs");
        fs::write(&pin, "pin").unwrap();
        app.shell.runtime.pinned_paths.insert(pin.clone());
        preview_key_frame(&mut app, &ctx, Key::L, gui_shortcut_modifiers(true), false);
        for _ in 0..2 {
            preview_key_frame(&mut app, &ctx, Key::ArrowRight, M::NONE, false);
        }
        assert!(app.paged_preview_view.controls_focused);
        if !disconnect {
            fs::remove_file(root.join("sample.rs")).unwrap();
        }
        preview_key_frame(&mut app, &ctx, Key::Space, M::NONE, false);
        assert!(app.paged_preview_view.busy);
        if disconnect {
            app.shell.worker_bus.preview.rx = std::sync::mpsc::channel::<PreviewResponse>().1;
            app.poll_preview_response();
            assert_eq!(
                app.paged_preview_view.error,
                Some(PreviewPageError::ReadFailed)
            );
        } else {
            settle_preview(&mut app);
            assert_eq!(
                app.paged_preview_view.error,
                Some(PreviewPageError::NotFound)
            );
        }
        preview_key_frame(&mut app, &ctx, Key::Enter, M::NONE, false);
        assert!(rx.try_recv().is_err());
        assert!(!app.paged_preview_view.controls_focused);
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.run_ui_frame(ui));
        assert!(rx.try_recv().is_err());
        preview_key_frame(&mut app, &ctx, Key::Enter, M::NONE, false);
        assert_eq!(rx.try_recv().unwrap().paths, vec![pin]);
        assert!(rx.try_recv().is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn tc_219_preview_copy_never_borrows_selection_from_another_document() {
    use super::support::copied;
    use egui::{Event, Modifiers as M};
    for (new_tab, header) in [(true, true), (true, false), (false, false), (false, true)] {
        let settings = test_settings_scope("preview-copy-owner");
        let (mut app, root) = comparison_preview_fixture(&settings);
        let ctx = egui::Context::default();
        select_preview_text(&ctx, &mut app, header);
        let copied_before = copied(preview_copy_frame(
            &ctx,
            &mut app,
            vec![Event::Copy],
            M {
                command: true,
                ..gui_shortcut_modifiers(false)
            },
        ));
        assert!(!copied_before.is_empty(), "header={header}");
        if new_tab {
            app.set_entry_kind(&root.join("a.txt"), EntryKind::file());
            app.create_new_tab();
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.paged_preview_for_current().is_none()
                || app.shell.worker_bus.preview.in_progress
            {
                app.poll_runtime_events();
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
        } else {
            fs::copy(root.join("a.txt"), root.join("b.txt")).unwrap();
            app.reload_paged_preview();
            settle_preview(&mut app);
        }
        for _ in 0..3 {
            preview_copy_frame(&ctx, &mut app, vec![], M::NONE);
        }
        assert_eq!(
            app.paged_preview_for_current().unwrap().line(2),
            Some("a-line-3")
        );
        let output = copied(preview_copy_frame(
            &ctx,
            &mut app,
            vec![Event::Copy],
            M {
                command: true,
                ..gui_shortcut_modifiers(false)
            },
        ));
        assert!(output.is_empty(), "tab={new_tab} copied={output:?}");
        fs::remove_dir_all(root).unwrap();
    }
}

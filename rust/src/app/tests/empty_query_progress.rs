use super::*;

fn restored_index_app(mode: usize) -> (FlistWalkerApp, PathBuf, u64) {
    let root = test_root(&format!("empty-query-progress-{mode}"));
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);
    app.initialize_tabs_from_saved(
        vec![SavedTabState {
            root: root.to_string_lossy().to_string(),
            use_filelist: true,
            use_regex: false,
            ignore_case: true,
            include_files: true,
            include_dirs: mode != 1,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            query: "file".into(),
            query_history: Vec::new(),
            tab_accent: None,
            protected: false,
            custom_title: None,
        }],
        0,
    );
    let request = rx.try_recv().expect("restored tab index request");
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.ui.ignore_list_enabled = mode == 2;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["hidden".into()].into());
    // Keep the real index worker's response lane out of this deterministic fixture.
    let (_response_tx, response_rx) = mpsc::channel();
    app.shell.indexing.rx = response_rx;
    (app, root, request.request_id)
}

fn ingest_files(app: &mut FlistWalkerApp, root: &Path, request_id: u64, count: usize) {
    app.queue_index_batch(
        request_id,
        (0..count)
            .map(|i| IndexEntry {
                path: root.join(format!("file-{i}.txt")),
                kind: EntryKind::file(),
                kind_known: true,
            })
            .collect(),
    );
    assert!(app.drain_queued_index_entries(request_id, count));
}

#[test]
fn tc_151_filelist_resume_lends_the_first_prefix_without_cloning_the_catalog() {
    for mode in [0, 1, 2] {
        let (mut app, root, id) = restored_index_app(mode);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        assert!(app.shell.indexing.search_resume_pending);
        ingest_files(&mut app, &root, id, 2048);
        let build = &app.shell.indexing.build;
        let expected = if mode == 0 {
            build.index.entries.as_ptr()
        } else {
            build.incremental_filtered_entries.as_ptr()
        };
        app.maybe_refresh_incremental_search();
        assert!(!app.active_entry_filter_pending(), "mode={mode}");
        let first = rx.try_recv().expect("first live search");
        assert_eq!(first.query, "file");
        assert_eq!(first.entries.len(), 2048);
        assert_eq!(first.entries.as_ptr(), expected);
        assert!(!app.shell.runtime.provisional_entries);
        assert!(!app.shell.indexing.search_resume_pending);
        ingest_files(&mut app, &root, id, 32);
        assert_eq!(first.entries.len(), 2048);
        assert_eq!(app.shell.indexing.build.live_len(), 2080);
        if mode == 0 {
            // Legacy rows before the first query keep their scratch for
            // off-thread retirement. New rows no longer grow it.
            assert_eq!(app.shell.indexing.build.filtered_len(), 2048);
        }
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        assert!(!app.try_finish_active_index_after_pending_drain());
        drop(first);
        assert!(app.try_finish_active_index_after_pending_drain());
        let complete = rx.try_recv().unwrap();
        assert_eq!(complete.entries.len(), 2080);
        assert_eq!(complete.entries[2048].path, root.join("file-0.txt"));
        assert_eq!(app.shell.runtime.all_entries.len(), 2080);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn tc_151_filelist_resume_transfers_prepared_unfiltered_batches_without_scratch() {
    for overlap in [false, true] {
        let root = test_root("tc-151-resume-prepared");
        let mut app = FlistWalkerApp::new(root.clone(), 50, "file".into());
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = tx;
        reset_index_request_state_for_test(&mut app);
        app.shell.runtime.use_filelist = true;
        app.shell.runtime.include_dirs = true;
        app.shell.runtime.include_files = true;
        app.shell.ui.ignore_list_enabled = false;
        app.request_index_refresh();
        let req = rx.try_recv().unwrap();
        let id = req.request_id;
        let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&id].clone();
        let send = crate::app::index_worker::mailbox_response_sink_for_test(
            &req,
            mailbox.clone(),
            app.shell.indexing.latest_request_ids.clone(),
            Arc::new(false.into()),
        );
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        let previous = overlap.then(|| {
            app.update_results();
            rx.try_recv()
                .expect("query submitted before the first batch")
        });
        send(IndexResponse::Started {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        })
        .unwrap();
        mailbox.record_cache_rows(10_000).unwrap();
        send(IndexResponse::Batch {
            request_id: id,
            entries: (0..2048)
                .map(|i| IndexEntry {
                    path: root.join(format!("file-{i}")),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: false,
                })
                .collect(),
        })
        .unwrap();
        app.poll_index_response_with_budget_for_test(Duration::from_secs(2));
        if let Some(previous) = previous {
            assert!(rx.try_recv().is_err());
            assert!(app.shell.indexing.search_rerun_pending);
            assert!(crate::app::result_reducer::apply_active_search_response(
                &mut app,
                SearchResponse {
                    request_id: previous.request_id,
                    results: vec![],
                    total_match_count: 0,
                    sort_mode: previous.sort_mode,
                    sort_scope: previous.sort_scope,
                    error: None
                }
            ));
        }
        let first = rx
            .try_recv()
            .expect("resume without any more index batches");
        assert!(!app.shell.indexing.search_resume_pending);
        assert!(!app.shell.indexing.search_rerun_pending);
        assert_eq!(first.entries.len(), 2048);
        assert_eq!(
            first.entries.as_ptr(),
            app.shell.indexing.build.prefix().as_ptr()
        );
        assert_eq!(
            app.shell
                .indexing
                .build
                .incremental_filtered_entries
                .capacity(),
            0
        );
        assert!(first.entries.capacity() >= 10_000);
        assert!(app.shell.indexing.build.pending_entries.is_empty());
        assert_eq!(app.shell.indexing.build.entry_kind_cache.hints.len(), 2048);
    }
}

#[test]
fn tc_151_filelist_resume_searches_empty_filtered_prefix_and_rechecks_edits() {
    let (mut app, root, id) = restored_index_app(2);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["file".into()].into());
    ingest_files(&mut app, &root, id, 2048);
    app.maybe_refresh_incremental_search();
    let first = rx.try_recv().unwrap();
    assert!(first.entries.is_empty());
    assert!(!app.shell.indexing.search_resume_pending);
    drop(first);
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["hidden".into()].into());
    app.shell.runtime.query_state.query = "file-1".into();
    app.update_results();
    for _ in 0..64 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    let second = rx.try_recv().unwrap();
    assert_eq!(second.entries.len(), 2048);
    assert_eq!(second.query, "file-1");
    assert!(!app.row_activation_enabled());
}

#[test]
fn tc_151_restored_query_clear_retires_obsolete_preparation_and_keeps_ingesting() {
    for mode in 0..3 {
        let (mut app, root, request_id) = restored_index_app(mode);
        ingest_files(&mut app, &root, request_id, 100_000);
        app.apply_entry_filters(true);
        app.poll_active_entry_filter();
        assert!(app.active_entry_filter_pending());
        app.clear_query_and_selection();

        assert!(app.shell.runtime.query_state.query.is_empty());
        assert!(!app.active_entry_filter_pending(), "mode={mode}");
        assert!(!app.shell.search.in_progress());
        assert!(!app.status_line_text().contains("Searching..."));
        assert_eq!(app.shell.runtime.total_match_count, 100_000);
        assert_eq!(app.shell.runtime.results.len(), 50);
        assert_eq!(app.shell.runtime.current_row, Some(0));

        for _ in 0..3 {
            ingest_files(&mut app, &root, request_id, 1);
            app.apply_incremental_empty_query_results();
            assert!(!app.active_entry_filter_pending(), "mode={mode}");
            assert_eq!(
                app.shell.runtime.total_match_count,
                app.shell.indexing.build.index.entries.len()
            );
        }
    }
}

#[test]
fn tc_151_filelist_advance_count_keeps_full_visible_prefix_and_preview() {
    for mode in [0, 1, 2] {
        let (mut app, root, id) = restored_index_app(mode);
        app.clear_query_and_selection();
        app.shell.ui.set_show_preview(true);
        let (tx, preview) = mpsc::channel();
        app.shell.worker_bus.preview.tx = tx;
        ingest_files(&mut app, &root, id, 60);
        app.apply_incremental_empty_query_results();
        assert_eq!(app.shell.runtime.results.len(), 50);
        let rows = app.shell.runtime.results.as_ptr();
        let ranked = app.shell.runtime.base_results.as_ptr();
        let first = preview
            .try_recv()
            .expect("first visible page needs a preview");
        assert_eq!(first.path, root.join("file-0.txt"));
        assert!(!app.paged_preview_view.revalidate_pending);
        for extra in 1..=3 {
            ingest_files(&mut app, &root, id, 1);
            app.apply_incremental_empty_query_results();
            assert_eq!(app.shell.runtime.total_match_count, 60 + extra);
            assert_eq!(app.shell.indexing.last_search_snapshot_len, 60 + extra);
            assert_eq!(app.shell.runtime.results.as_ptr(), rows, "mode={mode}");
            assert_eq!(app.shell.runtime.base_results.as_ptr(), ranked);
            assert_eq!(
                app.shell.worker_bus.preview.pending_request_id,
                Some(first.request_id)
            );
            assert!(!app.paged_preview_view.revalidate_pending);
        }
        if mode == 2 {
            app.queue_index_batch(
                id,
                vec![IndexEntry {
                    path: root.join("hidden.txt"),
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            );
            assert!(app.drain_queued_index_entries(id, 1));
            app.apply_incremental_empty_query_results();
            assert_eq!(app.shell.runtime.results.as_ptr(), rows);
            assert_eq!(app.shell.runtime.total_match_count, 63);
            assert!(!app.paged_preview_view.revalidate_pending);
        }
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        assert!(app.try_finish_active_index_after_pending_drain());
        assert_eq!(app.shell.runtime.total_match_count, 63);
        assert!(
            app.paged_preview_view.revalidate_pending,
            "recheck at commit"
        );
    }
}

#[test]
fn tc_151_filelist_advance_count_checks_both_lists_and_native_spelling() {
    let (mut app, root, id) = restored_index_app(0);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 4);
    app.apply_incremental_empty_query_results();
    ingest_files(&mut app, &root, id, 50);
    app.apply_incremental_empty_query_results();
    assert_eq!(app.shell.runtime.results.len(), 50);
    assert_eq!(app.shell.runtime.results[4].0, root.join("file-0.txt"));
    app.set_current_row(Some(3));
    for change in 0..3 {
        let payload = app.shell.runtime.committed_for_test_mut();
        match change {
            0 => payload.results[3].0 = root.join(".").join("file-3.txt"),
            1 => payload.base_results[3].0 = root.join("different"),
            _ => payload.results[3].1 = 1.0,
        }
        ingest_files(&mut app, &root, id, 1);
        app.apply_incremental_empty_query_results();
        for rows in [&app.shell.runtime.results, &app.shell.runtime.base_results] {
            assert_eq!(rows[3].0.as_os_str(), root.join("file-3.txt").as_os_str());
            assert_eq!(rows[3].1, 0.0);
        }
        assert_eq!(app.shell.runtime.current_row, Some(3));
    }
}

#[test]
fn tc_151_empty_query_filtered_batches_reuse_candidates_without_preparation() {
    for mode in [1, 2] {
        let (mut app, root, request_id) = restored_index_app(mode);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, request_id, 20_000);
        app.apply_incremental_empty_query_results();
        assert!(!app.active_entry_filter_pending(), "mode={mode}");
        assert_eq!(app.shell.runtime.total_match_count, 20_000);
        assert_eq!(app.shell.runtime.results.len(), 50);
    }
}

#[test]
fn tc_151_query_after_live_empty_results_prepares_current_candidates() {
    for (mode, all_matches) in (0..3).flat_map(|mode| [(mode, false), (mode, true)]) {
        let (mut app, root, request_id) = restored_index_app(mode);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, request_id, 2048);
        app.apply_incremental_empty_query_results();
        let incremental_ptr = app
            .shell
            .indexing
            .build
            .incremental_filtered_entries
            .as_ptr();
        let incremental_capacity = app
            .shell
            .indexing
            .build
            .incremental_filtered_entries
            .capacity();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = if all_matches { "" } else { "file" }.into();
        if all_matches {
            app.shell.runtime.result_sort_mode = ResultSortMode::NameAsc;
            app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;
        }
        app.update_results();
        for _ in 0..100 {
            if !app.active_entry_filter_pending() {
                break;
            }
            app.poll_active_entry_filter();
        }
        assert!(!app.active_entry_filter_pending());
        let request = rx
            .try_recv()
            .expect("search resumes without another index batch");
        assert_eq!(request.entries.len(), 2048, "mode={mode}");
        if mode != 0 {
            let shared = app.shell.indexing.build.filtered_prefix.as_ref().unwrap();
            assert!(Arc::ptr_eq(shared, &request.entries));
            assert_eq!(
                shared.as_ptr(),
                incremental_ptr,
                "proven membership owner must be reused"
            );
            assert_eq!(shared.capacity(), incremental_capacity);
        }
        assert_eq!(request.query, if all_matches { "" } else { "file" });
        assert_eq!(request.sort_scope, app.shell.runtime.result_sort_scope);
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn tc_151_live_empty_gui_sort_prepares_current_candidates() {
    for (mode, metadata_sort) in (0..3).flat_map(|mode| [(mode, false), (mode, true)]) {
        let (mut app, root, request_id) = restored_index_app(mode);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, request_id, 2048);
        app.apply_incremental_empty_query_results();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        if metadata_sort {
            app.select_result_sort_mode(ResultSortMode::ModifiedDesc);
        } else {
            app.select_result_sort_mode(ResultSortMode::NameAsc);
            app.set_result_sort_scope(ResultSortScope::AllMatches);
        }
        for _ in 0..100 {
            if !app.active_entry_filter_pending() {
                break;
            }
            app.poll_active_entry_filter();
        }
        assert!(!app.active_entry_filter_pending());
        let request = rx.try_recv().expect("GUI sort submits current candidates");
        assert_eq!(
            request.entries.len(),
            2048,
            "mode={mode}, metadata={metadata_sort}"
        );
        assert_eq!(request.sort_scope, ResultSortScope::AllMatches);
        assert!(rx.try_recv().is_err(), "only one authoritative request");
    }
}

#[test]
fn tc_151_empty_query_filter_change_never_reuses_old_membership() {
    let (mut app, root, request_id) = restored_index_app(1);
    ingest_files(&mut app, &root, request_id, 2048);
    app.clear_query_and_selection();
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["file-1".into()].into());
    app.shell.ui.ignore_list_enabled = true;
    app.apply_entry_filters(true);
    assert!(app.active_entry_filter_pending());
    for _ in 0..100 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    assert!(!app.active_entry_filter_pending());
    let expected = app
        .shell
        .indexing
        .build
        .index
        .entries
        .iter()
        .filter(|entry| !entry.path.to_string_lossy().contains("file-1"))
        .count();
    assert_eq!(app.shell.runtime.total_match_count, expected);
    assert!(app
        .shell
        .runtime
        .results
        .iter()
        .all(|(path, _)| !path.to_string_lossy().contains("file-1")));
    ingest_files(&mut app, &root, request_id, 1);
    app.apply_incremental_empty_query_results();
    assert!(!app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.total_match_count, expected + 1);
}

#[test]
fn tc_151_empty_query_clear_full_reclaimer_retains_owner_and_retries() {
    let _observer_guard = lock_reclaim_drop_observer_for_test();
    let (mut app, root, request_id) = restored_index_app(0);
    ingest_files(&mut app, &root, request_id, 100_000);
    app.apply_entry_filters(true);
    app.poll_active_entry_filter();
    let previous = app.shell.runtime.results.clone();
    app.shell.tabs.pause_resource_reclaimer();
    for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut retired = RetiredIndexBuildResources::empty();
        retired.set_stale_index_entries(vec![IndexEntry {
            path: root.join("retired"),
            kind: EntryKind::file(),
            kind_known: true,
        }]);
        assert!(app
            .shell
            .tabs
            .try_retire_index_build_resources(retired)
            .is_ok());
    }
    app.clear_query_and_selection();
    assert!(app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.results, previous);
    assert_eq!(
        app.shell.indexing.build.incremental_filtered_entries.len(),
        100_000
    );
    for _ in 0..3 {
        app.poll_active_entry_filter();
        assert!(app.active_entry_filter_pending());
    }
    app.shell.tabs.resume_resource_reclaimer();
    // Failed submissions discard only their emptied wrapper on the UI. Observe
    // the successful submission after capacity is available to track the scratch.
    let (drop_tx, drop_rx) = mpsc::channel();
    set_reclaim_drop_observer(Some(drop_tx));
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 100_000);
    assert_eq!(app.shell.runtime.results.len(), 50);
    assert!(app
        .shell
        .indexing
        .build
        .incremental_filtered_entries
        .is_empty());
    let dropped_on = drop_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    set_reclaim_drop_observer(None);
    assert_eq!(dropped_on, "flistwalker-tab-reclaimer");
    ingest_files(&mut app, &root, request_id, 1);
}

#[test]
fn tc_151_rendered_cancel_cancels_search_and_ignores_late_response() {
    for key in [egui::Key::Escape, egui::Key::G] {
        let (mut app, root, request_id) = restored_index_app(1);
        app.shell.runtime.emacs_keybindings_enabled = true;
        ingest_files(&mut app, &root, request_id, 2048);
        app.apply_entry_filters(true);
        let (response_tx, response_rx) = mpsc::channel();
        app.shell.search.rx = response_rx;
        let (obsolete_id, cancel) = app.shell.search.begin_active_request(app.current_tab_id());
        let modifiers = egui::Modifiers {
            ctrl: key == egui::Key::G,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ui| {
                ui.ctx()
                    .memory_mut(|memory| memory.request_focus(app.shell.ui.query_input_id));
                app.run_ui_frame(ui);
            },
        );
        assert!(app.shell.runtime.query_state.query.is_empty());
        assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
        assert!(!app.active_entry_filter_pending());
        assert_eq!(app.shell.runtime.total_match_count, 2048);
        response_tx
            .send(SearchResponse {
                request_id: obsolete_id,
                results: vec![(root.join("obsolete"), 9.0)],
                total_match_count: 1,
                sort_mode: ResultSortMode::Score,
                sort_scope: ResultSortScope::ShownResults,
                error: None,
            })
            .unwrap();
        app.poll_search_response();
        assert_eq!(app.shell.runtime.total_match_count, 2048);
        assert_eq!(app.shell.runtime.results[0].0, root.join("file-0.txt"));
    }
}

#[test]
fn tc_151_empty_query_replace_all_discards_old_filtered_prefix() {
    let (mut app, root, request_id) = restored_index_app(2);
    ingest_files(&mut app, &root, request_id, 2048);
    app.clear_query_and_selection();
    assert!(
        app.try_apply_replace_all_response(IndexResponse::ReplaceAll {
            request_id,
            entries: vec![
                IndexEntry {
                    path: root.join("replacement"),
                    kind: EntryKind::file(),
                    kind_known: true
                },
                IndexEntry {
                    path: root.join("hidden"),
                    kind: EntryKind::file(),
                    kind_known: true
                },
            ],
        })
    );
    assert!(app.drain_queued_index_entries(request_id, 2));
    app.apply_incremental_empty_query_results();
    assert!(!app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.total_match_count, 1);
    assert_eq!(app.shell.runtime.results[0].0, root.join("replacement"));
}

#[test]
fn tc_151_empty_query_all_filtered_terminal_uses_complete_empty_snapshot() {
    let (mut app, root, request_id) = restored_index_app(2);
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["file".into()].into());
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, request_id, 20_000);
    app.apply_incremental_empty_query_results();
    assert_eq!(app.shell.runtime.total_match_count, 0);
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    tx.send(IndexResponse::Finished {
        request_id,
        source: IndexSource::Walker,
    })
    .unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert!(
        !app.active_entry_filter_pending(),
        "an empty filtered snapshot is complete too"
    );
    assert_eq!(app.shell.indexing.pending_request_id, None);
    assert_eq!(app.shell.runtime.total_match_count, 0);
    assert_eq!(app.shell.runtime.current_row, None);
}

#[test]
fn tc_151_empty_query_kind_change_refilters_membership_before_reuse() {
    let (mut app, root, request_id) = restored_index_app(1);
    ingest_files(&mut app, &root, request_id, 2048);
    app.clear_query_and_selection();
    let changed = root.join("file-0.txt");
    app.set_entry_kind(&changed, EntryKind::dir());
    app.shell
        .indexing
        .build
        .resolved_kind_updates
        .push((changed.clone(), EntryKind::dir()));
    app.apply_incremental_empty_query_results();
    assert!(app.active_entry_filter_pending());
    for _ in 0..100 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    assert!(!app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.total_match_count, 2047);
    assert!(!app
        .shell
        .runtime
        .results
        .iter()
        .any(|(path, _)| path == &changed));
    app.apply_incremental_empty_query_results();
    assert!(!app.active_entry_filter_pending());
}

#[test]
fn tc_151_empty_query_case_change_rechecks_ignore_membership() {
    let (mut app, root, request_id) = restored_index_app(2);
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["FILE-".into()].into());
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, request_id, 2048);
    app.apply_incremental_empty_query_results();
    assert_eq!(app.shell.runtime.total_match_count, 0);
    app.shell.runtime.ignore_case = false;
    app.apply_entry_filters(true);
    for _ in 0..100 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    assert!(!app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.total_match_count, 2048);
    app.apply_incremental_empty_query_results();
    assert!(!app.active_entry_filter_pending());
}

#[test]
fn tc_151_empty_query_runtime_frames_keep_batch_ingestion_progressing() {
    let (mut app, root, request_id) = restored_index_app(1);
    app.clear_query_and_selection();
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    for batch in 0..20 {
        tx.send(IndexResponse::Batch {
            request_id,
            entries: (0..1024)
                .map(|i| IndexEntry {
                    path: root.join(format!("batch-{batch}-{i}")),
                    kind: EntryKind::file(),
                    kind_known: true,
                })
                .collect(),
        })
        .unwrap();
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
        app.poll_active_entry_filter();
        assert!(!app.active_entry_filter_pending(), "batch={batch}");
        assert_eq!(
            app.shell.indexing.build.index.entries.len(),
            (batch + 1) * 1024
        );
        assert_eq!(app.shell.runtime.total_match_count, (batch + 1) * 1024);
    }
}

fn click_ignore_case(app: &mut FlistWalkerApp) {
    let ctx = egui::Context::default();
    let frame = |app: &mut FlistWalkerApp, events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| super::super::render_panels::render_top_panel(app, ui),
        )
    };
    for _ in 0..3 {
        frame(app, vec![]);
    }
    let output = frame(app, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.job.text == "Ignore Case" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("Ignore Case checkbox label is rendered");
    for pressed in [true, false] {
        frame(
            app,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(
        !app.shell.runtime.ignore_case,
        "actual checkbox changed case"
    );
}

#[test]
fn tc_151_rendered_case_toggle_refreshes_ignore_membership() {
    for (live, query) in [(true, ""), (false, ""), (true, "file"), (false, "file")] {
        let (mut app, root, request_id) = restored_index_app(2);
        app.shell.runtime.ignore_list_terms = Arc::new(vec!["FILE-".into()].into());
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, request_id, 2048);
        app.apply_incremental_empty_query_results();
        assert_eq!(app.shell.runtime.total_match_count, 0);
        if !live {
            app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
                request_id,
                source: IndexSource::Walker,
            });
            assert!(app.try_finish_active_index_after_pending_drain());
        }
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = query.into();
        click_ignore_case(&mut app);
        for _ in 0..100 {
            if !app.active_entry_filter_pending() {
                break;
            }
            app.poll_active_entry_filter();
        }
        assert!(!app.active_entry_filter_pending());
        if query.is_empty() {
            assert_eq!(app.shell.runtime.total_match_count, 2048, "live={live}");
        } else {
            assert_eq!(
                rx.try_recv()
                    .expect("case toggle dispatches search")
                    .entries
                    .len(),
                2048,
                "live={live}"
            );
        }
    }
}

#[test]
fn tc_151_known_candidate_preparation_advances_beyond_unknown_budget() {
    let (mut app, root, request_id) = restored_index_app(0);
    ingest_files(&mut app, &root, request_id, 100_000);
    app.apply_entry_filters(true);
    app.poll_active_entry_filter_with_budget(Duration::from_secs(1));
    let cursor = app
        .shell
        .indexing
        .build
        .active_filter
        .as_ref()
        .unwrap()
        .cursor;
    assert!(
        cursor > 512,
        "known candidates must not be paced at 512 per frame: {cursor}"
    );
    assert!(cursor <= 32768);
}

#[test]
fn tc_151_terminal_scratch_backpressure_preserves_owner_and_last_good() {
    for (disconnected, capture_filelist) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let (mut app, root, request_id) = restored_index_app(0);
        ingest_files(&mut app, &root, request_id, 20_000);
        app.shell
            .runtime
            .replace_results(vec![(root.join("last-good"), 1.0)]);
        app.shell.runtime.set_total_match_count(7);
        app.shell.runtime.set_current_row(Some(0));
        let previous_entries = Arc::clone(&app.shell.runtime.entries);
        let scratch = &app.shell.indexing.build.incremental_filtered_entries;
        let (ptr, cap) = (scratch.as_ptr(), scratch.capacity());
        assert_eq!(scratch.len(), 20_000);
        if disconnected {
            app.shell.tabs.disconnect_resource_reclaimer();
        } else {
            app.shell.tabs.pause_resource_reclaimer();
            for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
                let mut retired = RetiredIndexBuildResources::empty();
                retired.set_stale_index_entries(vec![IndexEntry {
                    path: root.join("retired"),
                    kind: EntryKind::file(),
                    kind_known: true,
                }]);
                assert!(app
                    .shell
                    .tabs
                    .try_retire_index_build_resources(retired)
                    .is_ok());
            }
        }
        let (filelist_tx, _filelist_rx) = mpsc::channel();
        app.shell.worker_bus.filelist.tx = filelist_tx;
        if capture_filelist {
            app.shell.features.filelist.workflow.pending_after_index =
                Some(PendingFileListAfterIndex {
                    tab_id: app.current_tab_id().unwrap(),
                    root: root.clone(),
                    index_request_id: Some(request_id),
                });
        }
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id,
            source: IndexSource::Walker,
        });
        for _ in 0..3 {
            assert!(!app.try_finish_active_index_after_pending_drain());
            let scratch = &app.shell.indexing.build.incremental_filtered_entries;
            assert_eq!(
                (scratch.as_ptr(), scratch.capacity(), scratch.len()),
                (ptr, cap, 20_000)
            );
            assert_eq!(
                app.shell
                    .indexing
                    .pending_finish
                    .as_ref()
                    .unwrap()
                    .request_id,
                request_id
            );
            assert!(Arc::ptr_eq(&previous_entries, &app.shell.runtime.entries));
            assert_eq!(
                app.shell.runtime.results,
                vec![(root.join("last-good"), 1.0)]
            );
            assert_eq!(app.shell.runtime.total_match_count, 7);
            assert_eq!(app.shell.runtime.current_row, Some(0));
        }
        app.shell.tabs.resume_resource_reclaimer();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !app.try_finish_active_index_after_pending_drain() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(app.shell.indexing.pending_finish.is_none());
        assert_eq!(
            app.shell
                .indexing
                .build
                .incremental_filtered_entries
                .capacity(),
            0
        );
        assert_eq!(app.shell.runtime.entries.len(), 20_000);
        assert!(
            !app.try_finish_active_index_after_pending_drain(),
            "settles once"
        );
    }
}

#[test]
fn tc_151_terminal_scratch_retires_on_reclaimer_thread() {
    let _observer_guard = lock_reclaim_drop_observer_for_test();
    let (mut app, root, request_id) = restored_index_app(0);
    ingest_files(&mut app, &root, request_id, 20_000);
    let (tx, rx) = mpsc::channel();
    set_reclaim_drop_observer(Some(tx));
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id,
        source: IndexSource::Walker,
    });
    assert!(app.try_finish_active_index_after_pending_drain());
    let dropped_on = rx.recv_timeout(Duration::from_secs(3));
    set_reclaim_drop_observer(None);
    assert_eq!(dropped_on.unwrap(), "flistwalker-tab-reclaimer");
    assert_eq!(
        app.shell
            .indexing
            .build
            .incremental_filtered_entries
            .capacity(),
        0
    );
}

/// Measures warm release GUI dispatch, excluding fixture creation/compilation.
/// OS event delivery is separate; egui receives a real focused TextEdit event.
#[test]
#[ignore = "release GUI preparation latency guard; run explicitly"]
fn perf_live_query_input_to_dispatch_100k() {
    for count in [100_000, 500_000] {
        for mode in 0..3 {
            let mut samples = Vec::new();
            for _ in 0..5 {
                let (mut app, root, request_id) = restored_index_app(mode);
                // FileList locks both kind toggles; use the Walker GUI source for
                // the file-only mode so rendering does not trigger a new index.
                if mode == 1 {
                    app.shell.indexing.build.index.source = IndexSource::Walker;
                }
                let (_index_tx, index_rx) = mpsc::channel();
                app.shell.indexing.rx = index_rx;
                app.clear_query_and_selection();
                ingest_files(&mut app, &root, request_id, count);
                app.apply_incremental_empty_query_results();
                let (search_tx, search_rx) = mpsc::channel();
                app.shell.search.tx = search_tx;
                let ctx = egui::Context::default();
                let frame = |app: &mut FlistWalkerApp, events| {
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1600.0, 900.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            ui.ctx().memory_mut(|memory| {
                                memory.request_focus(app.shell.ui.query_input_id)
                            });
                            app.run_ui_frame(ui);
                        },
                    )
                };
                for _ in 0..3 {
                    frame(&mut app, vec![]);
                }
                let started = Instant::now();
                frame(&mut app, vec![egui::Event::Text("file".into())]);
                assert_eq!(app.shell.runtime.query_state.query, "file");
                app.queue_index_batch(
                    request_id,
                    vec![IndexEntry {
                        path: root.join("queued-next-file"),
                        kind: EntryKind::file(),
                        kind_known: true,
                    }],
                );
                let mut polls = 0;
                let mut max_poll = Duration::ZERO;
                let request = loop {
                    if let Ok(request) = search_rx.try_recv() {
                        break request;
                    }
                    assert!(
                        started.elapsed() < Duration::from_secs(10),
                        "dispatch stalled"
                    );
                    // Match a 16ms frame cadence, including computation/render time.
                    let next_frame = started + Duration::from_millis(16 * (polls + 1));
                    thread::sleep(next_frame.saturating_duration_since(Instant::now()));
                    let poll = Instant::now();
                    app.poll_active_entry_filter();
                    max_poll = max_poll.max(poll.elapsed());
                    polls += 1;
                    frame(&mut app, vec![]);
                };
                let dispatch = started.elapsed();
                assert_eq!(request.entries.len(), count);
                assert!(
                    app.drain_queued_index_entries(request_id, 1),
                    "queued ingestion resumes after preparation"
                );
                let resumed = started.elapsed();
                eprintln!("TC-151 count={count} mode={mode} polls={polls} dispatch_ms={:.3} resumed_ms={:.3} max_poll_ms={:.3}", dispatch.as_secs_f64()*1000.0, resumed.as_secs_f64()*1000.0, max_poll.as_secs_f64()*1000.0);
                samples.push(dispatch);
            }
            samples.sort();
            eprintln!(
                "TC-151 count={count} mode={mode} median_ms={:.3} maximum_ms={:.3}",
                samples[2].as_secs_f64() * 1000.0,
                samples[4].as_secs_f64() * 1000.0
            );
            if count == 100_000 {
                assert!(
                    samples[2] <= Duration::from_millis(100),
                    "100k median responsiveness target"
                );
                assert!(
                    samples[4] <= Duration::from_millis(250),
                    "100k maximum responsiveness ceiling"
                );
            }
        }
    }
}

#[test]
fn tc_151_partial_incremental_reuse_cancel_keeps_filtered_subset() {
    let (mut app, root, request_id) = restored_index_app(2);
    app.clear_query_and_selection();
    app.queue_index_batch(
        request_id,
        (0..100_000)
            .map(|i| IndexEntry {
                path: root.join(format!(
                    "{}-{i}",
                    if i % 2 == 0 { "file" } else { "hidden" }
                )),
                kind: EntryKind::file(),
                kind_known: true,
            })
            .collect(),
    );
    assert!(app.drain_queued_index_entries(request_id, 100_000));
    app.apply_incremental_empty_query_results();
    assert_eq!(app.shell.runtime.total_match_count, 50_000);
    let ptr = app
        .shell
        .indexing
        .build
        .incremental_filtered_entries
        .as_ptr();
    app.shell.runtime.query_state.query = "file".into();
    // Exercise the bounded preparation path explicitly. Query edits
    // can now dispatch the original filtered allocation directly.
    app.request_active_entry_filter(false);
    app.poll_active_entry_filter_with_budget(Duration::from_secs(1));
    assert!(app.active_entry_filter_pending());
    app.clear_query_and_selection();
    assert!(!app.active_entry_filter_pending());
    assert_eq!(app.shell.runtime.total_match_count, 50_000);
    assert_eq!(
        app.shell
            .indexing
            .build
            .incremental_filtered_entries
            .as_ptr(),
        ptr
    );
    ingest_files(&mut app, &root, request_id, 1);
    app.apply_incremental_empty_query_results();
    assert_eq!(app.shell.runtime.total_match_count, 50_001);
}

#[test]
fn tc_151_incremental_reuse_publication_backpressure_preserves_both_owners() {
    for disconnected in [false, true] {
        let (mut app, root, request_id) = restored_index_app(2);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, request_id, 2048);
        app.apply_incremental_empty_query_results();
        let ptr = app
            .shell
            .indexing
            .build
            .incremental_filtered_entries
            .as_ptr();
        app.shell.runtime.replace_visible_entries(Arc::new(
            (0..2048)
                .map(|i| file_entry(root.join(format!("last-good-{i}"))))
                .collect(),
        ));
        let previous = Arc::clone(&app.shell.runtime.entries);
        let previous_results = app.shell.runtime.results.clone();
        if disconnected {
            app.shell.tabs.disconnect_resource_reclaimer();
        } else {
            app.shell.tabs.pause_resource_reclaimer();
            for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
                let mut retired = RetiredIndexBuildResources::empty();
                retired.set_stale_index_entries(vec![IndexEntry {
                    path: root.join("held"),
                    kind: EntryKind::file(),
                    kind_known: true,
                }]);
                assert!(app
                    .shell
                    .tabs
                    .try_retire_index_build_resources(retired)
                    .is_ok());
            }
        }
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "file".into();
        // Exercise the bounded preparation path explicitly. Query edits
        // can now dispatch the original filtered allocation directly.
        app.request_active_entry_filter(false);
        for _ in 0..3 {
            app.poll_active_entry_filter_with_budget(Duration::from_secs(1));
            assert!(app.active_entry_filter_pending());
            assert!(Arc::ptr_eq(&previous, &app.shell.runtime.entries));
            assert_eq!(app.shell.runtime.results, previous_results);
            assert_eq!(
                app.shell
                    .indexing
                    .build
                    .incremental_filtered_entries
                    .as_ptr(),
                ptr
            );
            assert_eq!(
                app.shell.indexing.build.incremental_filtered_entries.len(),
                2048
            );
            assert!(rx.try_recv().is_err());
        }
        app.shell.tabs.resume_resource_reclaimer();
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.active_entry_filter_pending() {
            assert!(Instant::now() < deadline);
            app.poll_active_entry_filter();
            thread::yield_now();
        }
        assert_eq!(rx.try_recv().unwrap().entries.len(), 2048);
        assert_eq!(
            app.shell
                .indexing
                .build
                .incremental_filtered_entries
                .as_ptr(),
            ptr
        );
    }
}

#[test]
fn tc_151_incremental_reuse_kind_revision_restarts_with_new_membership() {
    let (mut app, root, request_id) = restored_index_app(1);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, request_id, 100_000);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    // Exercise the bounded preparation path explicitly. Query edits
    // can now dispatch the original filtered allocation directly.
    app.request_active_entry_filter(false);
    app.poll_active_entry_filter_with_budget(Duration::from_secs(1));
    assert!(app.active_entry_filter_pending());
    let changed = root.join("file-0.txt");
    let (kind_tx, kind_rx) = mpsc::channel();
    app.shell.worker_bus.kind.rx = kind_rx;
    kind_tx
        .send(KindResolveResponse {
            tab_id: app.current_tab_id().unwrap(),
            epoch: app.shell.indexing.kind_resolution_epoch,
            path: changed.clone(),
            kind: Some(EntryKind::dir()),
        })
        .unwrap();
    app.poll_kind_response();
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        thread::yield_now();
    }
    let request = rx.try_recv().unwrap();
    assert_eq!(request.entries.len(), 99_999);
    assert!(!request.entries.iter().any(|entry| entry.path == changed));
    assert!(rx.try_recv().is_err());
}
#[test]
fn tc_151_live_dispatch_lends_prefix_and_includes_new_rows_on_reentry() {
    let (mut app, root, id) = restored_index_app(0);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 100_000);
    app.apply_incremental_empty_query_results();
    let ptr = app.shell.indexing.build.index.entries.as_ptr();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    let first = rx.try_recv().expect("dispatch without a full UI copy");
    assert_eq!(first.entries.as_ptr(), ptr);
    assert_eq!(first.entries.len(), 100_000);
    assert!(app
        .shell
        .indexing
        .build
        .incremental_filtered_entries
        .is_empty());
    app.queue_index_batch(
        id,
        vec![IndexEntry {
            path: root.join("needle.txt"),
            kind: EntryKind::file(),
            kind_known: true,
        }],
    );
    assert!(app.drain_queued_index_entries(id, 1));
    assert_eq!(first.entries.len(), 100_000);
    let cancel = Arc::clone(&first.cancel);
    drop(first);
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    let next = rx.try_recv().expect("dispatch includes the appended row");
    assert!(cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(next.entries.len(), 100_001);
    assert_eq!(next.entries[100_000].path(), root.join("needle.txt"));
    assert_eq!(next.entries[99_999].path(), root.join("file-99999.txt"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn tc_151_filtered_reentry_uses_latest_ingested_candidates() {
    let (mut app, root, id) = restored_index_app(2);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 2048);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    for expected in [2048, 2049] {
        app.shell.runtime.query_state.query = format!("file-{expected}");
        app.update_results();
        for _ in 0..20 {
            if !app.active_entry_filter_pending() {
                break;
            }
            app.poll_active_entry_filter();
        }
        let req = rx.try_recv().unwrap();
        assert_eq!(req.entries.len(), expected);
        app.queue_index_batch(
            id,
            ["hidden-2049", "file-2049"]
                .map(|s| IndexEntry {
                    path: root.join(s),
                    kind: EntryKind::file(),
                    kind_known: true,
                })
                .to_vec(),
        );
        assert!(app.drain_queued_index_entries(id, 2));
    }
}
#[test]
fn tc_151_busy_search_prefix_keeps_order_through_edits_and_clear() {
    let (mut app, root, id) = restored_index_app(0);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 4096);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    let held = rx.try_recv().unwrap();
    app.shell.runtime.query_state.query = "other".into();
    app.update_results();
    let second = rx.try_recv().unwrap();
    assert!(Arc::ptr_eq(&held.entries, &second.entries));
    assert!(held.cancel.load(std::sync::atomic::Ordering::Acquire));
    app.queue_index_batch(
        id,
        ["last", "last"]
            .map(|name| IndexEntry {
                path: root.join(name),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .to_vec(),
    );
    assert!(app.drain_queued_index_entries(id, 2));
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 4098);
    assert_eq!(
        build.entry_kind_cache.hints.get_split(
            &root.join("last"),
            build.prefix(),
            &build.index.entries
        ),
        EntryKind::filelist_hint(1)
    );
    app.shell.runtime.query_state.query = "last".into();
    app.update_results();
    assert!(second.cancel.load(std::sync::atomic::Ordering::Acquire));
    for _ in 0..100 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    let third = rx.try_recv().unwrap();
    assert_eq!(third.entries.len(), 4098);
    assert_eq!(&third.entries[..4096], held.entries.as_slice());
    assert!(third.entries[4096..]
        .iter()
        .all(|e| e.path() == root.join("last")));
    app.clear_query_and_selection();
    assert_eq!(app.shell.runtime.total_match_count, 4098);
    assert_eq!(app.shell.runtime.results[0].0, root.join("file-0.txt"));
    assert!(third.cancel.load(std::sync::atomic::Ordering::Acquire));
}

#[test]
fn tc_151_terminal_and_tab_switch_keep_the_whole_borrowed_index() {
    for demote in [false, true] {
        let (mut app, root, id) = restored_index_app(0);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, id, 4096);
        app.apply_incremental_empty_query_results();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "file".into();
        app.update_results();
        let held = rx.try_recv().unwrap();
        app.queue_index_batch(
            id,
            vec![IndexEntry {
                path: root.join("final"),
                kind: EntryKind::file(),
                kind_known: true,
            }],
        );
        assert!(app.drain_queued_index_entries(id, 1));
        let source = IndexSource::FileList(root.join("FileList.txt"));
        if demote {
            app.create_new_tab();
            app.handle_background_index_response(
                0,
                IndexResponse::Finished {
                    request_id: id,
                    source,
                },
            );
            assert!(app
                .shell
                .tabs
                .get(0)
                .unwrap()
                .index_state
                .pending_index_finish
                .is_some());
        } else {
            app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
                request_id: id,
                source,
            });
            app.shell.indexing.in_progress = false;
            assert!(!app.try_finish_active_index_after_pending_drain());
        }
        drop(held);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.indexing.request_tabs.contains_key(&id) {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            thread::sleep(Duration::from_millis(1));
        }
        let entries = if demote {
            &app.shell
                .tabs
                .get(0)
                .unwrap()
                .result_state
                .committed
                .all_entries
        } else {
            &app.shell.runtime.all_entries
        };
        assert_eq!(entries.len(), 4097);
        assert_eq!(entries[4095].path(), root.join("file-4095.txt"));
        assert_eq!(entries[4096].path(), root.join("final"));
    }
}

#[test]
fn tc_151_lent_prefix_limits_new_rows_and_stop_revokes_the_reader() {
    let (mut app, root, id) = restored_index_app(0);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 1024);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    let held = rx.try_recv().unwrap();
    ingest_files(&mut app, &root, id, 40_000);
    assert_eq!(app.shell.indexing.build.live_len(), 1024 + 32_768);
    assert!(!app.drain_queued_index_entries(id, 1));
    app.stop_current_indexing();
    assert!(held.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(app.shell.indexing.build.live_len(), 0);
    assert!(!app.shell.indexing.request_tabs.contains_key(&id));
}

#[test]
fn tc_151_reentry_after_case_change_cannot_search_an_outdated_prefix() {
    let (mut app, root, id) = restored_index_app(1);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 2048);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    for _ in 0..20 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    assert_eq!(rx.try_recv().unwrap().entries.len(), 2048);
    app.queue_index_batch(
        id,
        vec![IndexEntry {
            path: root.join("Latest"),
            kind: EntryKind::file(),
            kind_known: true,
        }],
    );
    assert!(app.drain_queued_index_entries(id, 1));
    app.set_ignore_case(false);
    app.shell.runtime.query_state.query = "Latest".into();
    app.update_results();
    for _ in 0..20 {
        if !app.active_entry_filter_pending() {
            break;
        }
        app.poll_active_entry_filter();
    }
    let req = rx.try_iter().last().unwrap();
    assert_eq!(req.query, "Latest");
    assert!(!req.ignore_case);
    assert_eq!(req.entries.len(), 2049);
    assert_eq!(req.entries.last().unwrap().path(), root.join("Latest"));
}

#[test]
fn tc_151_clear_while_terminal_waits_for_search_uses_the_live_prefix() {
    let (mut app, root, id) = restored_index_app(0);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 2048);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    let held = rx.try_recv().unwrap();
    ingest_files(&mut app, &root, id, 2);
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id: id,
        source: IndexSource::Walker,
    });
    app.shell.indexing.in_progress = false;
    assert!(!app.try_finish_active_index_after_pending_drain());
    app.clear_query_and_selection();
    assert!(held.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(app.shell.runtime.total_match_count, 2050);
    assert_eq!(app.shell.runtime.results[0].0, root.join("file-0.txt"));
}

#[test]
fn tc_151_committed_ignore_reuses_only_the_same_policy_and_source() {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let entries = Arc::new(
        (0..4096)
            .map(|i| {
                file_entry(
                    root.join(["Hidden.txt", "visible.txt", "hidden.txt", "visible.txt"][i % 4]),
                )
            })
            .collect(),
    );
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&entries), entries);
    let finish = |app: &mut FlistWalkerApp| {
        let start = Instant::now();
        while app.active_entry_filter_pending() {
            assert!(start.elapsed() < Duration::from_secs(5));
            app.poll_active_entry_filter();
            thread::yield_now();
        }
    };
    app.apply_entry_filters(true);
    finish(&mut app);
    assert_eq!(app.shell.runtime.entries.len(), 2048);
    let previous = Arc::clone(&app.shell.runtime.entries);
    app.apply_entry_filters(true);
    finish(&mut app);
    assert!(Arc::ptr_eq(&previous, &app.shell.runtime.entries));
    app.set_ignore_case(false);
    finish(&mut app);
    assert_eq!(app.shell.runtime.entries.len(), 3072);
    assert_eq!(app.shell.runtime.entries[0].path, root.join("Hidden.txt"));
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["visible".into()].into());
    app.apply_entry_filters(true);
    finish(&mut app);
    assert_eq!(app.shell.runtime.entries.len(), 2048);
    assert_eq!(app.shell.runtime.entries[1].path, root.join("hidden.txt"));
    let other = Arc::new(vec![file_entry(root.join("changed.txt")); 4096]);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&other), other);
    app.apply_entry_filters(true);
    finish(&mut app);
    assert_eq!(app.shell.runtime.entries.len(), 4096);
}

#[test]
fn tc_151_committed_ignore_completes_without_gui_scanning() {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let entries = Arc::new(vec![file_entry(root.join("hidden.txt")); 40_000]);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&entries), entries);
    app.apply_entry_filters(true);
    assert_eq!(app.shell.runtime.entries.len(), 40_000);
    let start = Instant::now();
    while app.active_entry_filter_pending() {
        // No candidate scanning budget on this thread. Only accept a finished snapshot.
        app.poll_active_entry_filter_with_budget(Duration::ZERO);
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "GUI still has to scan candidates"
        );
        thread::yield_now();
    }
    assert!(app.shell.runtime.entries.is_empty());
    assert_eq!(app.shell.runtime.total_match_count, 0);
}

#[test]
fn tc_151_committed_ignore_supersession_and_worker_loss_keep_last_good() {
    for full in [true, false] {
        let (mut app, root, _) = restored_index_app(2);
        reset_index_request_state_for_test(&mut app);
        app.clear_query_and_selection();
        let rows = Arc::new(
            (0..4096)
                .map(|i| {
                    file_entry(root.join(if i % 2 == 0 {
                        "Hidden.txt"
                    } else {
                        "hidden.txt"
                    }))
                })
                .collect(),
        );
        app.shell
            .runtime
            .install_entry_snapshots(Arc::clone(&rows), Arc::clone(&rows));
        let (tx, rx) = mpsc::sync_channel(1);
        app.shell.worker_runtime.as_mut().unwrap().ignore_filter = Some(tx);
        app.apply_entry_filters(true);
        // Repeating a request must keep the original slot. Losing its
        // consumer must not make an empty result look like completion.
        app.apply_entry_filters(false);
        app.poll_active_entry_filter_with_budget(Duration::MAX);
        assert!(Arc::ptr_eq(&rows, &app.shell.runtime.entries));
        if full {
            app.set_ignore_case(false);
            // The old queued request still occupies the only slot.
            app.poll_active_entry_filter();
        }
        drop(rx);
        let start = Instant::now();
        while app.active_entry_filter_pending() {
            assert!(start.elapsed() < Duration::from_secs(3));
            assert!(Arc::ptr_eq(&rows, &app.shell.runtime.entries));
            app.poll_active_entry_filter();
        }
        assert_eq!(app.shell.runtime.entries.len(), if full { 2048 } else { 0 });
        if full {
            assert!(app
                .shell
                .runtime
                .entries
                .iter()
                .all(|row| row.path.ends_with("Hidden.txt")));
        }
        // The channel is now disconnected. A new rule must still take effect.
        app.shell.runtime.ignore_list_terms = Arc::new(vec!["unrelated".into()].into());
        app.apply_entry_filters(true);
        while app.active_entry_filter_pending() {
            assert!(start.elapsed() < Duration::from_secs(5));
            app.poll_active_entry_filter();
        }
        assert_eq!(app.shell.runtime.entries.len(), 4096);
    }
}

#[test]
fn tc_153_committed_ignore_shutdown_joins_filter_and_rejects_late_work() {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let rows = Arc::new(vec![file_entry(root.join("hidden.txt")); 40_000]);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&rows), Arc::clone(&rows));
    app.apply_entry_filters(true);
    assert!(app
        .shell
        .worker_runtime
        .as_ref()
        .unwrap()
        .worker_names()
        .iter()
        .any(|name| name == "ignore-filter"));
    app.set_ignore_case(false);
    let summary = app
        .shutdown_workers_with_timeout(FlistWalkerApp::worker_join_timeout(), "ignore-filter")
        .unwrap();
    assert!(summary.pending.is_empty());
    assert!(summary.panicked.is_empty());
    assert_eq!(summary.joined, summary.total);
}

#[test]
fn tc_151_committed_ignore_preserves_allocation_weight_until_retirement() {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let rows = Arc::new(vec![file_entry(root.join("hidden.txt")); 4096]);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&rows), Arc::clone(&rows));
    app.shell.tabs.pause_resource_reclaimer();
    for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut retired = RetiredIndexBuildResources::empty();
        retired.set_stale_index_entries(vec![IndexEntry {
            path: root.join("retired"),
            kind: EntryKind::file(),
            kind_known: true,
        }]);
        assert!(app
            .shell
            .tabs
            .try_retire_index_build_resources(retired)
            .is_ok());
    }

    app.apply_entry_filters(true);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        let pending = app.shell.indexing.build.active_filter.as_ref().unwrap();
        if pending.cursor == rows.len() {
            break;
        }
        thread::yield_now();
    }
    assert!(Arc::ptr_eq(&rows, &app.shell.runtime.entries));
    let held = app.shell.indexing.build.take_reclaimable();
    let weight = held.heavy_resource_weight();
    app.shell.indexing.build.restore_reclaimable(held);
    app.shell.tabs.resume_resource_reclaimer();
    assert!(
        weight >= 2 * rows.len(),
        "source and empty result allocation: {weight}"
    );
    assert_eq!(app.shell.indexing.build.heavy_resource_weight(), weight);
    while app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 0);
}

#[test]
fn tc_151_lend_current_membership_and_retry_after_reader_releases() {
    for mode in [2, 1, 0] {
        let (mut app, root, id) = restored_index_app(mode);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, id, 40_000);
        app.apply_incremental_empty_query_results();
        let build = &app.shell.indexing.build;
        let ptr = if mode == 0 {
            build.index.entries.as_ptr()
        } else {
            build.incremental_filtered_entries.as_ptr()
        };
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "file".into();
        app.update_results();
        let held = rx.try_recv().expect("share filtered rows on the edit");
        assert_eq!(held.entries.as_ptr(), ptr);
        app.queue_index_batch(
            id,
            ["hidden", "needle"]
                .map(|name| IndexEntry {
                    path: root.join(name),
                    kind: EntryKind::file(),
                    kind_known: true,
                })
                .to_vec(),
        );
        assert!(app.drain_queued_index_entries(id, 2));
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        assert!(held.cancel.load(std::sync::atomic::Ordering::Acquire));
        drop(held);
        app.poll_active_entry_filter();
        let current = rx
            .try_recv()
            .expect("retry before scanning a frame of rows");
        let expected = if mode == 2 { 40_001 } else { 40_002 };
        assert_eq!(current.entries.len(), expected);
        assert_eq!(current.entries.last().unwrap().path(), root.join("needle"));
        app.clear_query_and_selection();
        assert_eq!(app.shell.runtime.total_match_count, expected);
        assert_eq!(app.shell.runtime.results[0].0, root.join("file-0.txt"));
    }
}

fn live_search_before_finish(
    mode: usize,
) -> (FlistWalkerApp, mpsc::Receiver<SearchRequest>, PathBuf) {
    let (mut app, root, id) = restored_index_app(mode);
    app.clear_query_and_selection();
    ingest_files(&mut app, &root, id, 60);
    app.apply_incremental_empty_query_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "file".into();
    app.update_results();
    let req = rx.try_recv().unwrap();
    assert_eq!(req.entries.len(), 60);
    let initial = SearchResponse {
        request_id: req.request_id,
        results: req
            .entries
            .iter()
            .take(50)
            .map(|entry| (entry.path.to_path_buf(), 1.0))
            .collect(),
        total_match_count: 60,
        sort_mode: req.sort_mode,
        sort_scope: req.sort_scope,
        error: None,
    };
    drop(req);
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app, initial
    ));
    app.set_current_row(Some(4));
    ingest_files(&mut app, &root, id, 3);
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id: id,
        source: IndexSource::FileList(root.join("FileList.txt")),
    });
    app.shell.indexing.in_progress = false;
    (app, rx, root)
}

#[test]
fn tc_151_live_score_keeps_a_page_received_while_away_from_the_tab() {
    for failed in [false, true] {
        let (mut app, root, id) = restored_index_app(0);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, id, 60);
        app.apply_incremental_empty_query_results();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        let (answers, inbox) = mpsc::channel();
        app.shell.search.rx = inbox;
        app.shell.runtime.query_state.query = "file".into();
        app.update_results();
        let req = rx.try_recv().unwrap();
        let owner = app.current_tab_id();
        app.create_new_tab();
        assert_ne!(app.current_tab_id(), owner);
        let selected = root.join("file-32.txt");
        answers
            .send(SearchResponse {
                request_id: req.request_id,
                results: vec![(selected.clone(), 4.0)],
                total_match_count: 1,
                sort_mode: req.sort_mode,
                sort_scope: req.sort_scope,
                error: failed.then(|| "rejected search".into()),
            })
            .unwrap();
        drop(req);
        app.poll_search_response();
        assert!(app.shell.runtime.results.is_empty());
        app.switch_to_tab_index(0);
        assert_eq!(app.current_tab_id(), owner);
        assert!(rx.try_recv().is_err());
        if failed {
            assert!(app.shell.indexing.build.live_score.is_none());
            continue;
        }
        assert_eq!(app.shell.runtime.results[0].0, selected);
        let rows = app.shell.runtime.results.as_ptr();
        ingest_files(&mut app, &root, id, 3);
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        assert!(app.try_finish_active_index_after_pending_drain());
        let final_req = rx.try_recv().unwrap();
        assert_eq!(final_req.entries.len(), 63);
        assert_eq!(app.shell.runtime.total_match_count, 1);
        assert_eq!(app.shell.runtime.results.as_ptr(), rows);
        assert_eq!(app.shell.runtime.results[0].0, selected);
        assert!(!app.row_activation_enabled());
        assert!(!app.selection_activation_enabled());
    }
}

#[test]
fn tc_151_live_score_keeps_the_same_rows_until_the_terminal_search_replies() {
    for mode in [0, 1, 2] {
        let (mut app, rx, root) = live_search_before_finish(mode);
        let rows = app.shell.runtime.results.as_ptr();
        assert!(app.try_finish_active_index_after_pending_drain());
        let req = rx.try_recv().unwrap();
        assert_eq!(req.entries.len(), 63);
        assert_eq!(app.shell.runtime.results.len(), 50);
        assert_eq!(app.shell.runtime.results.as_ptr(), rows);
        assert_eq!(app.shell.runtime.current_row, Some(4));
        assert_eq!(app.shell.runtime.total_match_count, 60);
        assert!(!app.row_activation_enabled());
        assert!(!app.selection_activation_enabled());
        let final_result = |request_id| SearchResponse {
            request_id,
            results: vec![(root.join("file-2.txt"), 2.0)],
            total_match_count: 1,
            sort_mode: req.sort_mode,
            sort_scope: req.sort_scope,
            error: None,
        };
        assert!(!crate::app::result_reducer::apply_active_search_response(
            &mut app,
            final_result(req.request_id - 1)
        ));
        assert_eq!(app.shell.runtime.results.as_ptr(), rows);
        assert!(crate::app::result_reducer::apply_active_search_response(
            &mut app,
            final_result(req.request_id)
        ));
        assert_eq!(app.shell.runtime.results.len(), 1);
        assert_eq!(app.shell.runtime.results[0].0, root.join("file-2.txt"));
        assert_eq!(app.shell.runtime.current_row, Some(0));
        assert_eq!(app.shell.runtime.total_match_count, 1);
        assert!(app.row_activation_enabled());
    }
}

#[test]
fn tc_151_live_score_keeps_a_confirmed_page_while_a_same_query_refresh_releases_its_prefix() {
    let (mut app, rx, root) = live_search_before_finish(2);
    let rows = app.shell.runtime.results.as_ptr();
    let pending = app.shell.indexing.pending_finish.take().unwrap();
    app.shell.indexing.in_progress = true;
    ingest_files(&mut app, &root, pending.request_id, 2048);
    app.shell.indexing.last_incremental_results_refresh = Instant::now() - Duration::from_secs(2);
    app.maybe_refresh_incremental_search();
    let refresh = rx.try_recv().expect("same-query refresh");
    assert_eq!(refresh.entries.len(), 2111);
    app.shell.indexing.pending_finish = Some(pending);
    app.shell.indexing.in_progress = false;
    assert!(!app.try_finish_active_index_after_pending_drain());
    let id = refresh.request_id;
    // The runtime polls index before search. The worker releases the
    // catalog before the GUI can poll its response.
    drop(refresh);
    assert!(app.try_finish_active_index_after_pending_drain());
    let final_request = rx.try_recv().unwrap();
    assert_ne!(id, final_request.request_id);
    assert_eq!(app.shell.runtime.results.as_ptr(), rows);
    assert_eq!(app.shell.runtime.total_match_count, 60);
    assert!(!app.row_activation_enabled());
    assert!(!crate::app::result_reducer::apply_active_search_response(
        &mut app,
        SearchResponse {
            request_id: id,
            results: vec![],
            total_match_count: 0,
            sort_mode: ResultSortMode::Score,
            sort_scope: ResultSortScope::ShownResults,
            error: None
        }
    ));
    assert_eq!(app.shell.runtime.results.as_ptr(), rows);
}

#[test]
fn tc_151_live_score_keeps_a_page_from_a_provisional_filtered_snapshot() {
    for mode in [0, 1, 2] {
        let (mut app, root, id) = restored_index_app(mode);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        ingest_files(&mut app, &root, id, 2048);
        app.apply_entry_filters(false);
        assert!(app.active_entry_filter_pending());
        for _ in 0..64 {
            app.poll_active_entry_filter();
            if !app.active_entry_filter_pending() {
                break;
            }
        }
        assert!(!app.active_entry_filter_pending());
        let req = rx.try_recv().expect("provisional search");
        assert!(app.shell.runtime.provisional_entries);
        assert!(Arc::ptr_eq(&req.entries, &app.shell.runtime.entries));
        assert!(!app.shell.indexing.build.live_results_only);
        assert!(crate::app::result_reducer::apply_active_search_response(
            &mut app,
            SearchResponse {
                request_id: req.request_id,
                results: vec![(root.join("file-0.txt"), 2.0)],
                total_match_count: 1,
                sort_mode: req.sort_mode,
                sort_scope: req.sort_scope,
                error: None
            }
        ));
        drop(req);
        let rows = app.shell.runtime.results.as_ptr();
        ingest_files(&mut app, &root, id, 3);
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        assert!(app.try_finish_active_index_after_pending_drain());
        assert_eq!(rx.try_recv().unwrap().entries.len(), 2051);
        assert_eq!(app.shell.runtime.results.as_ptr(), rows, "mode={mode}");
        assert_eq!(app.shell.runtime.total_match_count, 1);
        assert!(!app.row_activation_enabled());
    }
}

#[test]
fn tc_151_live_score_requeries_a_same_length_replacement_before_retaining_its_results() {
    let (mut app, root, id) = restored_index_app(2);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    ingest_files(&mut app, &root, id, 60);
    app.apply_entry_filters(false);
    let req = rx.try_recv().unwrap();
    assert!(app.shell.runtime.provisional_entries);
    assert!(Arc::ptr_eq(&req.entries, &app.shell.runtime.entries));
    assert_eq!(req.entries[0].path, root.join("file-0.txt"));
    assert!(
        app.try_apply_replace_all_response(IndexResponse::ReplaceAll {
            request_id: id,
            entries: (0..60)
                .map(|i| IndexEntry {
                    path: root.join(format!("replacement-{i}.txt")),
                    kind: EntryKind::file(),
                    kind_known: true,
                })
                .collect(),
        })
    );
    assert!(app.drain_queued_index_entries(id, 60));
    app.shell.runtime.query_state.query = "replacement".into();
    app.update_results();
    let current = rx.try_recv().unwrap();
    assert_eq!(current.entries.len(), 60);
    assert_eq!(current.entries[0].path, root.join("replacement-0.txt"));
    assert!(req.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app,
        SearchResponse {
            request_id: current.request_id,
            results: vec![(current.entries[0].path.to_path_buf(), 1.0)],
            total_match_count: 1,
            sort_mode: current.sort_mode,
            sort_scope: current.sort_scope,
            error: None,
        }
    ));
    drop(current);
    app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
        request_id: id,
        source: IndexSource::FileList(root.join("FileList.txt")),
    });
    app.shell.indexing.in_progress = false;
    assert!(app.try_finish_active_index_after_pending_drain());
    assert_eq!(
        app.shell.runtime.results[0].0,
        root.join("replacement-0.txt")
    );
    assert!(!app.row_activation_enabled());
}

#[test]
fn tc_151_live_score_allows_navigation_and_rejects_a_superseded_final_search() {
    let (mut app, rx, root) = live_search_before_finish(0);
    assert!(app.try_finish_active_index_after_pending_drain());
    let first = rx.try_recv().unwrap();
    app.set_current_row(Some(10));
    app.set_result_sort_mode(ResultSortMode::NameAsc);
    let next = rx.try_recv().unwrap();
    assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(app.shell.runtime.current_row, Some(10));
    assert!(!app.row_activation_enabled());
    let respond = |app: &mut FlistWalkerApp, req: &SearchRequest| {
        crate::app::result_reducer::apply_active_search_response(
            app,
            SearchResponse {
                request_id: req.request_id,
                results: vec![
                    (root.join("file-12.txt"), 2.0),
                    (root.join("file-10.txt"), 1.0),
                ],
                total_match_count: 2,
                sort_mode: req.sort_mode,
                sort_scope: req.sort_scope,
                error: None,
            },
        )
    };
    assert!(!respond(&mut app, &first));
    assert_eq!(app.shell.runtime.results.len(), 50);
    assert!(respond(&mut app, &next));
    assert_eq!(app.shell.runtime.total_match_count, 2);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert_eq!(app.shell.runtime.results[0].0, root.join("file-10.txt"));
    assert!(app.row_activation_enabled());
}

#[test]
fn tc_151_live_score_rejects_changed_context_or_an_unconfirmed_page() {
    for change in 0..8 {
        let (mut app, rx, root) = live_search_before_finish(0);
        match change {
            0 => app.shell.runtime.query_state.query = "other".into(),
            1 => app.shell.runtime.use_regex = !app.shell.runtime.use_regex,
            2 => app.shell.runtime.ignore_case = !app.shell.runtime.ignore_case,
            3 => app.shell.runtime.ignore_list_terms = Arc::new(vec!["other".into()].into()),
            4 => {
                app.shell.indexing.build.index.source =
                    IndexSource::FileList(root.join("different.txt"))
            }
            5 => app.shell.runtime.limit += 1,
            6 => app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches,
            _ => {
                app.shell.runtime.query_state.query = "pending".into();
                app.update_results();
            }
        }
        assert!(app.try_finish_active_index_after_pending_drain());
        let req = rx.try_recv().unwrap();
        assert_eq!(req.entries.len(), 63);
        assert_eq!(req.query, app.shell.runtime.query_state.query);
        assert!(app.shell.runtime.results.is_empty(), "change={change}");
        assert!(!app.row_activation_enabled());
    }
}

#[test]
fn tc_151_live_score_survives_a_full_reclaimer_and_an_empty_final_reply() {
    let (mut app, rx, root) = live_search_before_finish(2);
    let rows = app.shell.runtime.results.as_ptr();
    app.shell.tabs.pause_resource_reclaimer();
    for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut retired = RetiredIndexBuildResources::empty();
        retired.set_stale_index_entries(vec![IndexEntry {
            path: root.join("retired"),
            kind: EntryKind::file(),
            kind_known: true,
        }]);
        assert!(app
            .shell
            .tabs
            .try_retire_index_build_resources(retired)
            .is_ok());
    }
    assert!(!app.try_finish_active_index_after_pending_drain());
    assert_eq!(app.shell.runtime.results.as_ptr(), rows);
    assert!(rx.try_recv().is_err());
    app.shell.tabs.resume_resource_reclaimer();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !app.try_finish_active_index_after_pending_drain() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(app.shell.runtime.results.as_ptr(), rows);
    let req = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app,
        SearchResponse {
            request_id: req.request_id,
            results: vec![],
            total_match_count: 0,
            sort_mode: req.sort_mode,
            sort_scope: req.sort_scope,
            error: None,
        }
    ));
    assert!(app.shell.runtime.results.is_empty());
    assert_eq!(app.shell.runtime.current_row, None);
    assert_eq!(app.shell.runtime.total_match_count, 0);
}

#[test]
fn tc_151_live_score_does_not_follow_a_hierarchy_replacement() {
    let (mut app, rx, root) = live_search_before_finish(0);
    let pending = app.shell.indexing.pending_finish.take().unwrap();
    app.shell.indexing.in_progress = true;
    let id = pending.request_id;
    assert!(
        app.try_apply_replace_all_response(IndexResponse::ReplaceAll {
            request_id: id,
            entries: (0..64)
                .map(|i| IndexEntry {
                    path: root.join(format!("replacement-{i}.txt")),
                    kind: EntryKind::file(),
                    kind_known: true,
                })
                .collect(),
        })
    );
    assert!(app.drain_queued_index_entries(id, 64));
    app.shell.indexing.pending_finish = Some(pending);
    app.shell.indexing.in_progress = false;
    assert!(app.try_finish_active_index_after_pending_drain());
    let req = rx.try_recv().unwrap();
    assert_eq!(req.entries.len(), 64);
    assert_eq!(req.entries[0].path, root.join("replacement-0.txt"));
    assert!(app.shell.runtime.results.is_empty());
    assert!(!app.row_activation_enabled());
}

#[test]
fn tc_151_edit_while_terminal_waits_for_reader_uses_final_membership() {
    for mode in [0, 2] {
        let (mut app, root, id) = restored_index_app(mode);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, id, 2048);
        app.apply_incremental_empty_query_results();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "file".into();
        app.update_results();
        let held = rx.try_recv().unwrap();
        ingest_files(&mut app, &root, id, 2);
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        assert!(!app.try_finish_active_index_after_pending_drain());
        app.shell.runtime.query_state.query = "latest".into();
        app.update_results();
        assert!(held.cancel.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            rx.try_recv().is_err(),
            "must not query the previous committed snapshot"
        );
        assert!(!app.row_activation_enabled());
        assert!(!app.selection_activation_enabled());
        drop(held);
        assert!(app.try_finish_active_index_after_pending_drain());
        let req = rx.try_recv().unwrap();
        assert_eq!(req.entries.len(), 2050);
        assert_eq!(req.query, "latest");
        assert!(rx.try_recv().is_err());
        assert!(!app.row_activation_enabled());
        let (response_tx, response_rx) = mpsc::channel();
        app.shell.search.rx = response_rx;
        response_tx
            .send(SearchResponse {
                request_id: req.request_id,
                results: vec![(root.join("latest"), 1.0)],
                total_match_count: 1,
                sort_mode: ResultSortMode::Score,
                sort_scope: ResultSortScope::ShownResults,
                error: None,
            })
            .unwrap();
        app.poll_search_response();
        assert_eq!(app.shell.runtime.results[0].0, root.join("latest"));
        assert!(app.row_activation_enabled());
        assert!(app.selection_activation_enabled());
    }
}

#[test]
fn tc_151_stopping_deferred_search_keeps_previous_rows_guarded() {
    for background in [false, true] {
        let (mut app, root, id) = restored_index_app(2);
        app.clear_query_and_selection();
        ingest_files(&mut app, &root, id, 2048);
        app.apply_incremental_empty_query_results();
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "file".into();
        app.update_results();
        let _held = rx.try_recv().unwrap();
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        });
        app.shell.indexing.in_progress = false;
        app.shell.runtime.query_state.query = "latest".into();
        app.update_results();
        assert!(!app.row_activation_enabled());
        if background {
            app.create_new_tab();
            assert_eq!(app.shell.tabs.active_tab_index(), 1);
        }
        app.shell.tabs.disconnect_resource_reclaimer();
        app.stop_all_indexing();
        if background {
            let tab = app.shell.tabs.get(0).unwrap();
            assert!(tab.index_state.pending_index_finish.is_none());
            assert!(tab.query_state.activation_index_floor > id);
        } else {
            assert!(app.shell.indexing.pending_finish.is_none());
            assert!(!app.row_activation_enabled());
            app.restart_current_index();
            assert!(!app.row_activation_enabled());
        }
        app.shell.tabs.resume_resource_reclaimer();
    }
}

#[test]
fn tc_155_expired_drain_does_not_prepare_ignore_matcher() {
    let (mut app, root, id) = restored_index_app(2);
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["never-match".into()].into());
    app.queue_index_batch(
        id,
        vec![IndexEntry {
            path: root.join("visible"),
            kind: EntryKind::file(),
            kind_known: true,
        }],
    );
    crate::query::reset_compile_counts();
    assert!(!app.drain_queued_index_entries_with_budget(id, Instant::now(), Duration::ZERO, 1));
    assert_eq!(crate::query::ignore_compile_count(), 0);
    assert!(app.drain_queued_index_entries(id, 1));
    assert_eq!(crate::query::ignore_compile_count(), 1);
    assert_eq!(app.shell.indexing.build.filtered_len(), 1);
}

#[test]
fn tc_237_cached_kind_only_filter_finishes_without_gui_scanning() {
    for enabled in [false, true] {
        let (mut app, root, _) = restored_index_app(2);
        reset_index_request_state_for_test(&mut app);
        app.clear_query_and_selection();
        app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
        app.shell.runtime.use_filelist = true;
        app.shell.ui.ignore_list_enabled = enabled;
        if enabled {
            app.shell.runtime.ignore_list_terms = Arc::default();
        }
        let all = Arc::new(
            (0..60_000)
                .map(|i| {
                    Entry::new(
                        root.join(format!("hidden-{i}")),
                        EntryKind::filelist_hint((i % 6) as u8),
                    )
                })
                .collect(),
        );
        app.shell
            .runtime
            .install_entry_snapshots(Arc::clone(&all), Arc::clone(&all));
        app.shell.runtime.set_cached_filelist_filters(true);
        let epoch = app.shell.indexing.next_request_id;
        app.shell.runtime.include_dirs = false;
        app.maybe_reindex_from_filter_toggles(false, false, true, false);
        assert!(app.active_entry_filter_pending());
        assert!(Arc::ptr_eq(&all, &app.shell.runtime.entries));
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.active_entry_filter_pending() {
            app.poll_active_entry_filter_with_budget(Duration::ZERO);
            assert!(
                Instant::now() < deadline,
                "GUI still has to scan cached kinds"
            );
            thread::yield_now();
        }
        assert_eq!(app.shell.runtime.total_match_count, 20_000);
        assert_eq!(app.shell.indexing.next_request_id, epoch);
        assert!(app.shell.runtime.entries.iter().eq(all
            .iter()
            .filter(|e| e.matches_filelist_filter(true, false))));
        if !enabled {
            app.shell.ui.ignore_list_enabled = true;
            app.apply_entry_filters(false);
            let deadline = Instant::now() + Duration::from_secs(3);
            while app.active_entry_filter_pending() {
                app.poll_active_entry_filter();
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            assert_eq!(app.shell.runtime.total_match_count, 0);
        }
    }
}

#[test]
fn tc_151_foreground_search_completes_while_background_is_blocked() {
    use crate::app::pipeline_owner::PipelineOwner;
    let (mut app, root, _) = restored_index_app(0);
    reset_index_request_state_for_test(&mut app);
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    let tab = app.shell.tabs.get_mut(0).unwrap();
    tab.result_state.committed.entries = Arc::new(vec![file_entry(root.join("background"))]);
    tab.query_state.query = "background".into();
    let active = Arc::new(vec![file_entry(root.join("active"))]);
    app.shell
        .runtime
        .install_entry_snapshots(active.clone(), active);
    // Hold the worker just before it evaluates the background request.
    let (tx, rx) = mpsc::channel();
    let real = std::mem::replace(&mut app.shell.search.tx, tx);
    PipelineOwner::new(&mut app).enqueue_search_request_for_tab_index(0);
    app.shell.search.tx = real;
    let background = rx.try_recv().unwrap();
    let observation = crate::app::worker::search_perf::register(&background.cancel);
    let pause = observation.lock().unwrap();
    app.shell.search.tx.send(background).unwrap();
    app.shell.runtime.query_state.query = "active".into();
    app.update_results();
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.shell.search.in_progress() && Instant::now() < deadline {
        app.poll_search_response();
        thread::yield_now();
    }
    let waiting = app.shell.search.in_progress();
    assert!(app.shell.tabs.get(0).unwrap().search_in_progress);
    drop(pause);
    assert!(!waiting, "foreground request stuck behind a background tab");
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.shell.tabs.get(0).unwrap().search_in_progress {
        assert!(Instant::now() < deadline);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .unwrap()
            .result_state
            .committed
            .total_match_count,
        1
    );
    assert_eq!(app.shell.runtime.results[0].0, root.join("active"));
}

#[test]
fn tc_151_committed_worker_uses_original_root_rules_during_reload() {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let mut rules = crate::ignore_list::IgnoreRules::default();
    rules.root = Some(root.clone());
    rules.patterns =
        crate::ignore_list::Patterns::compile(&[(r"^private\.txt$".into(), false)]).unwrap();
    app.shell.runtime.ignore_list_terms = Arc::new(rules);
    let entries = Arc::new(vec![file_entry(root.join("private.txt")); 4096]);
    app.shell.runtime.replace_all_entries(Arc::clone(&entries));
    app.shell.runtime.replace_visible_entries(entries);
    let mut replacement = crate::ignore_list::IgnoreRules::from(vec!["other".into()]);
    replacement.root = Some(root);
    app.shell.runtime.ignore_list_terms = Arc::new(replacement);
    app.shell.indexing.build.filelist_reload = true;
    app.apply_entry_filters(true);
    let start = Instant::now();
    while app.active_entry_filter_pending() {
        app.poll_active_entry_filter_with_budget(Duration::ZERO);
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::yield_now();
    }
    assert!(app.shell.runtime.entries.is_empty());
}

fn finish_unrelated_index_during_committed_filter(background: bool, reload: bool) {
    let (mut app, root, _) = restored_index_app(2);
    reset_index_request_state_for_test(&mut app);
    app.clear_query_and_selection();
    let entries = Arc::new(vec![file_entry(root.join("hidden.txt")); 4096]);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&entries), entries);
    app.shell
        .indexing
        .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
    let (requests, queued) = bounded_request_channel(2);
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.tx = requests;
    app.shell.indexing.rx = rx;
    if reload {
        app.reload_filelist_in_background();
        app.apply_entry_filters(true);
    } else {
        app.apply_entry_filters(false);
        app.check_inherited_ignore_list();
    }
    assert!(app.active_entry_filter_pending());
    let request_id = queued.try_recv().unwrap().request_id;
    if background {
        app.create_new_tab();
    }
    let terminal = if reload {
        IndexResponse::Failed {
            request_id,
            error: "reload failed".into(),
        }
    } else {
        IndexResponse::Canceled { request_id }
    };
    if background {
        app.handle_background_index_response(0, terminal);
        app.switch_to_tab_index(0);
    } else {
        tx.send(terminal).unwrap();
        app.poll_index_response();
        // The active reader holds the mailbox until the filter settles.
        assert_eq!(app.shell.indexing.pending_request_id, Some(request_id));
    }
    let start = Instant::now();
    while app.active_entry_filter_pending()
        || app.shell.indexing.pending_request_id == Some(request_id)
    {
        app.poll_index_response();
        app.poll_active_entry_filter();
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::yield_now();
    }
    assert!(app.shell.indexing.pending_request_id.is_none());
    assert_eq!(app.shell.runtime.all_entries.len(), 4096);
    assert_eq!(app.shell.runtime.entries.len(), 0);
    assert!(app.shell.runtime.results.is_empty());
}

#[test]
fn tc_151_active_filter_survives_unchanged_rules() {
    finish_unrelated_index_during_committed_filter(false, false);
}
#[test]
fn tc_151_background_filter_survives_unchanged_rules() {
    finish_unrelated_index_during_committed_filter(true, false);
}
#[test]
fn tc_151_active_filter_survives_failed_reload() {
    finish_unrelated_index_during_committed_filter(false, true);
}
#[test]
fn tc_151_background_filter_survives_failed_reload() {
    finish_unrelated_index_during_committed_filter(true, true);
}

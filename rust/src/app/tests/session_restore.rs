use super::support::settle_settings_commit;
use super::*;

fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

#[test]
fn sanitize_saved_tabs_keeps_missing_roots_lazy_and_clamps_active_tab() {
    let root = test_root("saved-tabs-sanitize");
    fs::create_dir_all(&root).expect("create root");
    let missing_root = root.join("missing");
    let tabs = vec![
        SavedTabState {
            root: root.to_string_lossy().to_string(),
            use_filelist: true,
            use_regex: false,
            ignore_case: true,
            include_files: true,
            include_dirs: true,
            max_depth: crate::indexer::MaxDepth::limited(2).expect("valid depth"),
            follow_links: true,
            query: "ok".to_string(),
            query_history: Vec::new(),
            tab_accent: Some(TabAccentColor::Teal),
            protected: false,
            custom_title: None,
        },
        SavedTabState {
            root: missing_root.to_string_lossy().to_string(),
            use_filelist: false,
            use_regex: true,
            ignore_case: true,
            include_files: true,
            include_dirs: false,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            query: "skip".to_string(),
            query_history: Vec::new(),
            tab_accent: Some(TabAccentColor::Amber),
            protected: false,
            custom_title: None,
        },
    ];

    let (sanitized, active) =
        FlistWalkerApp::sanitize_saved_tabs(&tabs, Some(99), true).expect("sanitized tabs");
    assert_eq!(sanitized.len(), 2);
    assert_eq!(active, 1);
    assert_eq!(sanitized[0].query, "ok");
    assert_eq!(sanitized[0].tab_accent, Some(TabAccentColor::Teal));
    assert_eq!(sanitized[0].max_depth.value(), Some(2));
    assert!(sanitized[0].follow_links);
    assert_eq!(PathBuf::from(&sanitized[1].root), missing_root);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn choose_startup_root_prefers_last_root_over_default_root() {
    let fallback_root = PathBuf::from("/fallback");
    let last_root = PathBuf::from("/last");
    let default_root = PathBuf::from("/default");

    let chosen = FlistWalkerApp::choose_startup_root(
        fallback_root.clone(),
        false,
        true,
        None,
        Some(last_root.clone()),
        Some(default_root),
    );

    assert_eq!(chosen, last_root);
}

#[test]
fn choose_startup_root_prefers_default_root_when_restore_tabs_is_disabled() {
    let fallback_root = PathBuf::from("/fallback");
    let last_root = PathBuf::from("/last");
    let default_root = PathBuf::from("/default");

    let chosen = FlistWalkerApp::choose_startup_root(
        fallback_root,
        false,
        false,
        None,
        Some(last_root),
        Some(default_root.clone()),
    );

    assert_eq!(chosen, default_root);
}

#[test]
fn choose_startup_root_keeps_missing_saved_roots_lazy() {
    let fallback_root = PathBuf::from("/fallback");
    let missing_last_root = PathBuf::from("/missing-last");
    let missing_default_root = PathBuf::from("/missing-default");

    let restored_with_default = FlistWalkerApp::choose_startup_root(
        fallback_root.clone(),
        false,
        false,
        None,
        Some(missing_last_root.clone()),
        Some(missing_default_root.clone()),
    );
    let restored_with_tabs = FlistWalkerApp::choose_startup_root(
        fallback_root,
        false,
        true,
        None,
        Some(missing_last_root.clone()),
        Some(missing_default_root),
    );

    assert_eq!(restored_with_default, PathBuf::from("/missing-default"));
    assert_eq!(restored_with_tabs, missing_last_root);
}

#[test]
fn set_as_default_is_disabled_while_restore_tabs_config_is_enabled() {
    let root = test_root("set-default-disabled-by-restore-tabs");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    assert!(!FlistWalkerApp::can_set_current_root_as_default_with(true));

    app.set_current_root_as_default_with(true);

    assert!(app.shell.features.root_browser.default_root.is_none());
    assert_eq!(
        app.shell.runtime.notice,
        FlistWalkerApp::SET_DEFAULT_DISABLED_BY_RESTORE_TABS_NOTICE
    );
    assert_eq!(
        FlistWalkerApp::SET_DEFAULT_DISABLED_BY_RESTORE_TABS_TOOLTIP,
        "Unavailable while Restore Tabs is enabled. The last session takes priority at startup, so the default root is not used."
    );
    assert_eq!(
        FlistWalkerApp::SET_DEFAULT_DISABLED_BY_RESTORE_TABS_NOTICE,
        "Set as default is unavailable while Restore Tabs is enabled because the last session takes priority at startup."
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn explicit_query_or_depth_suppresses_session_and_restores_default_root_precedence() {
    let unlimited = crate::indexer::MaxDepth::unlimited();
    let limited = crate::indexer::MaxDepth::limited(2).expect("limited depth");

    assert!(FlistWalkerApp::restore_session_allowed(
        true, false, "", unlimited, false
    ));
    assert!(!FlistWalkerApp::restore_session_allowed(
        true, false, "needle", unlimited, false
    ));
    assert!(!FlistWalkerApp::restore_session_allowed(
        true, false, "", limited, false
    ));
    assert!(!FlistWalkerApp::restore_session_allowed(
        true, true, "", unlimited, false
    ));
    assert!(!FlistWalkerApp::restore_session_allowed(
        false, false, "", unlimited, false
    ));

    let chosen = FlistWalkerApp::choose_startup_root(
        PathBuf::from("/fallback"),
        false,
        false,
        None,
        Some(PathBuf::from("/last-session")),
        Some(PathBuf::from("/default")),
    );
    assert_eq!(chosen, PathBuf::from("/default"));
}

#[test]
fn set_as_default_is_enabled_when_restore_tabs_config_is_disabled() {
    let settings = test_settings_scope("set-default-enabled-settings");
    let root = test_root("set-default-enabled-without-restore-tabs");
    fs::create_dir_all(&root).expect("create root");

    let mut app = settings.app(root.clone(), 50, String::new());

    assert!(FlistWalkerApp::can_set_current_root_as_default_with(false));
    app.set_current_root_as_default_with(false);
    settle_settings_commit(&mut app);

    let saved = app
        .shell
        .features
        .root_browser
        .default_root
        .as_ref()
        .expect("default root");
    assert_eq!(canonical_or_self(saved), canonical_or_self(&root));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_120_startup_window_failure_shuts_workers_down_without_saving() {
    let settings = test_settings_scope("launch-not-attached").with_strict_cleanup();
    let mut app = settings.app(test_root("unopened-root"), 50, String::new());
    app.pending_window = true;
    let path = app.persistence_ui_state_file_path().unwrap();
    let shutdown = app.shell.worker_runtime.as_ref().unwrap().shutdown_token();
    assert!(!path.exists());
    let create = app.into_window_creator();
    assert!(!shutdown.load(std::sync::atomic::Ordering::Acquire));
    drop(create);
    assert!(shutdown.load(std::sync::atomic::Ordering::Acquire));
    assert!(!path.exists(), "an uncreated window saved a session");
}

#[test]
fn test_settings_paths_are_isolated_before_parallel_app_construction() {
    let settings = test_settings_scope("parallel-settings-path-isolation");
    let owner_root = test_root("parallel-settings-owner");
    let seeded_root = owner_root.join("seeded");
    let unconfigured_root = test_root("parallel-settings-unconfigured");
    fs::create_dir_all(&seeded_root).expect("create seeded root");
    fs::create_dir_all(&unconfigured_root).expect("create unconfigured root");
    fs::write(
        settings.saved_roots_path(),
        format!("{}\n", seeded_root.display()),
    )
    .expect("seed isolated saved roots");

    let owner_app = settings.app(owner_root.clone(), 50, String::new());
    assert!(owner_app
        .shell
        .features
        .root_browser
        .saved_roots
        .iter()
        .any(|path| path_key(path) == path_key(&seeded_root)));

    let unconfigured_saved_roots = std::thread::spawn(move || {
        let app = FlistWalkerApp::new(unconfigured_root.clone(), 50, String::new());
        assert!(app.test_settings_paths.is_none());
        let saved_roots = app.shell.features.root_browser.saved_roots.clone();
        drop(app);
        let _ = fs::remove_dir_all(unconfigured_root);
        saved_roots
    })
    .join()
    .expect("unconfigured app thread");

    assert!(unconfigured_saved_roots.is_empty());
    assert!(FlistWalkerApp::ui_state_file_path().is_none());
    assert!(FlistWalkerApp::saved_roots_file_path().is_none());
    drop(owner_app);
    let _ = fs::remove_dir_all(owner_root);
}

#[test]
fn save_ui_state_uses_default_root_as_last_root_when_restore_tabs_is_disabled() {
    // Other settings tests temporarily enable restoration in the same process.
    let _guard = crate::runtime_config::runtime_config_test_guard();
    assert!(!FlistWalkerApp::restore_tabs_enabled());
    let default_root = test_root("save-ui-state-default-root");
    let current_root = test_root("save-ui-state-current-root");
    let ui_state_dir = test_root("save-ui-state-dir");
    let ui_state_path = ui_state_dir.join(".flistwalker_ui_state.json");
    fs::create_dir_all(&default_root).expect("create default root");
    fs::create_dir_all(&current_root).expect("create current root");
    fs::create_dir_all(&ui_state_dir).expect("create ui state dir");

    let mut app = FlistWalkerApp::new(current_root.clone(), 50, String::new());
    app.shell.features.root_browser.default_root = Some(default_root.clone());
    app.save_ui_state_to_path(&ui_state_path);

    let saved = FlistWalkerApp::load_ui_state_from_path(&ui_state_path);
    let saved_last_root = saved.last_root.expect("last root");
    let saved_default_root = saved.default_root.expect("default root");
    assert_eq!(
        canonical_or_self(Path::new(&saved_last_root)),
        canonical_or_self(&default_root)
    );
    assert_eq!(
        canonical_or_self(Path::new(&saved_default_root)),
        canonical_or_self(&default_root)
    );

    let _ = fs::remove_file(&ui_state_path);
    let _ = fs::remove_dir_all(&default_root);
    let _ = fs::remove_dir_all(&current_root);
    let _ = fs::remove_dir_all(&ui_state_dir);
}

#[test]
fn choose_startup_root_prefers_restored_tab_over_last_root() {
    let restored_root = PathBuf::from("/restored");
    let last_root = PathBuf::from("/last");
    let tabs = vec![SavedTabState {
        root: restored_root.to_string_lossy().to_string(),
        use_filelist: true,
        use_regex: false,
        ignore_case: true,
        include_files: true,
        include_dirs: true,
        max_depth: crate::indexer::MaxDepth::unlimited(),
        follow_links: false,
        query: String::new(),
        query_history: Vec::new(),
        tab_accent: Some(TabAccentColor::Emerald),
        protected: false,
        custom_title: None,
    }];

    let chosen = FlistWalkerApp::choose_startup_root(
        PathBuf::from("/fallback"),
        false,
        true,
        Some(&(tabs, 0)),
        Some(last_root),
        None,
    );

    assert_eq!(chosen, restored_root);
}

#[test]
fn initialize_tabs_from_saved_restores_active_tab_and_defers_background_refresh() {
    let root_a = test_root("restore-tabs-a");
    let root_b = test_root("restore-tabs-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "alpha".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Azure),
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: false,
                use_regex: true,
                ignore_case: true,
                include_files: true,
                include_dirs: false,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "beta".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Crimson),
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.root, root_b);
    assert_eq!(app.shell.runtime.query_state.query, "beta");
    assert_eq!(
        app.shell.tabs.get(1).expect("tab 1").tab_accent,
        Some(TabAccentColor::Crimson)
    );
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("tab 0")
            .index_state
            .lifecycle(),
        TabResourceLifecycle::Dormant
    );
    assert!(matches!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Loading | TabResourceLifecycle::Refreshing
    ));

    let req = rx.try_recv().expect("active tab refresh");
    assert_eq!(req.root, root_b);
    assert!(rx.try_recv().is_err());

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn initialize_tabs_from_saved_keeps_current_row_empty_until_results_exist_regression() {
    let root = test_root("restore-tabs-default-row");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, _rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![SavedTabState {
            root: root.to_string_lossy().to_string(),
            use_filelist: true,
            use_regex: false,
            ignore_case: true,
            include_files: true,
            include_dirs: true,
            max_depth: crate::indexer::MaxDepth::unlimited(),
            follow_links: false,
            query: String::new(),
            query_history: Vec::new(),
            tab_accent: None,
            protected: false,
            custom_title: None,
        }],
        0,
    );

    assert_eq!(app.shell.runtime.current_row, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn switching_to_restored_background_tab_triggers_lazy_refresh() {
    let root_a = test_root("restore-tabs-switch-a");
    let root_b = test_root("restore-tabs-switch-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "alpha".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Olive),
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "beta".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Indigo),
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );
    let _ = rx.try_recv().expect("initial active refresh");

    app.switch_to_tab_index(0);

    let req = rx.try_recv().expect("background tab lazy refresh");
    assert_eq!(req.root, root_a);
    assert!(matches!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Loading | TabResourceLifecycle::Refreshing
    ));

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn restored_tab_lazy_refresh_starts_for_query_and_source_matrix() {
    for (use_filelist, query) in [(false, ""), (false, "needle"), (true, ""), (true, "needle")] {
        let case = format!(
            "restore-tabs-matrix-{}-{}",
            if use_filelist { "filelist" } else { "walker" },
            if query.is_empty() { "empty" } else { "query" }
        );
        let root_a = test_root(&format!("{case}-a"));
        let root_b = test_root(&format!("{case}-b"));
        fs::create_dir_all(&root_a).expect("create root a");
        fs::create_dir_all(&root_b).expect("create root b");
        let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = tx;
        reset_index_request_state_for_test(&mut app);

        app.initialize_tabs_from_saved(
            vec![
                SavedTabState {
                    root: root_a.to_string_lossy().to_string(),
                    use_filelist,
                    use_regex: false,
                    ignore_case: true,
                    include_files: true,
                    include_dirs: true,
                    max_depth: crate::indexer::MaxDepth::unlimited(),
                    follow_links: false,
                    query: query.to_string(),
                    query_history: Vec::new(),
                    tab_accent: None,
                    protected: false,
                    custom_title: None,
                },
                SavedTabState {
                    root: root_b.to_string_lossy().to_string(),
                    use_filelist: false,
                    use_regex: false,
                    ignore_case: true,
                    include_files: true,
                    include_dirs: true,
                    max_depth: crate::indexer::MaxDepth::unlimited(),
                    follow_links: false,
                    query: String::new(),
                    query_history: Vec::new(),
                    tab_accent: None,
                    protected: false,
                    custom_title: None,
                },
            ],
            1,
        );
        let _ = rx.try_recv().expect("initial active refresh");

        app.switch_to_tab_index(0);

        let request = rx.try_recv().expect("lazy refresh in transition");
        assert_eq!(request.root, root_a);
        assert_eq!(request.use_filelist, use_filelist);
        assert_eq!(app.shell.runtime.query_state.query, query);
        assert!(app.shell.indexing.in_progress);
        assert!(app.shell.runtime.status_line.contains("Indexing..."));

        let _ = fs::remove_dir_all(&root_a);
        let _ = fs::remove_dir_all(&root_b);
    }
}

#[test]
fn restored_tab_activation_prioritizes_active_batch_over_background_backlog_regression() {
    let root_a = test_root("restore-tabs-active-response-priority-a");
    let root_b = test_root("restore-tabs-active-response-priority-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (index_req_tx, index_req_rx) = bounded_request_channel::<IndexRequest>(2);
    let (index_res_tx, index_res_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.tx = index_req_tx;
    app.shell.indexing.rx = index_res_rx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "needle".to_string(),
                query_history: Vec::new(),
                tab_accent: None,
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: false,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: String::new(),
                query_history: Vec::new(),
                tab_accent: None,
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );
    let old_active = index_req_rx.try_recv().expect("initial active request");
    assert!(
        !app.shell
            .tabs
            .get(0)
            .expect("dormant restored tab")
            .index_state
            .index_in_progress
    );

    app.switch_to_tab_index(0);
    let new_active = index_req_rx
        .try_recv()
        .expect("activated restored tab request");
    assert_eq!(new_active.root, root_a);
    assert!(new_active.use_filelist);
    assert!(app.shell.indexing.in_progress);

    for index in 0..128 {
        index_res_tx
            .send(IndexResponse::Batch {
                request_id: old_active.request_id,
                entries: vec![IndexEntry {
                    path: root_b.join(format!("background-{index}.txt")),
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            })
            .expect("queue old background batch");
    }
    let active_path = root_a.join("needle.txt");
    index_res_tx
        .send(IndexResponse::Started {
            request_id: new_active.request_id,
            source: IndexSource::Walker,
        })
        .expect("queue active start");
    index_res_tx
        .send(IndexResponse::Batch {
            request_id: new_active.request_id,
            entries: vec![IndexEntry {
                path: active_path.clone(),
                kind: EntryKind::file(),
                kind_known: true,
            }],
        })
        .expect("queue active batch");

    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));

    assert_eq!(app.shell.indexing.build.index.source, IndexSource::Walker);
    assert!(app
        .shell
        .indexing
        .build
        .index
        .entries
        .iter()
        .any(|entry| entry.path == active_path));

    for _ in 0..4 {
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    }
    assert_eq!(
        app.shell
            .indexing
            .background_states
            .get(&old_active.request_id)
            .expect("deferred background state")
            .entries
            .len(),
        128,
        "active prioritization must defer rather than discard live background batches"
    );

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn background_tab_activation_consumes_dormant_lifecycle_once() {
    assert_background_tab_activation(true);
}

#[test]
fn background_tab_activation_resolves_untyped_walker_row_before_preview() {
    assert_background_tab_activation(false);
}

fn assert_background_tab_activation(kind_known: bool) {
    let root_a = test_root("background-activation-consumes-pending-a");
    let root_b = test_root("background-activation-consumes-pending-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");
    let indexed_file = root_a.join("indexed.txt");
    fs::write(&indexed_file, "indexed").expect("write indexed file");

    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (index_req_tx, index_req_rx) = bounded_request_channel::<IndexRequest>(2);
    let (index_res_tx, index_res_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.tx = index_req_tx;
    app.shell.indexing.rx = index_res_rx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: String::new(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Olive),
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: String::new(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Indigo),
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );
    let _ = index_req_rx.try_recv().expect("initial active refresh");

    let background_tab_id = app.shell.tabs.get(0).expect("tab 0").id;

    let (search_tx_req, _search_rx_req) = mpsc::channel::<SearchRequest>();
    let (search_tx_res, search_rx_res) = mpsc::channel::<SearchResponse>();
    app.shell.search.tx = search_tx_req;
    app.shell.search.rx = search_rx_res;
    let search_request_id = app.shell.search.allocate_request_id();
    app.shell
        .search
        .bind_request_tab(search_request_id, background_tab_id);

    let (preview_tx_req, preview_rx_req) = mpsc::channel::<PreviewRequest>();
    let (preview_tx_res, preview_rx_res) = mpsc::channel::<PreviewResponse>();
    app.shell.worker_bus.preview.tx = preview_tx_req;
    app.shell.worker_bus.preview.worker_inflight_request_id = None;
    app.shell.worker_bus.preview.rx = preview_rx_res;
    let (kind_tx_req, kind_rx_req) = bounded_request_channel::<KindResolveRequest>(4);
    let (kind_tx_res, kind_rx_res) = mpsc::channel::<KindResolveResponse>();
    app.shell.worker_bus.kind.tx = kind_tx_req;
    app.shell.worker_bus.kind.rx = kind_rx_res;
    let preview_request_id = 41;
    app.bind_preview_request_to_tab(preview_request_id, background_tab_id);

    let background_index_request_id = 77;
    app.shell
        .indexing
        .request_tabs
        .insert(background_index_request_id, background_tab_id);
    app.shell
        .tabs
        .get_mut(0)
        .expect("tab 0")
        .index_state
        .pending_index_request_id = Some(background_index_request_id);
    app.shell
        .tabs
        .get_mut(0)
        .expect("tab 0")
        .index_state
        .index_in_progress = true;

    search_tx_res
        .send(SearchResponse {
            request_id: search_request_id,
            results: vec![(indexed_file.clone(), 9.0)],
            total_match_count: 1,
            sort_mode: ResultSortMode::Score,
            sort_scope: ResultSortScope::ShownResults,
            error: None,
        })
        .expect("send background search response");
    preview_tx_res
        .send(PreviewResponse {
            canceled: false,
            request_id: preview_request_id,
            path: indexed_file.clone(),
            preview: "preview-body".to_string(),
            document: None,
            page_error: None,
            is_more: false,
        })
        .expect("send background preview response");
    index_res_tx
        .send(IndexResponse::Batch {
            request_id: background_index_request_id,
            entries: vec![IndexEntry {
                path: indexed_file.clone(),
                kind: EntryKind::file(),
                kind_known,
            }],
        })
        .expect("send background batch");
    index_res_tx
        .send(IndexResponse::Finished {
            request_id: background_index_request_id,
            source: IndexSource::Walker,
        })
        .expect("send background finished");

    app.poll_search_response();
    app.poll_preview_response();
    app.poll_index_response();

    assert_eq!(app.shell.tabs.active_tab, 1);
    assert_eq!(app.shell.runtime.root, root_b);
    let background = app.shell.tabs.get(0).expect("tab 0");
    assert!(background.result_state.committed.preview.is_empty());
    assert!(background.preview_reload_pending);
    assert_eq!(app.preview_request_tab(preview_request_id), None);
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("tab 0")
            .result_state
            .committed
            .entries
            .len(),
        1
    );
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .expect("tab 0")
            .result_state
            .committed
            .entries[0],
        indexed_file
    );

    app.switch_to_tab_index(0);

    assert!(
        index_req_rx.try_recv().is_err(),
        "a Ready background generation must be promoted without reindex"
    );
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.runtime.root, root_a);
    assert_eq!(app.shell.indexing.lifecycle(), TabResourceLifecycle::Ready);
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.results[0].0, indexed_file);

    if kind_known {
        assert_eq!(app.find_entry_kind(&indexed_file), Some(EntryKind::file()));
        assert!(
            matches!(kind_rx_req.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "Ready Walker activation should reuse the indexed file kind"
        );
    } else {
        // An untyped row uses FILE as a placeholder. A LINK can preview its own metadata.
        assert_eq!(app.find_entry_kind(&indexed_file), None);
        assert!(matches!(
            preview_rx_req.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        let kind_request = kind_rx_req
            .try_recv()
            .expect("Ready Walker activation resolves retained unknown kind");
        assert_eq!(kind_request.path, indexed_file);
        assert_eq!(app.shell.runtime.preview, "Resolving entry type...");
        kind_tx_res
            .send(KindResolveResponse {
                tab_id: app.current_tab_id().expect("active tab id"),
                epoch: kind_request.epoch,
                path: indexed_file.clone(),
                kind: Some(EntryKind::file()),
            })
            .expect("send restored kind response");
        app.poll_kind_response();
    }
    let reload_request = preview_rx_req
        .try_recv()
        .expect("Ready activation dispatches preview reload");
    assert_eq!(reload_request.path, indexed_file);
    preview_tx_res
        .send(PreviewResponse {
            canceled: false,
            request_id: reload_request.request_id,
            path: indexed_file.clone(),
            preview: "preview-body".to_string(),
            document: None,
            page_error: None,
            is_more: false,
        })
        .expect("send activation preview response");
    app.poll_preview_response();
    assert_eq!(app.shell.runtime.preview, "preview-body");

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn close_tab_triggers_dormant_survivor_refresh() {
    let root_a = test_root("close-tab-pending-refresh-a");
    let root_b = test_root("close-tab-pending-refresh-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");

    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (index_req_tx, index_req_rx) = bounded_request_channel::<IndexRequest>(2);
    let (_index_res_tx, index_res_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.tx = index_req_tx;
    app.shell.indexing.rx = index_res_rx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: String::new(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Olive),
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: String::new(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Indigo),
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );
    let _ = index_req_rx.try_recv().expect("initial active refresh");

    app.close_tab_index(1);

    let refresh_req = index_req_rx
        .try_recv()
        .expect("survivor pending restore refresh");
    assert_eq!(refresh_req.root, root_a);
    assert!(matches!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Loading | TabResourceLifecycle::Refreshing
    ));

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn restoring_closed_startup_restored_background_tab_triggers_lazy_refresh() {
    let root_a = test_root("closed-startup-restored-tab-a");
    let root_b = test_root("closed-startup-restored-tab-b");
    fs::create_dir_all(&root_a).expect("create root a");
    fs::create_dir_all(&root_b).expect("create root b");

    let mut app = FlistWalkerApp::new(root_a.clone(), 50, String::new());
    let (index_req_tx, index_req_rx) = bounded_request_channel::<IndexRequest>(2);
    let (_index_res_tx, index_res_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.tx = index_req_tx;
    app.shell.indexing.rx = index_res_rx;
    reset_index_request_state_for_test(&mut app);

    app.initialize_tabs_from_saved(
        vec![
            SavedTabState {
                root: root_a.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "alpha".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Olive),
                protected: false,
                custom_title: None,
            },
            SavedTabState {
                root: root_b.to_string_lossy().to_string(),
                use_filelist: true,
                use_regex: false,
                ignore_case: true,
                include_files: true,
                include_dirs: true,
                max_depth: crate::indexer::MaxDepth::unlimited(),
                follow_links: false,
                query: "beta".to_string(),
                query_history: Vec::new(),
                tab_accent: Some(TabAccentColor::Indigo),
                protected: false,
                custom_title: None,
            },
        ],
        1,
    );
    let _ = index_req_rx.try_recv().expect("initial active refresh");

    app.close_tab_index(0);
    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.len(), 1);

    app.restore_recently_closed_tab();

    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert_eq!(app.shell.runtime.root, root_a);
    let refresh_req = index_req_rx
        .try_recv()
        .expect("restored closed startup tab refresh");
    assert_eq!(refresh_req.root, root_a);
    assert!(matches!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Loading | TabResourceLifecycle::Refreshing
    ));

    let _ = fs::remove_dir_all(&root_a);
    let _ = fs::remove_dir_all(&root_b);
}

#[test]
fn follow_links_saved_tabs_default_false_and_round_trip() {
    let legacy: SavedTabState = serde_json::from_str(
        r#"{"root":"root","use_filelist":true,"use_regex":false,"include_files":true,"include_dirs":true,"query":""}"#,
    ).expect("legacy tab");
    assert!(!legacy.follow_links);
    let enabled = SavedTabState {
        follow_links: true,
        ..legacy
    };
    let restored: SavedTabState =
        serde_json::from_str(&serde_json::to_string(&enabled).expect("serialize tab"))
            .expect("restore tab");
    assert!(restored.follow_links);
    assert!(!FlistWalkerApp::restore_session_allowed(
        true,
        false,
        "",
        crate::indexer::MaxDepth::unlimited(),
        true,
    ));
}

#[test]
fn restore_queries_opt_out_clears_every_tab_query_but_keeps_tab_intent_and_history() {
    let tabs = vec![
        SavedTabState {
            root: test_root("query-restore-first")
                .to_string_lossy()
                .into_owned(),
            query: "first query".into(),
            query_history: vec!["previous query".into()],
            ..SavedTabState::default()
        },
        SavedTabState {
            root: test_root("query-restore-second")
                .to_string_lossy()
                .into_owned(),
            query: "second query".into(),
            use_regex: true,
            tab_accent: Some(TabAccentColor::Teal),
            ..SavedTabState::default()
        },
    ];
    let (restored, active) = FlistWalkerApp::sanitize_saved_tabs(&tabs, Some(1), false).unwrap();
    assert_eq!(active, 1);
    assert_eq!(restored.len(), 2);
    assert!(restored.iter().all(|tab| tab.query.is_empty()));
    assert_eq!(restored[0].root, tabs[0].root);
    assert!(restored[1].use_regex);
    assert_eq!(restored[1].tab_accent, tabs[1].tab_accent);
    let (with_queries, _) = FlistWalkerApp::sanitize_saved_tabs(&tabs, Some(1), true).unwrap();
    assert_eq!(with_queries[0].query, "first query");
    assert_eq!(with_queries[1].query, "second query");
    assert_eq!(restored[0].query_history, with_queries[0].query_history);
    assert_eq!(
        tabs[0].query, "first query",
        "persisted intent is unchanged"
    );
}

#[test]
fn protected_tab_survives_close_reorder_and_session_restore() {
    let scope = test_settings_scope("protected-tab");
    let root = test_root("protected-tab");
    let mut app = scope.app(root.clone(), 30, String::new());
    let legacy = serde_json::json!({
        "root":root, "use_filelist":true, "use_regex":false,
        "include_files":true, "include_dirs":true, "query":""
    });
    let mut protected = legacy.clone();
    protected["protected"] = true.into();
    protected["tab_accent"] = serde_json::json!(TabAccentColor::Azure);
    let tabs = serde_json::from_value::<Vec<SavedTabState>>(serde_json::json!([protected, legacy]))
        .unwrap();
    let (tabs, active) = FlistWalkerApp::sanitize_saved_tabs(&tabs, Some(0), false).unwrap();
    app.initialize_tabs_from_saved(tabs, active);
    let id = app.current_tab_id();
    let request = app.shell.indexing.pending_request_id;
    app.close_active_tab();
    assert_eq!(app.shell.tabs.len(), 2);
    assert_eq!(app.current_tab_id(), id);
    assert_eq!(app.shell.indexing.pending_request_id, request);
    assert_eq!(
        serde_json::to_value(app.saved_tabs_for_ui_state()).unwrap()[0]["protected"],
        true
    );
    app.move_tab(0, 1);
    app.switch_to_tab_index(0);
    app.close_tab_index(1);
    assert_eq!(app.shell.tabs.len(), 2);
    let saved = serde_json::to_value(app.saved_tabs_for_ui_state()).unwrap();
    assert_ne!(saved[0]["protected"], true);
    assert_eq!(saved[1]["protected"], true);
    assert_eq!(
        saved[1]["tab_accent"],
        serde_json::json!(TabAccentColor::Azure)
    );
    assert!(saved[0]["tab_accent"].is_null());
    app.close_active_tab();
    assert_eq!(app.current_tab_id(), id);
}

#[test]
fn protected_tab_explains_session_only_protection_once() {
    use crate::runtime_config::{
        apply_gui_editable_settings, runtime_config_test_guard, EditableSettings, RuntimeConfig,
    };
    let _guard = runtime_config_test_guard();
    let scope = test_settings_scope("protected-session-only");
    let mut app = scope.app(test_root("session-only"), 30, String::new());
    let id = app.current_tab_id().unwrap();
    let mut settings = EditableSettings::from(&RuntimeConfig::default());
    for restore in [false, true] {
        settings.restore_tabs_enabled = restore;
        apply_gui_editable_settings(&settings);
        app.set_notice("prior notice");
        app.set_tab_protected(id, true);
        assert_eq!(
            app.shell.runtime.notice.contains("Restore previous tabs"),
            !restore
        );
        app.set_tab_protected(id, false);
        assert!(!app.shell.runtime.notice.contains("Restore previous tabs"));
        app.set_tab_protected(id, true);
        app.set_notice("next notice");
        app.set_tab_protected(id, true);
        assert_eq!(app.shell.runtime.notice, "next notice");
        app.set_tab_protected(id, false);
        assert_eq!(app.shell.runtime.notice, "next notice");
    }
}

#[test]
fn unprotect_clears_the_blocked_close_notice() {
    let scope = test_settings_scope("unprotect-after-close");
    let mut app = scope.app(test_root("unprotect-after-close"), 30, String::new());
    app.create_new_tab();
    let id = app.current_tab_id().unwrap();
    app.set_tab_protected(id, true);
    app.close_tab_index(app.shell.tabs.active_tab_index());
    assert!(app.shell.runtime.notice.contains("Unprotect tab"));
    app.set_tab_protected(id, false);
    assert!(!app.shell.runtime.notice.contains("Unprotect tab"));
}

#[test]
fn unprotect_targets_only_its_own_guidance_after_a_tab_switch() {
    let scope = test_settings_scope("unprotect-owner");
    let mut app = scope.app(test_root("unprotect-owner"), 30, String::new());
    let first = app.current_tab_id().unwrap();
    app.set_tab_protected(first, true);
    app.create_new_tab();
    let second = app.current_tab_id().unwrap();
    app.set_tab_protected(second, true);
    app.close_tab_index(0);
    app.set_tab_protected(second, false);
    assert!(app.shell.runtime.notice.contains("Unprotect tab"));
    app.switch_to_tab_index(0);
    app.set_notice("Newer notice");
    app.set_tab_protected(first, false);
    assert_eq!(app.shell.runtime.notice, "Newer notice");
    assert!(!app
        .shell
        .tabs
        .get(1)
        .unwrap()
        .notice
        .contains("Unprotect tab"));
}

#[test]
fn custom_tab_title_follows_its_tab_across_restore_reorder_and_close() {
    let scope = test_settings_scope("tab-title-session");
    let root = test_root("tab-title-session").join("Reports");
    let mut app = scope.app(root.clone(), 30, String::new());
    let legacy = serde_json::json!({
        "root":root, "use_filelist":true, "use_regex":false,
        "include_files":true, "include_dirs":true, "query":""
    });
    let mut renamed = legacy.clone();
    renamed["custom_title"] = "集計".into();
    let tabs =
        serde_json::from_value::<Vec<SavedTabState>>(serde_json::json!([renamed, legacy])).unwrap();
    let (tabs, active) = FlistWalkerApp::sanitize_saved_tabs(&tabs, Some(0), false).unwrap();
    app.initialize_tabs_from_saved(tabs, active);
    let title = |app: &FlistWalkerApp, i| app.tab_title(app.shell.tabs.get(i).unwrap(), i);
    assert_eq!(title(&app, 0), "集計");
    assert_eq!(title(&app, 1), "Reports");
    app.move_tab(0, 1);
    app.switch_to_tab_index(0);
    let saved = serde_json::to_value(app.saved_tabs_for_ui_state()).unwrap();
    assert!(saved[0].get("custom_title").is_none());
    assert_eq!(saved[1]["custom_title"], "集計");
    app.close_tab_index(1);
    app.restore_recently_closed_tab();
    assert_eq!(title(&app, 1), "集計");
    let saved = serde_json::to_value(app.saved_tabs_for_ui_state()).unwrap();
    assert_eq!(saved[1]["custom_title"], "集計");
    app.create_new_tab();
    assert_eq!(title(&app, 2), "Reports");
    app.switch_to_tab_index(1);
    assert!(app.try_retire_active_root_resources(root.join("Archive")));
    assert_eq!(title(&app, 1), "集計");
    app.rename_tab(app.current_tab_id().unwrap(), "");
    assert_eq!(title(&app, 1), "Archive");
}

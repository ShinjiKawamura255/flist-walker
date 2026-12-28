use super::*;
use crate::app::FileListInput;

#[test]
fn create_filelist_replaces_in_progress_index_with_complete_walker_snapshot() {
    let root = test_root("filelist-waits-indexing");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.indexing.build.index.source = IndexSource::Walker;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.shell.indexing.in_progress = true;

    app.create_filelist();

    assert_eq!(
        app.shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .map(|pending| pending.root.clone()),
        Some(root.clone())
    );
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_request_id
        .is_none());
    assert!(!app.shell.features.filelist.workflow.in_progress);
    let request = index_rx
        .try_recv()
        .expect("dedicated complete Walker request should be sent");
    assert!(!request.use_filelist);
    assert!(request.complete_walker_snapshot);
    assert_eq!(request.max_depth, crate::indexer::MaxDepth::unlimited());
    assert_eq!(
        app.shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .as_ref()
            .and_then(|pending| pending.index_request_id),
        Some(request.request_id)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_filelist_while_indexing_with_filter_change_requests_reindex() {
    let root = test_root("filelist-waits-indexing-needs-reindex");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.indexing.build.index.source = IndexSource::Walker;
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.shell.indexing.in_progress = true;

    app.create_filelist();

    let req = index_rx.try_recv().expect("reindex request should be sent");
    assert_eq!(req.root, root);
    assert!(req.include_files);
    assert!(req.include_dirs);
    assert!(req.complete_walker_snapshot);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_filelist_forces_files_and_dirs_before_reindex() {
    let root = test_root("filelist-force-files-dirs");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.shell.indexing.build.index.source = IndexSource::Walker;

    app.create_filelist();

    assert!(app.shell.runtime.include_files);
    assert!(app.shell.runtime.include_dirs);
    let req = index_rx.try_recv().expect("reindex request should be sent");
    assert_eq!(req.root, root);
    assert!(!req.use_filelist);
    assert!(req.include_files);
    assert!(req.include_dirs);
    assert!(req.complete_walker_snapshot);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_filelist_without_proof_of_completeness_requests_paced_snapshot_finalization() {
    let root = test_root("filelist-ready-walker-paced-snapshot");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("main.rs");
    fs::write(&path, "fn main() {}").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListRequest>();
    app.shell.indexing.tx = index_tx;
    app.shell.worker_bus.filelist.tx = filelist_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.indexing.build.index.source = IndexSource::Walker;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![file_entry(path)]);

    app.create_filelist();

    assert!(
        filelist_rx.try_recv().is_err(),
        "the UI frame must not clone and dispatch the complete path snapshot"
    );
    let request = index_rx
        .try_recv()
        .expect("a request-owned Walker finalization should capture FileList paths");
    assert_eq!(request.root, root);
    assert!(!request.use_filelist);
    assert_eq!(request.max_depth, crate::indexer::MaxDepth::unlimited());
    assert!(request.complete_walker_snapshot);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_filelist_with_use_filelist_enabled_confirms_and_prepares_background_walker() {
    let root = test_root("filelist-use-filelist-confirm");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);

    assert!(app.shell.runtime.use_filelist);
    app.create_filelist();
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_use_walker_confirmation
        .is_some());
    assert_eq!(app.shell.tabs.len(), 1);

    app.confirm_pending_filelist_use_walker();

    assert_eq!(app.shell.tabs.len(), 1);
    assert_eq!(app.shell.tabs.active_tab, 0);
    assert!(app.shell.runtime.use_filelist);
    assert!(app.shell.runtime.include_files);
    assert!(app.shell.runtime.include_dirs);
    let pending = app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .as_ref()
        .expect("deferred filelist pending");
    let current_tab_id = app.current_tab_id().expect("current tab id");
    assert_eq!(pending.tab_id, current_tab_id);
    assert_eq!(pending.root, root);
    let req = index_rx
        .try_recv()
        .expect("walker index request should be sent");
    assert_eq!(req.tab_id, current_tab_id);
    assert_eq!(req.root, root);
    assert!(!req.use_filelist);
    assert!(req.complete_walker_snapshot);
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Preparing background Walker index"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_finished_updates_state_and_notice() {
    let root = test_root("filelist-finished");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = rx;
    app.shell.features.filelist.workflow.pending_request_id = Some(11);
    app.shell.features.filelist.workflow.pending_request_tab_id = app.current_tab_id();
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;
    app.shell.runtime.use_filelist = false;

    let filelist = root.join("FileList.txt");
    tx.send(FileListResponse::Finished {
        warning: String::new(),
        cache_skip: None,
        request_id: 11,
        root: root.clone(),
        path: filelist.clone(),
        count: 3,
    })
    .expect("send filelist response");

    app.poll_filelist_response();

    assert_eq!(
        app.shell.features.filelist.workflow.pending_request_id,
        None
    );
    assert_eq!(
        app.shell.features.filelist.workflow.pending_request_tab_id,
        None
    );
    assert!(!app.shell.features.filelist.workflow.in_progress);
    assert!(app.shell.runtime.use_filelist);
    assert!(app.shell.runtime.notice.contains("Created"));
    assert!(app.shell.runtime.notice.contains("3 entries"));
    assert!(app.shell.runtime.notice.contains("Cache saved"));
    assert!(app
        .shell
        .runtime
        .notice
        .contains(filelist.to_string_lossy().as_ref()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_finished_enables_use_filelist_for_creator_tab() {
    let root = test_root("filelist-finished-enable-creator-tab");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.shell.runtime.use_filelist = false;
    app.sync_active_tab_state();
    let creator_tab_id = app.shell.tabs.get(0).expect("tab 0").id;
    let (tx, rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = rx;
    app.shell.features.filelist.workflow.pending_request_id = Some(101);
    app.shell.features.filelist.workflow.pending_request_tab_id = Some(creator_tab_id);
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;

    tx.send(FileListResponse::Finished {
        warning: String::new(),
        cache_skip: None,
        request_id: 101,
        root: root.clone(),
        path: root.join("FileList.txt"),
        count: 2,
    })
    .expect("send filelist response");

    app.poll_filelist_response();

    let creator_tab = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == creator_tab_id)
        .expect("creator tab");
    assert!(creator_tab.use_filelist);
    assert!(!app.shell.runtime.use_filelist);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_preflight_response_requests_overwrite_confirmation_when_file_exists() {
    let root = test_root("filelist-overwrite-confirm");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("FileList.txt"), "old\n").expect("write filelist");
    let path = root.join("main.rs");
    fs::write(&path, "fn main() {}").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_request_tx, filelist_request_rx) = mpsc::channel::<FileListRequest>();
    let (filelist_response_tx, filelist_response_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.tx = filelist_request_tx;
    app.shell.worker_bus.filelist.rx = filelist_response_rx;
    let tab_id = app.current_tab_id().expect("tab id");

    app.request_filelist_creation(tab_id, root.clone(), vec![path]);
    let request = filelist_request_rx
        .try_recv()
        .expect("preflight request should be sent");
    filelist_response_tx
        .send(FileListResponse::PreflightFinished {
            auto_update: Some(false),
            request_id: request.request_id,
            root: root.clone(),
            existing_path: Some(root.join("FileList.txt")),
            ancestor_confirmation_needed: false,
        })
        .expect("send preflight response");
    app.poll_filelist_response();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .is_some());
    assert!(!app.shell.features.filelist.workflow.in_progress);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_request_id
        .is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn request_filelist_creation_schedules_filesystem_preflight_on_worker() {
    let root = test_root("filelist-worker-preflight");
    fs::create_dir_all(&root).expect("create dir");
    fs::write(root.join("FileList.txt"), "old\n").expect("write filelist");
    let entries = vec![root.join("main.rs")];
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListRequest>();
    app.shell.worker_bus.filelist.tx = filelist_tx;
    let tab_id = app.current_tab_id().expect("tab id");

    app.request_filelist_creation(tab_id, root.clone(), entries.clone());

    assert!(
        app.shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .is_none(),
        "filesystem discovery must not complete synchronously on the UI thread"
    );
    let request = filelist_rx
        .try_recv()
        .expect("FileList worker should own filesystem preflight");
    assert_eq!(request.tab_id, tab_id);
    assert_eq!(request.root, root);
    assert!(
        matches!(request.entries, Some(FileListInput::Paths { entries: paths, .. }) if paths == entries)
    );
    assert_eq!(request.phase, FileListRequestPhase::Preflight);
    assert!(app.shell.features.filelist.workflow.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn canceled_preflight_response_discards_worker_owned_snapshot() {
    let root = test_root("filelist-canceled-preflight-response");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (request_tx, request_rx) = mpsc::channel::<FileListRequest>();
    let (response_tx, response_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.tx = request_tx;
    app.shell.worker_bus.filelist.rx = response_rx;
    let tab_id = app.current_tab_id().expect("tab id");

    app.request_filelist_creation(tab_id, root.clone(), vec![root.join("main.rs")]);
    let preflight = request_rx.try_recv().expect("preflight request");
    app.cancel_create_filelist();
    response_tx
        .send(FileListResponse::PreflightFinished {
            auto_update: Some(false),
            request_id: preflight.request_id,
            root: root.clone(),
            existing_path: None,
            ancestor_confirmation_needed: false,
        })
        .expect("send raced preflight response");
    app.poll_filelist_response();

    let discard = request_rx
        .try_recv()
        .expect("canceled preflight snapshot should be discarded by the worker");
    assert_eq!(discard.phase, FileListRequestPhase::Discard);
    assert_eq!(discard.prepared_request_id, Some(preflight.request_id));
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .is_none());
    assert!(!app.shell.features.filelist.workflow.in_progress);
    assert!(app.shell.runtime.notice.contains("canceled"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn confirm_pending_overwrite_starts_filelist_creation() {
    let root = test_root("filelist-overwrite-confirm-start");
    fs::create_dir_all(&root).expect("create dir");
    let file_path = root.join("FileList.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListRequest>();
    app.shell.worker_bus.filelist.tx = filelist_tx;
    let tab_id = app.current_tab_id().expect("tab id");
    app.shell.features.filelist.workflow.pending_confirmation = Some(PendingFileListConfirmation {
        tab_id,
        root: root.clone(),
        prepared_request_id: 71,
        existing_path: Some(file_path),
        ancestor_confirmation_needed: false,
    });

    app.confirm_pending_filelist_overwrite();

    let req = filelist_rx
        .try_recv()
        .expect("filelist request should be sent");
    assert_eq!(req.tab_id, tab_id);
    assert_eq!(req.root, root);
    assert!(req.entries.is_none());
    assert_eq!(req.prepared_request_id, Some(71));
    assert_eq!(req.phase, FileListRequestPhase::Write);
    assert!(app.shell.features.filelist.workflow.in_progress);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancel_create_filelist_clears_pending_after_index() {
    let root = test_root("filelist-cancel-pending-after-index");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.features.filelist.workflow.pending_after_index = Some(PendingFileListAfterIndex {
        tab_id: app.current_tab_id().expect("tab id"),
        root: root.clone(),
        index_request_id: None,
    });

    app.cancel_create_filelist();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_none());
    assert!(app
        .shell
        .runtime
        .notice
        .contains("Create File List canceled"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cancel_create_filelist_clears_intent_while_reclaimer_is_full() {
    let root = test_root("filelist-cancel-full-reclaimer");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.create_filelist();
    let request = index_rx.try_recv().expect("complete Walker request");
    app.shell.indexing.build.index.entries = (0..2_000)
        .map(|index| file_entry(root.join(format!("building-{index}.txt"))))
        .collect();
    app.shell.tabs.pause_resource_reclaimer();
    for index in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(4_300 + index as u64);
        tab.result_state.committed.all_entries =
            Arc::new(vec![file_entry(root.join(format!("held-{index}.txt")))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .expect("fill reclaimer");
    }

    app.cancel_create_filelist();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_none());
    assert!(app.shell.indexing.build_reclaim_pending);
    assert_eq!(app.shell.indexing.build.index.entries.len(), 2_000);
    app.shell.tabs.resume_resource_reclaimer();
    app.poll_index_response();
    assert!(!app.shell.indexing.build_reclaim_pending);
    assert_eq!(app.shell.indexing.build.index.entries.capacity(), 0);
    assert!(!app
        .shell
        .indexing
        .request_tabs
        .contains_key(&request.request_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tab_switch_cancels_complete_walker_and_reclaims_build_snapshot_off_ui() {
    let root = test_root("filelist-cancel-complete-walker-on-tab-switch");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let source_tab_id = app.current_tab_id().expect("source tab");
    {
        let target = app.shell.tabs.get_mut(0).expect("target tab");
        target
            .index_state
            .set_lifecycle_for_test(TabResourceLifecycle::Ready);
        target
            .index_state
            .set_committed_snapshot_present_for_test(true);
    }
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;

    app.create_filelist();

    let request = index_rx
        .try_recv()
        .expect("complete Walker request should be sent");
    assert!(request.complete_walker_snapshot);
    app.shell.indexing.build.index.entries = (0..2_000)
        .map(|index| file_entry(root.join(format!("building-{index}.txt"))))
        .collect();
    let _observer_guard = lock_reclaim_drop_observer_for_test();
    let (drop_tx, drop_rx) = mpsc::channel();
    set_reclaim_drop_observer(Some(drop_tx));

    app.switch_to_tab_index(0);

    set_reclaim_drop_observer(None);
    assert_eq!(app.shell.tabs.active_tab_index(), 0);
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_after_index
        .is_none());
    assert!(!app
        .shell
        .indexing
        .request_tabs
        .contains_key(&request.request_id));
    let source = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == source_tab_id)
        .expect("source tab remains");
    assert_eq!(source.index_state.build.index.entries.capacity(), 0);
    let drop_threads = drop_rx
        .try_iter()
        .chain(drop_rx.recv_timeout(Duration::from_millis(250)))
        .collect::<Vec<_>>();
    assert!(
        drop_threads
            .iter()
            .any(|name| name == "flistwalker-tab-reclaimer"),
        "drop threads: {drop_threads:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_finished_triggers_reindex_when_enabled() {
    let root = test_root("filelist-reindex");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = filelist_rx;
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.features.filelist.workflow.pending_request_id = Some(12);
    app.shell.features.filelist.workflow.pending_request_tab_id = app.current_tab_id();
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;
    app.shell.runtime.use_filelist = false;

    filelist_tx
        .send(FileListResponse::Finished {
            warning: String::new(),
            cache_skip: None,
            request_id: 12,
            root: root.clone(),
            path: root.join("FileList.txt"),
            count: 5,
        })
        .expect("send filelist response");

    app.poll_filelist_response();

    let req = index_rx.try_recv().expect("reindex request should be sent");
    assert_eq!(req.root, root);
    assert!(req.use_filelist);
    assert!(app.shell.indexing.in_progress);
    assert!(app.shell.indexing.pending_request_id.is_some());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_filelist_completion_notice_survives_reindex_settlement() {
    use crate::indexer::CacheSkip;
    for (skip, reason) in [
        (CacheSkip::TooSmall, "Cache skipped: under 256 KiB"),
        (CacheSkip::TooLarge, "Cache skipped: over 512 MiB"),
        (CacheSkip::TooManyRows, "Cache skipped: over 5 million rows"),
        (
            CacheSkip::SharedStorage,
            "Shared cache skipped: check for conflicting files or permissions",
        ),
    ] {
        check_completion_notice(skip, reason);
    }
}

fn check_completion_notice(skip: crate::indexer::CacheSkip, reason: &str) {
    let root = test_root("filelist-completion-notice-after-reindex");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = filelist_rx;
    let (index_tx, index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    app.shell.features.filelist.workflow.pending_request_id = Some(13);
    app.shell.features.filelist.workflow.pending_request_tab_id = app.current_tab_id();
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;
    app.shell.runtime.use_filelist = false;

    let filelist = root.join("FileList.txt");
    filelist_tx
        .send(FileListResponse::Finished {
            warning: String::new(),
            cache_skip: Some(skip),
            request_id: 13,
            root: root.clone(),
            path: filelist.clone(),
            count: 5,
        })
        .expect("send filelist response");

    app.poll_filelist_response();

    let index_request = index_request_rx
        .try_recv()
        .expect("reindex request should be sent");
    index_response_tx
        .send(IndexResponse::Finished {
            request_id: index_request.request_id,
            source: IndexSource::FileList(filelist.clone()),
        })
        .expect("send index response");

    app.poll_index_response();

    assert!(app.shell.runtime.notice.contains(reason));
    assert!(!app.shell.runtime.notice.contains("Local cache saved"));
    assert!(app.shell.runtime.notice.contains("Created"));
    assert!(app.shell.runtime.notice.contains("5 entries"));
    assert!(app
        .shell
        .runtime
        .notice
        .contains(filelist.to_string_lossy().as_ref()));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_completion_survives_only_the_refresh_search_in_either_tab() {
    for background in [false, true] {
        let root = test_root("completion-search");
        fs::create_dir_all(&root).unwrap();
        let mut app = FlistWalkerApp::new(root.clone(), 50, "needle".into());
        reset_index_request_state_for_test(&mut app);
        let owner = app.current_tab_id().unwrap();
        let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = index_tx;
        let (tx, rx) = mpsc::channel();
        app.shell.indexing.rx = rx;
        let (search_tx, search_rx) = mpsc::channel();
        app.shell.search.tx = search_tx;
        app.request_index_refresh();
        let req = index_rx.try_recv().unwrap();
        seed_filelist_completion_notice(&mut app, req.request_id, owner, &root);
        if background {
            app.create_new_tab();
        }
        tx.send(IndexResponse::Finished {
            request_id: req.request_id,
            source: IndexSource::FileList(root.join("FileList.txt")),
        })
        .unwrap();
        app.poll_index_response();
        let id = if background {
            app.shell.tabs.get(0).unwrap().pending_request_id
        } else {
            app.shell.search.pending_request_id()
        }
        .expect("reindex must search for needle");
        assert!(search_rx.try_iter().any(|request| request.request_id == id));
        let (sender, receiver) = mpsc::channel();
        app.shell.search.rx = receiver;
        let respond = |request_id| {
            sender
                .send(SearchResponse {
                    request_id,
                    results: vec![],
                    total_match_count: 0,
                    sort_mode: ResultSortMode::Score,
                    sort_scope: ResultSortScope::ShownResults,
                    error: None,
                })
                .unwrap()
        };
        respond(id);
        app.poll_search_response();
        let message = if background {
            &app.shell.tabs.get(0).unwrap().notice
        } else {
            &app.shell.runtime.notice
        };
        assert_eq!(
            message, "Created FileList.txt: 5 entries",
            "background={background}"
        );
        if !background {
            app.shell.runtime.query_state.query = "new".into();
            app.update_results();
            respond(app.shell.search.pending_request_id().unwrap());
            app.poll_search_response();
            assert!(app.shell.runtime.notice.is_empty());
        }
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn regression_filelist_completion_notice_is_not_cleared_by_another_tab_refresh() {
    let root = test_root("filelist-completion-notice-cross-tab-refresh");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let first_tab_id = app.current_tab_id().expect("first tab id");
    app.create_new_tab();
    let (index_tx, _index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    app.shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .insert(
            77,
            PendingFileListIndexCompletionNotice {
                tab_id: first_tab_id,
                root: root.clone(),
                notice: "Created FileList.txt".to_string(),
            },
        );

    app.request_index_refresh();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .contains_key(&77));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_filelist_completion_notice_is_cleared_by_same_tab_supersede() {
    let root = test_root("filelist-completion-notice-same-tab-supersede");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (index_tx, _index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    let tab_id = app.current_tab_id().expect("tab id");
    app.shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .insert(
            78,
            PendingFileListIndexCompletionNotice {
                tab_id,
                root: root.clone(),
                notice: "Created FileList.txt".to_string(),
            },
        );

    app.request_create_filelist_walker_refresh();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

fn seed_filelist_completion_notice(
    app: &mut FlistWalkerApp,
    request_id: u64,
    tab_id: u64,
    root: &Path,
) {
    app.shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .insert(
            request_id,
            PendingFileListIndexCompletionNotice {
                tab_id,
                root: root.to_path_buf(),
                notice: "Created FileList.txt: 5 entries".to_string(),
            },
        );
}

#[test]
fn filelist_completion_notice_is_restored_after_background_reindex_finishes() {
    let root = test_root("filelist-completion-notice-background-finish");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let creator_tab_id = app.current_tab_id().expect("creator tab id");
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = filelist_rx;
    let (index_tx, index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    app.shell.features.filelist.workflow.pending_request_id = Some(14);
    app.shell.features.filelist.workflow.pending_request_tab_id = Some(creator_tab_id);
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;
    app.shell.runtime.use_filelist = false;
    let filelist = root.join("FileList.txt");

    filelist_tx
        .send(FileListResponse::Finished {
            warning: String::new(),
            cache_skip: None,
            request_id: 14,
            root: root.clone(),
            path: filelist.clone(),
            count: 5,
        })
        .expect("send filelist response");
    app.poll_filelist_response();
    let index_request = index_request_rx
        .try_recv()
        .expect("reindex request should be sent");
    app.create_new_tab();

    index_response_tx
        .send(IndexResponse::Finished {
            request_id: index_request.request_id,
            source: IndexSource::FileList(filelist),
        })
        .expect("send index response");
    app.poll_index_response();

    let creator_tab = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == creator_tab_id)
        .expect("creator tab");
    assert!(creator_tab.notice.contains("Created"));
    assert!(creator_tab.notice.contains("5 entries"));
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_completion_notice_follows_creator_when_tab_switch_precedes_response() {
    let root = test_root("filelist-completion-notice-switch-before-response");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let creator_tab_id = app.current_tab_id().expect("creator tab id");
    let (filelist_tx, filelist_rx) = mpsc::channel::<FileListResponse>();
    app.shell.worker_bus.filelist.rx = filelist_rx;
    let (index_tx, index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    reset_index_request_state_for_test(&mut app);
    let (index_response_tx, index_response_rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = index_response_rx;
    app.shell.features.filelist.workflow.pending_request_id = Some(15);
    app.shell.features.filelist.workflow.pending_request_tab_id = Some(creator_tab_id);
    app.shell.features.filelist.workflow.pending_root = Some(root.clone());
    app.shell.features.filelist.workflow.in_progress = true;
    app.shell.runtime.use_filelist = false;
    let filelist = root.join("FileList.txt");
    app.create_new_tab();

    filelist_tx
        .send(FileListResponse::Finished {
            warning: String::new(),
            cache_skip: None,
            request_id: 15,
            root: root.clone(),
            path: filelist.clone(),
            count: 5,
        })
        .expect("send filelist response");
    app.poll_filelist_response();
    let index_request = index_request_rx
        .try_recv()
        .expect("background reindex request should be sent");
    assert_eq!(index_request.tab_id, creator_tab_id);

    index_response_tx
        .send(IndexResponse::Finished {
            request_id: index_request.request_id,
            source: IndexSource::FileList(filelist),
        })
        .expect("send index response");
    app.poll_index_response();

    let creator_tab = app
        .shell
        .tabs
        .iter()
        .find(|tab| tab.id == creator_tab_id)
        .expect("creator tab");
    assert!(creator_tab.notice.contains("Created"));
    assert!(creator_tab.notice.contains("5 entries"));
    assert!(!app.shell.runtime.notice.contains("Created"));
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_completion_notice_is_discarded_when_reindex_fails() {
    let root = test_root("filelist-completion-notice-index-failure");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");
    let request_id = 91;
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = rx;
    app.shell.indexing.pending_request_id = Some(request_id);
    app.shell.indexing.request_tabs.insert(request_id, tab_id);
    seed_filelist_completion_notice(&mut app, request_id, tab_id, &root);

    tx.send(IndexResponse::Failed {
        request_id,
        error: "fixture failure".to_string(),
    })
    .expect("send failure");
    app.poll_index_response();

    assert!(app.shell.runtime.notice.contains("Indexing failed"));
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn filelist_completion_notice_is_restored_when_reindex_is_canceled() {
    let root = test_root("filelist-completion-notice-index-canceled");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");
    let request_id = 92;
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = rx;
    app.shell.indexing.pending_request_id = Some(request_id);
    app.shell.indexing.request_tabs.insert(request_id, tab_id);
    seed_filelist_completion_notice(&mut app, request_id, tab_id, &root);

    tx.send(IndexResponse::Canceled { request_id })
        .expect("send canceled");
    app.poll_index_response();

    assert!(app.shell.runtime.notice.contains("Created"));
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mismatched_index_response_does_not_consume_filelist_completion_notice() {
    let root = test_root("filelist-completion-notice-request-mismatch");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");
    let pending_notice_request_id = 93;
    let active_request_id = 94;
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = rx;
    app.shell.indexing.pending_request_id = Some(active_request_id);
    app.shell
        .indexing
        .request_tabs
        .insert(active_request_id, tab_id);
    seed_filelist_completion_notice(&mut app, pending_notice_request_id, tab_id, &root);

    tx.send(IndexResponse::Canceled {
        request_id: active_request_id,
    })
    .expect("send canceled");
    app.poll_index_response();

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .contains_key(&pending_notice_request_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn root_change_discards_filelist_completion_notice_for_same_tab() {
    let root = test_root("filelist-completion-notice-root-change-old");
    let new_root = test_root("filelist-completion-notice-root-change-new");
    fs::create_dir_all(&root).expect("create old root");
    fs::create_dir_all(&new_root).expect("create new root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");
    let (index_tx, _index_request_rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = index_tx;
    seed_filelist_completion_notice(&mut app, 95, tab_id, &root);

    app.apply_root_change_direct(new_root.clone());

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&new_root);
}

#[test]
fn closing_tab_discards_its_filelist_completion_notice() {
    let root = test_root("filelist-completion-notice-close-tab");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let closing_tab_id = app.current_tab_id().expect("closing tab id");
    app.create_new_tab();
    seed_filelist_completion_notice(&mut app, 96, closing_tab_id, &root);

    app.close_tab_index(0);

    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_index_completion_notices
        .is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn create_filelist_through_linked_gui_root_uses_the_completed_walker_snapshot() {
    let scope = test_settings_scope("walker-linked-settings");
    let top = test_root("walker-linked-gui");
    let original = top.join("physical");
    let root = top.join("selected");
    fs::create_dir_all(&original).unwrap();
    fs::write(original.join("entry.txt"), "sample").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&original, &root).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&root)
        .arg(&original)
        .status()
        .unwrap()
        .success());
    let mut app = scope.app(root.clone(), 50, String::new());
    app.shell.runtime.use_filelist = false;
    app.create_filelist();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let list = original.join("FileList.txt");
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
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.shell.runtime.notice
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(fs::read_to_string(list).unwrap(), "entry.txt\n");
    drop(app);
    #[cfg(windows)]
    fs::remove_dir(root).unwrap();
    fs::remove_dir_all(top).unwrap();
}

fn settled_walker_for_creation(name: &str) -> (FlistWalkerApp, PathBuf) {
    let scope = test_settings_scope(name);
    let root = test_root(name);
    fs::create_dir_all(root.join("dir")).unwrap();
    fs::write(root.join("alpha.txt"), "a").unwrap();
    fs::write(root.join("ignored.txt"), "i").unwrap();
    let mut app = scope.app(root.clone(), 1, "alpha".into());
    app.shell.runtime.use_filelist = false;
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.in_progress || app.shell.indexing.pending_finish.is_some() {
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_search_response();
        assert!(Instant::now() < deadline, "Walker did not settle");
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.all_entries.len(), 3);
    (app, root)
}

#[test]
fn create_filelist_reuses_complete_walker_without_index_request() {
    let (mut app, root) = settled_walker_for_creation("reuse-walker");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.shell.ui.ignore_list_enabled = true;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["ignored".into()].into());
    fs::write(root.join("added-after-walk.txt"), "later").unwrap();
    app.create_filelist();
    assert!(rx.try_recv().is_err(), "unexpected second walk");
    assert!(app.shell.features.filelist.workflow.in_progress);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.features.filelist.workflow.in_progress {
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
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::yield_now();
    }
    let text = fs::read_to_string(root.join("FileList.txt")).unwrap();
    assert!(text
        .lines()
        .any(|line| line.starts_with("#@FlistWalker IgnoreRules=")));
    assert!(root.join("FileList.cache").is_file());
    let mut rows: Vec<_> = text
        .lines()
        .skip_while(|line| line.starts_with("#@FlistWalker "))
        .collect();
    rows.sort();
    assert_eq!(rows, ["alpha.txt", "dir"]);
    // The post-write refresh reads the new FileList, not another Walker snapshot.
    let reload = rx.try_recv().expect("reload created list");
    assert!(reload.use_filelist);
    assert!(!reload.complete_walker_snapshot);
    assert!(rx.try_recv().is_err());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn create_filelist_rewalks_after_follow_links_change() {
    let (mut app, root) = settled_walker_for_creation("reuse-walker-follow");
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.shell.runtime.follow_links = !app.shell.runtime.follow_links;
    app.create_filelist();
    assert!(rx.try_recv().unwrap().complete_walker_snapshot);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn create_filelist_shares_large_walker_snapshot_and_keeps_cancelable_preflight() {
    let (mut app, root) = settled_walker_for_creation("reuse-large");
    let entries = Arc::new(
        (0..100_000)
            .map(|i| file_entry(root.join(format!("entry-{i}.txt"))))
            .collect::<Vec<_>>(),
    );
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&entries), Arc::clone(&entries));
    let (tx, rx) = mpsc::channel::<FileListRequest>();
    app.shell.worker_bus.filelist.tx = tx;
    let start = Instant::now();
    app.create_filelist();
    let request = rx.try_recv().expect("send directly to preflight");
    eprintln!(
        "100k Walker entries, GUI dispatch to FileList worker {:?}",
        start.elapsed()
    );
    assert_eq!(request.phase, FileListRequestPhase::Preflight);
    assert!(
        matches!(request.entries, Some(FileListInput::Walker { entries: ref shared, .. }) if Arc::ptr_eq(shared, &entries))
    );
    assert!(request.walked_root.is_some());
    app.cancel_create_filelist();
    assert!(request.cancel.load(std::sync::atomic::Ordering::Relaxed));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_cancel_overwrite_preserves_committed_list_and_search_scope() {
    let scope = test_settings_scope("filelist-isolation");
    let root = test_root("filelist-isolation");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "released.txt\n").unwrap();
    fs::write(root.join("released.txt"), "released").unwrap();
    fs::write(root.join("prototype.txt"), "draft").unwrap();
    let mut app = scope.app(root.clone(), 50, String::new());
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(10);
    let poll = |app: &mut FlistWalkerApp| {
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_filelist_response();
        app.poll_search_response();
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::yield_now();
    };
    while app.shell.indexing.in_progress || app.shell.indexing.pending_finish.is_some() {
        poll(&mut app);
    }
    let original = Arc::clone(&app.shell.runtime.all_entries);
    assert_eq!(original.len(), 1);
    let original_source = app.shell.indexing.build.index.source.clone();
    assert!(matches!(original_source, IndexSource::FileList(_)));
    app.create_filelist();
    app.cancel_pending_filelist_use_walker();
    assert!(Arc::ptr_eq(&original, &app.shell.runtime.all_entries));
    for overwrite in [false, true] {
        app.create_filelist();
        app.confirm_pending_filelist_use_walker();
        while app
            .shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .is_none()
        {
            poll(&mut app);
            assert!(!app
                .shell
                .runtime
                .results
                .iter()
                .any(|(path, _)| path.ends_with("prototype.txt")));
        }
        if !overwrite {
            app.cancel_pending_filelist_overwrite();
            assert_eq!(fs::read_to_string(&list).unwrap(), "released.txt\n");
            assert_eq!(app.shell.indexing.build.index.source, original_source);
            assert!(Arc::ptr_eq(&original, &app.shell.runtime.all_entries));
            assert!(!app.shell.indexing.in_progress);
            assert_eq!(app.shell.runtime.entries.len(), 1);
        } else {
            app.confirm_pending_filelist_overwrite();
            while app.shell.features.filelist.workflow.in_progress
                || app.shell.indexing.in_progress
                || app.shell.indexing.pending_finish.is_some()
            {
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
                poll(&mut app);
            }
            assert!(fs::read_to_string(&list).unwrap().contains("prototype.txt"));
            assert!(app
                .shell
                .runtime
                .entries
                .iter()
                .any(|e| e.path.ends_with("prototype.txt")));
        }
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_creation_only_cancel_restores_ready_and_keeps_pending_search() {
    let scope = test_settings_scope("cancel-while-scanning");
    let root = test_root("cancel-while-scanning");
    fs::create_dir_all(&root).unwrap();
    let mut app = scope.app(root.clone(), 50, "needle".into());
    reset_index_request_state_for_test(&mut app);
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.search.set_pending_request_id(Some(77));
    app.shell.search.set_in_progress(true);
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    assert!(rx.try_recv().unwrap().complete_walker_snapshot);
    assert_eq!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Refreshing
    );
    app.cancel_create_filelist();
    assert_eq!(
        (
            app.shell.indexing.lifecycle(),
            app.shell.search.pending_request_id()
        ),
        (TabResourceLifecycle::Ready, Some(77))
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
#[cfg(unix)]
fn tc_165_gui_partial_rebuild_preserves_old_rows_and_updates_siblings() {
    use std::os::unix::fs::PermissionsExt;
    let scope = test_settings_scope("partial-walker");
    let root = test_root("partial-walker");
    let list = root.join("FileList.txt");
    let blocked = root.join("private");
    fs::create_dir_all(&blocked).unwrap();
    fs::write(root.join("new.txt"), []).unwrap();
    fs::write(&list, "private/old.txt\nprivate/ignored.txt\nobsolete\n").unwrap();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read_dir(&blocked).is_err();
    let mut app = scope.app(root.clone(), 50, String::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    let settle = |app: &mut FlistWalkerApp| loop {
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_active_entry_filter();
        app.poll_filelist_response();
        if !app.shell.indexing.in_progress
            && app.shell.indexing.pending_finish.is_none()
            && app.shell.indexing.pending_request_id.is_none()
            && !app.shell.features.filelist.workflow.in_progress
        {
            break;
        }
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::sleep(Duration::from_millis(1));
    };
    settle(&mut app);
    app.shell.ui.ignore_list_enabled = true;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["ignored".into()].into());
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    settle(&mut app);
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        fs::read_to_string(&list).unwrap(),
        "private/old.txt\nprivate/ignored.txt\nobsolete\n"
    );
    assert!(
        app.shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .is_some(),
        "{}",
        app.shell.runtime.notice
    );
    app.confirm_pending_filelist_overwrite();
    settle(&mut app);
    let result = fs::read_to_string(&list).unwrap();
    assert!(result.contains("new.txt") && !result.contains("obsolete"));
    if denied {
        assert!(result.contains("private/old.txt"));
        assert!(!result.contains("ignored.txt"));
        assert!(
            app.shell.runtime.notice.contains("warning"),
            "{}",
            app.shell.runtime.notice
        );
    }
    if denied {
        // The same user can deliberately drop the stale path on the next rebuild.
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
        app.create_filelist();
        app.confirm_pending_filelist_use_walker();
        settle(&mut app);
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o700)).unwrap();
        let ctx = eframe::egui::Context::default();
        let mut frame = |events| {
            ctx.run_ui(
                eframe::egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::app::render_dialogs::render_filelist_dialogs(&mut app, ui.ctx());
                },
            )
            .shapes
        };
        let label = |shapes: &[eframe::egui::epaint::ClippedShape], text: &str| {
            shapes.iter().find_map(|shape| match &shape.shape {
                eframe::egui::Shape::Text(t) if t.galley.text().starts_with(text) => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            })
        };
        frame(vec![]);
        let dialog = frame(vec![]);
        assert!(label(&dialog, "Confirm full update").is_none());
        let pos = label(&dialog, "Full update (").expect("full update checkbox");
        use eframe::egui::{Event, PointerButton};
        let click = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![Event::PointerMoved(pos), click(true), click(false)]);
        assert!(label(&frame(vec![]), "Confirm full update").is_some());
        assert_eq!(fs::read_to_string(&list).unwrap(), result);
        app.confirm_pending_filelist_overwrite();
        settle(&mut app);
        let text = fs::read_to_string(&list).unwrap();
        assert!(!text.contains("old.txt") && text.contains("new.txt"));
        assert!(blocked.is_dir());
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_165_creation_only_failure_restores_ready_and_keeps_pending_search() {
    let scope = test_settings_scope("fail-while-scanning");
    let root = test_root("fail-while-scanning");
    fs::create_dir_all(&root).unwrap();
    let mut app = scope.app(root.clone(), 50, "needle".into());
    reset_index_request_state_for_test(&mut app);
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.search.set_pending_request_id(Some(77));
    app.shell.search.set_in_progress(true);
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    let request_id = rx.try_recv().unwrap().request_id;
    assert_eq!(
        app.shell.indexing.lifecycle(),
        TabResourceLifecycle::Refreshing
    );
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    tx.send(IndexResponse::Failed {
        request_id,
        error: "Too many enumeration errors".into(),
    })
    .unwrap();
    app.poll_index_response();
    assert!(app
        .shell
        .indexing
        .index_start_admitted(app.current_tab_id().unwrap()));
    assert_eq!(
        (
            app.shell.indexing.lifecycle(),
            app.shell.search.pending_request_id()
        ),
        (TabResourceLifecycle::Ready, Some(77))
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_filelist_output_waits_for_choice_and_escape_discards_plan() {
    let (mut app, root) = settled_walker_for_creation("filelist-output-cancel");
    app.create_filelist();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.features.filelist.workflow.in_progress {
        app.poll_filelist_response();
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::yield_now();
    }
    assert!(
        app.can_cancel_create_filelist(),
        "{}",
        app.shell.runtime.notice
    );
    let ctx = egui::Context::default();
    let mut frame = || {
        ctx.run_ui(Default::default(), |ui| {
            crate::app::render_dialogs::render_filelist_dialogs(&mut app, ui.ctx());
        })
    };
    frame();
    let output = frame();
    for label in ["Include FileList.txt", "Cache only", "Cancel"] {
        assert!(
            output.shapes.iter().any(|shape| matches!(&shape.shape,
                egui::Shape::Text(t) if t.galley.text() == label
            )),
            "missing {label}"
        );
    }
    run_shortcuts_frame(
        &mut app,
        false,
        vec![crate::app::tests::support::key_event(
            egui::Key::Escape,
            egui::Modifiers::NONE,
        )],
    );
    assert!(!app.can_cancel_create_filelist());
    assert!(!root.join("FileList.txt").exists());
    assert!(!root.join("FileList.cache").exists());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_filelist_output_cache_only_reloads_saved_rows() {
    let (mut app, root) = settled_walker_for_creation("filelist-output-cache");
    app.create_filelist();
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.shell.features.filelist.workflow.in_progress {
        app.poll_filelist_response();
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::yield_now();
    }
    assert_eq!(
        app.current_filelist_dialog_kind(),
        Some(FileListDialogKind::Output)
    );
    assert!(!root.join("FileList.txt").exists());
    // A late change distinguishes a reload of the saved list from a fresh walk.
    fs::write(root.join("alpha-late.txt"), "a").unwrap();
    for key in [egui::Key::ArrowRight, egui::Key::Enter] {
        run_shortcuts_frame(
            &mut app,
            false,
            vec![crate::app::tests::support::key_event(
                key,
                egui::Modifiers::NONE,
            )],
        );
    }
    assert!(app.shell.features.filelist.workflow.in_progress);
    while app.shell.features.filelist.workflow.in_progress
        || app.shell.indexing.in_progress
        || app.shell.indexing.pending_finish.is_some()
        || app.shell.indexing.pending_request_id.is_some()
    {
        app.poll_filelist_response();
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_search_response();
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        thread::yield_now();
    }
    let path = root.join("FileList.cache");
    assert!(path.is_file(), "{}", app.shell.runtime.notice);
    assert!(!root.join("FileList.txt").exists());
    assert!(app.shell.runtime.use_filelist);
    assert_eq!(
        app.shell.runtime.freshness.as_ref().unwrap().source,
        IndexSource::FileList(path)
    );
    assert_eq!(app.shell.runtime.all_entries.len(), 3);
    assert!(
        app.shell.runtime.notice.contains("3 entries"),
        "{}",
        app.shell.runtime.notice
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_filelist_output_cache_only_preserves_auto_update_through_parent_choice() {
    check_cache_only_toggle(None);
    check_cache_only_toggle(Some(false));
    check_cache_only_toggle(Some(true));
}

fn check_cache_only_toggle(existing: Option<bool>) {
    let initial = existing.unwrap_or(false);
    let root = test_root("filelist-output-replace");
    fs::create_dir_all(&root).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.filelist.tx = tx;
    let tab = app.current_tab_id().unwrap();
    app.complete_filelist_preflight(
        tab,
        root.clone(),
        31,
        existing.map(|_| root.join("FileList.cache")),
        Some(initial),
        true,
    );
    let ctx = egui::Context::default();
    let mut frame = |events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                crate::app::render_dialogs::render_filelist_dialogs(&mut app, ui.ctx());
                app.dispatch_render_commands(ui.ctx());
            },
        )
    };
    frame(vec![]);
    let label = |out: &egui::FullOutput, text: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {text}"))
    };
    let click = |pos| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    };
    let check_update_help = |out: &egui::FullOutput, enabled: bool| {
        let count = |label: &str| {
            out.shapes
                .iter()
                .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
                .count()
        };
        assert_eq!(count("Enable auto-update on creation"), 1);
        assert_eq!(
            count("Auto-update and parent list references work with either option."),
            1
        );
        assert_eq!(count("Cache only skips auto-update."), 0);
        assert_eq!(
            count("All PCs using this list share the interval. It defaults to 1 h for local storage and 24 h otherwise."),
            usize::from(existing.is_none() && enabled)
        );
        if let Some(previous) = existing {
            let expected = match (previous, enabled) {
                (true, true) => "Auto-update stays on for all PCs using this list.",
                (true, false) => "Saving turns off auto-update for all PCs using this list.",
                (false, true) => "Saving turns on auto-update for all PCs using this list.",
                (false, false) => "Auto-update stays off for all PCs using this list.",
            };
            assert_eq!(count(expected), 1, "{expected}");
        }
    };
    let output = frame(vec![]);
    check_update_help(&output, initial);
    label(
        &output,
        "Including FileList.txt also saves FileList.cache. The text list takes priority.",
    );
    if existing.is_some() {
        label(&output, "Cache only replaces the existing FileList.cache.");
    }
    frame(click(label(&output, "Enable auto-update on creation")));
    frame(vec![]);
    let output = frame(vec![]);
    check_update_help(&output, !initial);
    frame(click(label(&output, "Cache only")));
    assert!(rx.try_recv().is_err());
    frame(vec![]);
    let parent = frame(vec![]);
    label(
        &parent,
        "Add a reference to FileList.cache in existing parent FileLists?",
    );
    label(
        &parent,
        "Text and cache-only parents must have auto-update off to accept new references.",
    );
    assert!(!parent
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, egui::Shape::Text(t)
        if t.galley.text().starts_with("Enable auto-update"))));
    let propagate = !initial;
    frame(click(label(
        &parent,
        if propagate {
            "Continue"
        } else {
            "Current Root Only"
        },
    )));
    let request = rx.try_recv().expect("cache-only request");
    assert_eq!(request.phase, FileListRequestPhase::WriteCache);
    assert_eq!(request.prepared_request_id, Some(31));
    assert_eq!(request.propagate_to_ancestors, propagate);
    assert_eq!(request.auto_update_change, Some(!initial));
    assert!(app
        .shell
        .features
        .filelist
        .shared
        .take_creation(31)
        .is_none());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_cancel_parent_choice_discards_pending_cache_and_auto_update() {
    let root = test_root("cache-parent-cancel");
    fs::create_dir_all(&root).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.filelist.tx = tx;
    app.complete_filelist_preflight(
        app.current_tab_id().unwrap(),
        root.clone(),
        37,
        None,
        Some(false),
        true,
    );
    for key in [
        egui::Key::ArrowLeft,
        egui::Key::Space,
        egui::Key::Tab,
        egui::Key::Tab,
        egui::Key::Enter,
    ] {
        run_shortcuts_frame(
            &mut app,
            false,
            vec![crate::app::tests::support::key_event(
                key,
                egui::Modifiers::NONE,
            )],
        );
    }
    assert_eq!(
        app.current_filelist_dialog_kind(),
        Some(FileListDialogKind::Ancestor)
    );
    assert!(rx.try_recv().is_err());
    run_shortcuts_frame(
        &mut app,
        false,
        vec![crate::app::tests::support::key_event(
            egui::Key::Escape,
            egui::Modifiers::NONE,
        )],
    );
    let discard = rx.try_recv().unwrap();
    assert_eq!(discard.phase, FileListRequestPhase::Discard);
    assert_eq!(discard.prepared_request_id, Some(37));
    assert!(app
        .shell
        .features
        .filelist
        .shared
        .take_creation(37)
        .is_none());
    assert!(app.current_filelist_dialog_kind().is_none());
    assert!(rx.try_recv().is_err());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_switch_to_cache_only_requires_explicit_delete_confirmation() {
    let root = test_root("filelist-switch-to-cache");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("filelist.txt");
    fs::write(&list, "old\n").unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel();
    let (reply, replies) = mpsc::channel();
    app.shell.worker_bus.filelist.tx = tx;
    app.shell.worker_bus.filelist.rx = replies;
    let press = |app: &mut FlistWalkerApp, key| {
        run_shortcuts_frame(
            app,
            false,
            vec![crate::app::tests::support::key_event(
                key,
                egui::Modifiers::NONE,
            )],
        );
    };
    for key in [egui::Key::Escape, egui::Key::Enter, egui::Key::ArrowLeft] {
        app.request_walked_filelist_creation(
            app.current_tab_id().unwrap(),
            root.clone(),
            FileListInput::Dedicated {
                entries: vec![],
                ignore_terms: Some(Arc::new(vec!["ignored".to_string()].into())),
                ignore_case: true,
            },
            None,
        );
        let id = rx.try_recv().unwrap().request_id;
        reply
            .send(FileListResponse::PreflightFinished {
                request_id: id,
                root: root.clone(),
                existing_path: Some(list.clone()),
                auto_update: Some(true),
                ancestor_confirmation_needed: true,
            })
            .unwrap();
        app.poll_filelist_response();
        let dialogs = app.gui_surface_snapshot().filelist_dialogs;
        assert_eq!(dialogs[0].buttons, ["Overwrite", "Cache only...", "Cancel"]);
        assert!(dialogs[0]
            .lines
            .iter()
            .any(|s| s.contains("including global rules")));
        for key in [
            egui::Key::ArrowLeft,
            egui::Key::Space,
            egui::Key::Tab,
            egui::Key::Tab,
            egui::Key::Enter,
        ] {
            press(&mut app, key);
        }
        assert!(rx.try_recv().is_err());
        let dialogs = app.gui_surface_snapshot().filelist_dialogs;
        assert_eq!(dialogs.len(), 1);
        assert_eq!(dialogs[0].title, "Switch to cache only?");
        assert_eq!(dialogs[0].buttons, ["Save cache and delete text", "Cancel"]);
        let warning = dialogs[0].lines.join("\n");
        assert!(warning.contains(&crate::ui_model::normalize_path_for_display(&list)));
        assert!(warning.contains("only after saving FileList.cache"));
        assert!(warning.contains("Parent FileLists can still use their existing references."));
        // Neither a repeated Cache only action nor another request's
        // confirmation can authorize this text deletion.
        app.confirm_pending_filelist_cache_only();
        app.confirm_replace_text_with_cache(id - 1);
        assert!(rx.try_recv().is_err());
        press(&mut app, key);
        if key == egui::Key::ArrowLeft {
            assert!(rx.try_recv().is_err());
            press(&mut app, egui::Key::Enter);
            let write = rx.try_recv().unwrap();
            assert_eq!(write.phase, FileListRequestPhase::ReplaceTextWithCache);
            assert_eq!(write.prepared_request_id, Some(id));
            assert_eq!(write.auto_update_change, Some(false));
            assert!(!write.propagate_to_ancestors);
        } else {
            assert_eq!(rx.try_recv().unwrap().phase, FileListRequestPhase::Discard);
        }
        assert!(rx.try_recv().is_err());
        assert!(app.current_filelist_dialog_kind().is_none());
        assert_eq!(fs::read_to_string(&list).unwrap(), "old\n");
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_052_confirmed_cache_switch_reloads_the_saved_cache_without_text() {
    let scope = test_settings_scope("filelist-confirm-cache");
    let root = test_root("filelist-confirm-cache");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "one\n").unwrap();
    fs::write(root.join("one"), []).unwrap();
    fs::write(root.join("two"), []).unwrap();
    let mut app = scope.app(root.clone(), 50, String::new());
    let deadline = Instant::now() + Duration::from_secs(10);
    let settle = |app: &mut FlistWalkerApp| loop {
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_filelist_response();
        app.poll_search_response();
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        if !app.shell.indexing.in_progress
            && app.shell.indexing.pending_finish.is_none()
            && app.shell.indexing.pending_request_id.is_none()
            && !app.shell.features.filelist.workflow.in_progress
        {
            break;
        }
        thread::yield_now();
    };
    settle(&mut app);
    assert_eq!(app.shell.runtime.all_entries.len(), 1);
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    settle(&mut app);
    let ctx = egui::Context::default();
    let click = |app: &mut FlistWalkerApp, label: &str| {
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    crate::app::render_dialogs::render_filelist_dialogs(app, ui.ctx());
                    app.dispatch_render_commands(ui.ctx());
                },
            )
        };
        frame(vec![]);
        let output = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![
            egui::Event::PointerMoved(pos),
            button(true),
            button(false),
        ]);
    };
    click(&mut app, "Cache only...");
    assert_eq!(fs::read_to_string(&list).unwrap(), "one\n");
    assert!(!app.shell.features.filelist.workflow.in_progress);
    click(&mut app, "Save cache and delete text");
    assert!(app.shell.features.filelist.workflow.in_progress);
    settle(&mut app);
    assert!(!list.exists(), "{}", app.shell.runtime.notice);
    assert_eq!(
        app.shell.runtime.freshness.as_ref().unwrap().source,
        IndexSource::FileList(root.join("FileList.cache"))
    );
    let mut entries = app
        .shell
        .runtime
        .all_entries
        .iter()
        .map(|entry| entry.path.to_path_buf())
        .collect::<Vec<_>>();
    entries.sort_unstable();
    assert_eq!(entries, [root.join("one"), root.join("two")]);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_creation_shows_auto_update_only_after_walker_confirmation() {
    let root = test_root("creation-toggle-once");
    fs::create_dir_all(&root).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.create_filelist();
    assert!(app
        .shell
        .features
        .filelist
        .workflow
        .pending_use_walker_confirmation
        .is_some());
    let ctx = egui::Context::default();
    let mut frame = || {
        ctx.run_ui(Default::default(), |ui| {
            crate::app::render_dialogs::render_filelist_dialogs(&mut app, ui.ctx());
        })
    };
    frame();
    let output = frame();
    let has = |label| {
        output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
    };
    assert!(has("Continue"));
    assert!(!has("Enable auto-update on creation"));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_overwrite_reflects_shared_settings_even_from_walker() {
    use crate::indexer::auto::{run, Action};
    let scope = test_settings_scope("overwrite-auto");
    let settings = scope.saved_roots_path();
    let profile = settings.parent().unwrap();
    let root = test_root("overwrite-auto");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "one\n").unwrap();
    let peer = profile.join("peer");
    let apply = |action| run(&list, &peer, action, &|| false).unwrap().info;
    let reviewed = apply(Action::Review).reviewed;
    let expected = apply(Action::Enable { reviewed });
    apply(Action::SetInterval { hours: 7, expected });
    let mut app = scope.app(root.clone(), 50, String::new());
    app.shell.runtime.use_filelist = false;
    app.request_index_refresh();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.in_progress || app.shell.indexing.pending_finish.is_some() {
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_search_response();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    for (enabled, overwrite) in [(true, false), (false, false), (true, true)] {
        let expected = apply(Action::Inspect);
        if !enabled {
            apply(Action::Disable { expected });
        } else if !expected.enabled {
            let reviewed = apply(Action::Review).reviewed;
            apply(Action::Enable { reviewed });
        }
        let original = fs::read(&list).unwrap();
        app.create_filelist();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.features.filelist.workflow.in_progress {
            app.poll_filelist_response();
            assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
            thread::yield_now();
        }
        assert!(
            app.shell
                .features
                .filelist
                .workflow
                .pending_confirmation
                .is_some(),
            "{}",
            app.shell.runtime.notice
        );
        let ctx = egui::Context::default();
        let mut frame = || {
            ctx.run_ui(Default::default(), |ui| {
                crate::app::render_dialogs::render_filelist_dialogs(&mut app, ui.ctx());
            })
        };
        frame();
        let output = frame();
        let label = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Enable auto-update" => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("auto-update checkbox");
        let checked = output.shapes.iter().any(|s| {
            matches!(&s.shape,
                egui::Shape::Path(p) if p.points.len() == 3 && p.points[1].x < label.left()
                    && (p.points[0].y - label.center().y).abs() < 3.
            )
        });
        assert_eq!(checked, enabled);
        for key in [egui::Key::ArrowLeft, egui::Key::Space] {
            run_shortcuts_frame(
                &mut app,
                false,
                vec![crate::app::tests::support::key_event(
                    key,
                    egui::Modifiers::NONE,
                )],
            );
        }
        assert!(app
            .shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .is_some());
        assert_eq!(fs::read(&list).unwrap(), original);
        if !overwrite {
            app.cancel_pending_filelist_overwrite();
            app.clear_filelist_dialog_selection();
            assert_eq!(fs::read(&list).unwrap(), original);
            continue;
        }
        app.confirm_pending_filelist_overwrite();
        while app.shell.features.filelist.workflow.in_progress {
            app.poll_filelist_response();
            assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
            thread::yield_now();
        }
        let info = apply(Action::Inspect);
        assert_eq!(info.hours, 7);
        assert!(!info.enabled, "{}", app.shell.runtime.notice);
        assert!(
            !run(&list, profile, Action::Inspect, &|| false)
                .unwrap()
                .info
                .enabled
        );
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_creation_keyboard_opt_in_applies_only_to_confirmed_text_write() {
    let (mut app, root) = settled_walker_for_creation("creation-auto-keys");
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.filelist.tx = tx;
    let tab = app.current_tab_id().unwrap();
    let press = |app: &mut FlistWalkerApp, key| {
        run_shortcuts_frame(
            app,
            false,
            vec![crate::app::tests::support::key_event(
                key,
                egui::Modifiers::NONE,
            )],
        );
    };
    for (id, path, initial, change) in [
        (1, None, false, Some(true)),
        (2, Some(root.join("FileList.txt")), false, Some(true)),
        (3, Some(root.join("FileList.txt")), true, None),
    ] {
        app.complete_filelist_preflight(tab, root.clone(), id, path, Some(initial), false);
        if change.is_some() {
            press(&mut app, egui::Key::ArrowLeft);
            press(&mut app, egui::Key::Space);
            assert!(rx.try_recv().is_err());
            press(&mut app, egui::Key::Tab);
        }
        press(&mut app, egui::Key::Enter);
        let req = rx.try_recv().unwrap();
        assert_eq!(req.phase, FileListRequestPhase::Write);
        assert_eq!(req.auto_update_change, change);
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

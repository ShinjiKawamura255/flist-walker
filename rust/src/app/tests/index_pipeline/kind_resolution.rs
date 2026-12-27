use super::*;
use crate::app::worker::channel::bounded_request_channel;
use crate::app::worker::tasks::{spawn_kind_resolver_worker_with, SharedKindResolver};
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;

#[test]
fn tc_151_walker_row_supersedes_earlier_preview_but_not_later_resolution() {
    let scope = test_settings_scope("walker-replaces-preview");
    let root = test_root("walker-replaces-preview");
    let mut app = scope.app(root.clone(), 50, String::new());
    let id = app.shell.indexing.pending_request_id.unwrap();
    let path = root.join("changed");
    app.shell.indexing.build.index.source = IndexSource::Walker;
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    // A preview of the retained selection may have resolved it already in
    // this epoch, before the replacement walk reaches the same path.
    app.apply_entry_kind_updates(&[(path.clone(), EntryKind::file())]);
    app.queue_index_batch(
        id,
        vec![IndexEntry {
            path: path.clone(),
            kind: EntryKind::dir(),
            kind_known: true,
        }],
    );
    assert!(app.drain_queued_index_entries(id, 1));
    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::dir()));
    assert_eq!(app.shell.indexing.build.filtered_len(), 1);
    app.apply_entry_kind_updates(&[(path.clone(), EntryKind::file())]);
    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::file()));
    assert!(!app.is_entry_visible_for_current_filter(app.shell.indexing.build.live_entry(0), None));
}

#[test]
fn tc_151_walker_kinds_follow_live_rows_through_loan_and_commit() {
    let root = test_root("walker-indexed-kinds");
    let scope = test_settings_scope("walker-indexed-kinds");
    let mut app = scope.app(root.clone(), 50, String::new());
    let request_id = app.shell.indexing.pending_request_id.unwrap();
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.rx = rx;
    app.shell.indexing.build.index.source = IndexSource::Walker;
    let file = root.join("a");
    let dir = root.join("b");
    let link = root.join("c");
    let row = |path: &PathBuf, kind| IndexEntry {
        path: path.clone(),
        kind,
        kind_known: true,
    };
    app.queue_index_batch(request_id, vec![row(&file, EntryKind::file())]);
    assert!(app.drain_queued_index_entries(request_id, 1));
    let prefix = app.shell.indexing.build.lend_search_entries().unwrap();
    app.queue_index_batch(
        request_id,
        vec![
            row(&dir, EntryKind::dir()),
            row(&link, EntryKind::link_unknown()),
        ],
    );
    assert!(app.drain_queued_index_entries(request_id, 2));
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));
    assert_eq!(app.find_entry_kind(&link), Some(EntryKind::link_unknown()));
    let cache = &app.shell.indexing.build.entry_kind_cache;
    assert!(
        !cache.entries.contains_key(&file) && !cache.entries.contains_key(&dir),
        "do not retain another owned path per ordinary Walker row"
    );

    drop(prefix);
    tx.send(IndexResponse::Finished {
        request_id,
        source: IndexSource::Walker,
    })
    .unwrap();
    app.poll_index_response();
    assert_eq!(app.shell.runtime.all_entries.len(), 3);
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));
    app.apply_entry_kind_updates(&[(link.clone(), EntryKind::link(true))]);
    assert_eq!(app.find_entry_kind(&link), Some(EntryKind::link(true)));
    assert!(!app
        .shell
        .indexing
        .build
        .pending_kind_paths_set
        .contains(&file));
    assert!(!app
        .shell
        .indexing
        .build
        .pending_kind_paths_set
        .contains(&dir));
}

#[test]
fn tc_151_stopping_a_walker_refresh_restores_committed_empty_query_kinds() {
    check_walker_refresh_stop(true);
}

#[test]
fn tc_151_stopping_before_walker_started_keeps_committed_empty_query_kinds() {
    check_walker_refresh_stop(false);
}

fn check_walker_refresh_stop(received_batch: bool) {
    let scope = test_settings_scope("walker-stop-kinds");
    let root = test_root("walker-stop-kinds");
    let mut app = scope.app(root.clone(), 50, String::new());
    let (requests, next) = bounded_request_channel::<IndexRequest>(2);
    let (responses, rx) = mpsc::channel();
    app.shell.indexing.tx = requests;
    app.shell.indexing.rx = rx;
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;

    let file = root.join("file");
    let dir = root.join("dir");
    let partial = root.join("partial");
    let row = |path: &Path, kind| IndexEntry {
        path: path.to_owned(),
        kind,
        kind_known: true,
    };
    let batch = |request_id, entries| {
        responses
            .send(IndexResponse::Started {
                request_id,
                source: IndexSource::Walker,
            })
            .unwrap();
        responses
            .send(IndexResponse::Batch {
                request_id,
                entries,
            })
            .unwrap();
    };
    let finish = |app: &mut FlistWalkerApp, request_id| {
        responses
            .send(IndexResponse::Finished {
                request_id,
                source: IndexSource::Walker,
            })
            .unwrap();
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    };
    app.request_index_refresh();
    let request_id = next.try_recv().unwrap().request_id;
    batch(
        request_id,
        vec![row(&file, EntryKind::file()), row(&dir, EntryKind::dir())],
    );
    finish(&mut app, request_id);
    let committed = Arc::clone(&app.shell.runtime.all_entries);
    let kinds = Arc::clone(app.shell.runtime.walker_kinds.as_ref().unwrap());
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));

    app.restart_current_index();
    let refresh = next.try_recv().unwrap();
    assert_eq!(refresh.root, root);
    assert_ne!(refresh.request_id, request_id);
    if received_batch {
        // Different row order and kind at the same path must not leak into the old snapshot.
        batch(
            refresh.request_id,
            vec![
                row(&partial, EntryKind::file()),
                row(&file, EntryKind::dir()),
                IndexEntry {
                    kind_known: false,
                    ..row(&dir, EntryKind::file())
                },
            ],
        );
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
        assert_eq!(app.find_entry_kind(&file), Some(EntryKind::dir()));
        assert_eq!(app.find_entry_kind(&dir), None);
    }
    app.stop_current_indexing();
    assert!(Arc::ptr_eq(&committed, &app.shell.runtime.all_entries));
    assert_eq!(app.shell.runtime.results.len(), 2);
    assert_eq!(app.shell.runtime.results[0].0, file);
    assert_eq!(app.shell.runtime.results[1].0, dir);
    assert_eq!(app.find_entry_kind(&partial), None);
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));

    if received_batch {
        app.restart_current_index();
        let retry = next.try_recv().unwrap();
        batch(retry.request_id, vec![row(&file, EntryKind::dir())]);
        finish(&mut app, retry.request_id);
        assert_eq!(app.shell.runtime.all_entries.len(), 1);
        assert_eq!(app.find_entry_kind(&file), Some(EntryKind::dir()));
        assert_eq!(app.find_entry_kind(&dir), None);
        assert!(!Arc::ptr_eq(
            &kinds,
            app.shell.runtime.walker_kinds.as_ref().unwrap()
        ));
    } else {
        app.create_new_tab();
        assert_eq!(app.shell.tabs.active_tab_index(), 1);
        assert!(Arc::ptr_eq(&committed, &app.shell.runtime.all_entries));
        assert!(Arc::ptr_eq(
            &kinds,
            app.shell.runtime.walker_kinds.as_ref().unwrap()
        ));
        app.apply_entry_kind_updates(&[(file.clone(), EntryKind::dir())]);
        assert_eq!(app.find_entry_kind(&file), Some(EntryKind::dir()));
        app.switch_to_tab_index(0);
        assert_eq!(app.shell.tabs.active_tab_index(), 0);
        assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
        assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));
    }
}

#[test]
fn tc_151_stopping_walker_rejects_a_late_kind_on_the_active_tab() {
    check_late_walker_kind(false, false);
}

#[test]
fn tc_151_stopping_walker_rejects_a_late_kind_on_an_inactive_tab() {
    check_late_walker_kind(true, false);
}

#[test]
fn tc_151_stopping_walker_never_redispatches_retiring_kinds_when_full() {
    check_late_walker_kind(false, true);
}

fn check_late_walker_kind(inactive: bool, full: bool) {
    let scope = test_settings_scope("walker-late-kind");
    let root = test_root("walker-late-kind");
    let mut app = scope.app(root.clone(), 50, String::new());
    let (tx, requests) = bounded_request_channel::<IndexRequest>(2);
    let (responses, rx) = mpsc::channel();
    app.shell.indexing.tx = tx;
    app.shell.indexing.rx = rx;
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.use_filelist = false;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    let file = root.join("item");
    let other = root.join("item-2");
    let send = |request_id, paths: &[&Path], kind: EntryKind| {
        responses
            .send(IndexResponse::Started {
                request_id,
                source: IndexSource::Walker,
            })
            .unwrap();
        let entries = paths
            .iter()
            .map(|path| IndexEntry {
                path: path.to_path_buf(),
                kind,
                kind_known: !kind.needs_resolution(),
            })
            .collect();
        responses
            .send(IndexResponse::Batch {
                request_id,
                entries,
            })
            .unwrap();
    };
    app.request_index_refresh();
    let request_id = requests.try_recv().unwrap().request_id;
    send(request_id, &[&file], EntryKind::file());
    responses
        .send(IndexResponse::Finished {
            request_id,
            source: IndexSource::Walker,
        })
        .unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    if inactive {
        app.create_new_tab();
        app.switch_to_tab_index(0);
    }
    app.restart_current_index();
    let refresh = requests.try_recv().unwrap();
    send(
        refresh.request_id,
        &[&file, &other],
        EntryKind::link_unknown(),
    );
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));

    // A query on the live prefix queues both unresolved links. Leave one
    // request in flight and the other pending behind a full resolver channel.
    let (kind_tx, kinds) = bounded_request_channel(1);
    app.shell.worker_bus.kind.tx = kind_tx;
    let (reply, kind_rx) = mpsc::channel();
    app.shell.worker_bus.kind.rx = kind_rx;
    let (search_tx, searches) = mpsc::channel();
    app.shell.search.tx = search_tx;
    let (result_tx, search_rx) = mpsc::channel();
    app.shell.search.rx = search_rx;
    app.shell.runtime.query_state.query = "item".into();
    app.update_results();
    let search = searches.try_recv().unwrap();
    assert_eq!(search.entries[0].kind, Some(EntryKind::link_unknown()));
    result_tx
        .send(SearchResponse {
            request_id: search.request_id,
            results: vec![(file.clone(), 2.0), (other.clone(), 1.0)],
            total_match_count: 2,
            sort_mode: ResultSortMode::Score,
            sort_scope: ResultSortScope::ShownResults,
            error: None,
        })
        .unwrap();
    drop(search);
    app.poll_search_response();
    app.pump_kind_resolution_requests();
    let request = kinds.try_recv().expect("live link kind request");
    assert_eq!(request.path, file);
    assert_eq!(
        app.shell.indexing.build.pending_kind_paths.front(),
        Some(&other)
    );
    app.clear_query_and_selection();
    if full {
        app.shell.tabs.pause_resource_reclaimer();
        for _ in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
            let mut retired = RetiredIndexBuildResources::empty();
            retired.set_stale_index_entries(vec![IndexEntry {
                path: other.clone(),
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
    if inactive {
        app.switch_to_tab_index(1);
        assert_ne!(app.current_tab_id(), Some(request.tab_id));
        app.stop_all_indexing();
    } else {
        app.stop_current_indexing();
    }
    assert_ne!(
        app.shell.indexing.latest_kind_epochs.lock().unwrap()[&request.tab_id],
        request.epoch
    );
    if full {
        assert!(app.shell.indexing.build_reclaim_pending);
        app.pump_kind_resolution_requests();
        assert!(matches!(kinds.try_recv(), Err(mpsc::TryRecvError::Empty)));
        // The fixture swaps in an empty reclaimer, so one retry must suffice.
        app.shell.tabs.resume_resource_reclaimer();
        app.retry_index_recovery_reclamation();
        assert!(!app.shell.indexing.build_reclaim_pending);
        assert!(app.shell.indexing.build.pending_kind_paths.is_empty());
    }
    reply
        .send(KindResolveResponse {
            tab_id: request.tab_id,
            epoch: request.epoch,
            path: request.path,
            kind: Some(EntryKind::link(true)),
        })
        .unwrap();
    app.poll_kind_response();
    if inactive {
        app.switch_to_tab_index(0);
    }
    assert_eq!(app.current_tab_id(), Some(request.tab_id));
    assert_eq!(app.find_entry_kind(&file), Some(EntryKind::file()));
    assert!(!app.shell.indexing.kind_resolution_in_progress);
    assert_ne!(app.shell.indexing.kind_resolution_epoch, request.epoch);
    assert_eq!(
        app.shell.indexing.latest_kind_epochs.lock().unwrap()[&request.tab_id],
        app.shell.indexing.kind_resolution_epoch
    );
}

#[test]
fn tc_151_kind_full_requeues_without_loss_or_duplication() {
    let root = test_root("tc-151-kind-full-requeue");
    fs::create_dir_all(&root).expect("create root");
    let queued = root.join("queued.lnk");
    let occupied = root.join("occupied.lnk");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");
    let epoch = app.shell.indexing.kind_resolution_epoch;
    let (tx, rx) = bounded_request_channel::<KindResolveRequest>(1);
    tx.send(KindResolveRequest {
        tab_id,
        epoch,
        path: occupied,
    })
    .expect("fill kind queue");
    app.shell.worker_bus.kind.tx = tx;
    app.shell
        .indexing
        .build
        .pending_kind_paths
        .push_back(queued.clone());
    app.shell
        .indexing
        .build
        .pending_kind_paths_set
        .insert(queued.clone());

    app.pump_kind_resolution_requests();

    assert_eq!(
        app.shell
            .indexing
            .build
            .pending_kind_paths
            .iter()
            .filter(|path| **path == queued)
            .count(),
        1
    );
    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths_set
        .contains(&queued));
    assert!(!app
        .shell
        .indexing
        .build
        .in_flight_kind_paths
        .contains(&queued));
    drop(rx);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_151_kind_worker_bounds_total_to_257() {
    use std::sync::Condvar;

    let shutdown = Arc::new(AtomicBool::new(false));
    let latest_epochs = Arc::new(Mutex::new(HashMap::from([(7, 1)])));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (started_tx, started_rx) = mpsc::channel();
    let resolver: SharedKindResolver = {
        let gate = Arc::clone(&gate);
        Arc::new(move |_| {
            started_tx.send(()).expect("signal kind resolver start");
            let (lock, ready) = &*gate;
            let mut open = lock.lock().expect("lock gate");
            while !*open {
                open = ready.wait(open).expect("wait gate");
            }
            Some(EntryKind::file())
        })
    };
    let (tx, rx, handle) =
        spawn_kind_resolver_worker_with(Arc::clone(&shutdown), latest_epochs, resolver);
    let request = |index| KindResolveRequest {
        tab_id: 7,
        epoch: 1,
        path: PathBuf::from(format!("kind-{index}")),
    };
    tx.send(request(0)).expect("start kind worker");
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("kind worker started");
    for index in 1..=256 {
        tx.send(request(index)).expect("fill kind queue");
    }
    assert!(matches!(
        tx.try_send(request(257)),
        Err(mpsc::TrySendError::Full(_))
    ));
    assert_eq!(tx.load().queued, 256);
    assert_eq!(tx.load().inflight, 1);
    assert_eq!(tx.load().capacity, 256);

    let (lock, ready) = &*gate;
    *lock.lock().expect("lock gate") = true;
    ready.notify_all();
    for _ in 0..257 {
        rx.recv_timeout(Duration::from_secs(1))
            .expect("receive kind response");
    }
    shutdown.store(true, Ordering::Relaxed);
    drop(tx);
    handle.join().expect("join kind worker");
}

#[test]
fn tc_153_kind_shutdown_drains_accepted_queue_with_terminal_cancellation() {
    let shutdown = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let resolver: SharedKindResolver = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(EntryKind::file())
        })
    };
    let (tx, rx, handle) = spawn_kind_resolver_worker_with(
        Arc::clone(&shutdown),
        Arc::new(Mutex::new(HashMap::from([(7, 9)]))),
        resolver,
    );
    shutdown.store(true, Ordering::Relaxed);
    for index in 0..4 {
        tx.send(KindResolveRequest {
            tab_id: 7,
            epoch: 9,
            path: PathBuf::from(format!("shutdown-kind-{index}")),
        })
        .expect("accept kind request before channel close");
    }
    drop(tx);

    let mut settled = Vec::new();
    for _ in 0..4 {
        let response = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("terminal shutdown kind response");
        assert_eq!(response.kind, None);
        settled.push(response.path);
    }
    assert_eq!(settled.len(), 4);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    handle.join().expect("join kind worker");
}

#[test]
fn tc_151_stale_or_missing_kind_epoch_skips_metadata_and_settles() {
    let root = test_root("tc-151-kind-stale");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("selected.txt");
    fs::write(&path, "selected").expect("write selected");
    let shutdown = Arc::new(AtomicBool::new(false));
    let latest_epochs = Arc::new(Mutex::new(HashMap::from([(7, 2)])));
    let calls = Arc::new(AtomicUsize::new(0));
    let resolver: SharedKindResolver = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(EntryKind::file())
        })
    };
    let (tx, rx, handle) = spawn_kind_resolver_worker_with(
        Arc::clone(&shutdown),
        Arc::clone(&latest_epochs),
        resolver,
    );

    for (tab_id, epoch) in [(7, 1), (8, 1)] {
        tx.send(KindResolveRequest {
            tab_id,
            epoch,
            path: path.clone(),
        })
        .expect("send stale kind request");
        let response = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("terminal stale response");
        assert_eq!(response.tab_id, tab_id);
        assert_eq!(response.epoch, epoch);
        assert_eq!(response.kind, None);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    shutdown.store(true, Ordering::Relaxed);
    drop(tx);
    handle.join().expect("join kind worker");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_151_poisoned_epoch_state_fails_closed_without_metadata() {
    let root = test_root("tc-151-kind-poison");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("selected.txt");
    let shutdown = Arc::new(AtomicBool::new(false));
    let latest_epochs = Arc::new(Mutex::new(HashMap::from([(7, 1)])));
    let poison = Arc::clone(&latest_epochs);
    let _ = thread::spawn(move || {
        let _guard = poison.lock().expect("lock epochs");
        panic!("poison epoch state");
    })
    .join();
    let calls = Arc::new(AtomicUsize::new(0));
    let resolver: SharedKindResolver = {
        let calls = Arc::clone(&calls);
        Arc::new(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            Some(EntryKind::file())
        })
    };
    let (tx, rx, handle) =
        spawn_kind_resolver_worker_with(Arc::clone(&shutdown), latest_epochs, resolver);
    tx.send(KindResolveRequest {
        tab_id: 7,
        epoch: 1,
        path,
    })
    .expect("send poisoned-state request");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1))
            .expect("terminal poisoned-state response")
            .kind,
        None
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    shutdown.store(true, Ordering::Relaxed);
    drop(tx);
    handle.join().expect("join kind worker");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_151_reset_publishes_and_tab_cleanup_removes_latest_kind_epoch() {
    let root = test_root("tc-151-kind-epoch-publication");
    fs::create_dir_all(&root).expect("create root");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let tab_id = app.current_tab_id().expect("tab id");

    app.reset_kind_resolution_state();

    let epoch = app.shell.indexing.kind_resolution_epoch;
    assert_eq!(
        app.shell
            .indexing
            .latest_kind_epochs
            .lock()
            .expect("lock kind epochs")
            .get(&tab_id)
            .copied(),
        Some(epoch)
    );
    app.shell.indexing.clear_for_tab(tab_id);
    assert!(!app
        .shell
        .indexing
        .latest_kind_epochs
        .lock()
        .expect("lock kind epochs")
        .contains_key(&tab_id));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unknown_kind_entries_remain_visible_when_both_filters_enabled() {
    let root = test_root("unknown-kind-visible");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("unknown");
    fs::write(&path, "x").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(path.clone())]);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.apply_entry_filters(true);

    assert_eq!(app.shell.runtime.entries.as_ref(), &vec![path]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unknown_kind_entries_do_not_queue_resolution_when_both_filters_enabled() {
    let root = test_root("unknown-kind-no-queue");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("unknown");
    fs::write(&path, "x").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(path.clone())]);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.shell.ui.show_preview = false;
    app.shell.indexing.build.pending_kind_paths.clear();
    app.shell.indexing.build.pending_kind_paths_set.clear();
    app.shell.indexing.build.in_flight_kind_paths.clear();

    app.apply_entry_filters(true);

    assert!(!app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|p| *p == path));
    assert!(!app
        .shell
        .indexing
        .build
        .in_flight_kind_paths
        .contains(&path));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn active_kind_queue_walks_entries_without_duplicate_requests() {
    let root = test_root("active-kind-queue-no-duplicates");
    fs::create_dir_all(&root).expect("create dir");
    let known = root.join("known.txt");
    let queued = root.join("queued.lnk");
    let pending = root.join("pending.lnk");
    let inflight = root.join("inflight.lnk");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.shell.indexing.in_progress = true;
    app.shell.indexing.build.index.entries = vec![
        file_entry(known.clone()),
        unknown_entry(queued.clone()),
        unknown_entry(pending.clone()),
        unknown_entry(inflight.clone()),
    ];
    app.shell
        .indexing
        .build
        .pending_kind_paths_set
        .insert(pending.clone());
    app.shell
        .indexing
        .build
        .pending_kind_paths
        .push_back(pending.clone());
    app.shell
        .indexing
        .build
        .in_flight_kind_paths
        .insert(inflight.clone());

    app.queue_unknown_kind_paths_for_active_entries();

    let queued_count = app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .filter(|path| **path == queued)
        .count();
    let pending_count = app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .filter(|path| **path == pending)
        .count();
    assert_eq!(queued_count, 1);
    assert_eq!(pending_count, 1);
    assert!(!app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|path| *path == known));
    assert!(!app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|path| *path == inflight));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn walker_unknown_kind_batch_still_finishes_and_keeps_entries_visible() {
    let root = test_root("walker-unknown-kind-finish-visible");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("app.lnk");
    fs::write(&path, "shortcut").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = rx;
    let req_id = app
        .shell
        .indexing
        .pending_request_id
        .expect("pending request");
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;

    tx.send(IndexResponse::Batch {
        request_id: req_id,
        entries: vec![IndexEntry {
            path: path.clone(),
            kind: EntryKind::file(),
            kind_known: false,
        }],
    })
    .expect("send index batch");
    tx.send(IndexResponse::Finished {
        request_id: req_id,
        source: IndexSource::Walker,
    })
    .expect("send index finished");

    app.poll_index_response();
    app.pump_kind_resolution_requests();

    assert!(!app.shell.indexing.in_progress);
    assert_eq!(app.shell.runtime.entries.as_ref(), &vec![path.clone()]);
    assert_eq!(app.shell.runtime.all_entries.as_ref(), &vec![path.clone()]);
    assert!(app.find_entry_kind(&path).is_none());
    assert!(app.shell.indexing.kind_resolution_in_progress);
    assert!(app
        .shell
        .indexing
        .build
        .in_flight_kind_paths
        .contains(&path));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn walker_finished_queues_unknown_kind_resolution_for_visible_results_only_regression() {
    let root = test_root("walker-finished-queues-visible-results-only-regression");
    fs::create_dir_all(&root).expect("create dir");
    let first = root.join("app.lnk");
    let second = root.join("bg.lnk");
    fs::write(&first, "shortcut").expect("write first file");
    fs::write(&second, "shortcut").expect("write second file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.limit = 1;
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    let (kind_tx, kind_rx) = bounded_request_channel::<KindResolveRequest>(256);
    app.shell.indexing.rx = rx;
    app.shell.worker_bus.kind.tx = kind_tx;
    let req_id = app
        .shell
        .indexing
        .pending_request_id
        .expect("pending request");
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;

    tx.send(IndexResponse::Batch {
        request_id: req_id,
        entries: vec![
            IndexEntry {
                path: first.clone(),
                kind: EntryKind::file(),
                kind_known: false,
            },
            IndexEntry {
                path: second.clone(),
                kind: EntryKind::file(),
                kind_known: false,
            },
        ],
    })
    .expect("send index batch");
    tx.send(IndexResponse::Finished {
        request_id: req_id,
        source: IndexSource::Walker,
    })
    .expect("send index finished");

    app.poll_index_response();
    app.pump_kind_resolution_requests();

    let req = kind_rx
        .try_recv()
        .expect("visible kind resolve request should be queued");
    assert_eq!(req.path, first.clone());
    assert!(kind_rx.try_recv().is_err());
    assert!(app.shell.indexing.kind_resolution_in_progress);
    assert!(app
        .shell
        .indexing
        .build
        .in_flight_kind_paths
        .contains(&first));
    assert!(!app
        .shell
        .indexing
        .build
        .in_flight_kind_paths
        .contains(&second));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unknown_kind_entries_are_hidden_when_single_filter_enabled() {
    let root = test_root("unknown-kind-hidden");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("unknown");
    fs::write(&path, "x").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![unknown_entry(path)]);
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.apply_entry_filters(true);

    assert!(app.shell.runtime.entries.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unknown_kind_entries_queue_resolution_when_single_filter_enabled() {
    let root = test_root("unknown-kind-queue");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("unknown");
    fs::write(&path, "x").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(path.clone())]);
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.apply_entry_filters(true);

    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|p| *p == path));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn walker_unknown_kind_batch_queues_resolution_when_single_filter_enabled() {
    let root = test_root("walker-unknown-kind-queue");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("app.lnk");
    fs::write(&path, "shortcut").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = mpsc::channel::<IndexResponse>();
    app.shell.indexing.rx = rx;
    let req_id = app
        .shell
        .indexing
        .pending_request_id
        .expect("pending request");
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;

    tx.send(IndexResponse::Batch {
        request_id: req_id,
        entries: vec![IndexEntry {
            path: path.clone(),
            kind: EntryKind::file(),
            kind_known: false,
        }],
    })
    .expect("send index batch");

    app.poll_index_response();

    assert!(app.shell.runtime.entries.is_empty());
    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|p| *p == path));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn kind_response_updates_filters_when_single_filter_is_enabled() {
    let root = test_root("kind-response-refreshes-filters");
    fs::create_dir_all(root.join("dir")).expect("create dir");
    let dir = root.join("dir");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(dir.clone())]);
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.apply_entry_filters(true);
    assert!(app.shell.runtime.entries.is_empty());

    let (tx, rx) = mpsc::channel::<KindResolveResponse>();
    app.shell.worker_bus.kind.rx = rx;
    app.shell
        .indexing
        .build
        .in_flight_kind_paths
        .insert(dir.clone());
    tx.send(KindResolveResponse {
        tab_id: app.current_tab_id().unwrap_or_default(),
        epoch: app.shell.indexing.kind_resolution_epoch,
        path: dir.clone(),
        kind: Some(EntryKind::dir()),
    })
    .expect("send kind response");

    app.poll_kind_response();

    assert_eq!(app.find_entry_kind(&dir), Some(EntryKind::dir()));
    assert_eq!(app.shell.runtime.entries.as_ref(), &vec![dir]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn kind_response_batch_updates_multiple_entries_in_one_poll() {
    let root = test_root("kind-response-batch-updates");
    let left = root.join("left");
    let right = root.join("right");
    fs::create_dir_all(&left).expect("create left dir");
    fs::create_dir_all(&right).expect("create right dir");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::new(vec![
        unknown_entry(left.clone()),
        unknown_entry(right.clone()),
    ]);
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    app.apply_entry_filters(true);

    let (tx, rx) = mpsc::channel::<KindResolveResponse>();
    app.shell.worker_bus.kind.rx = rx;
    app.shell
        .indexing
        .build
        .in_flight_kind_paths
        .insert(left.clone());
    app.shell
        .indexing
        .build
        .in_flight_kind_paths
        .insert(right.clone());
    let epoch = app.shell.indexing.kind_resolution_epoch;
    tx.send(KindResolveResponse {
        tab_id: app.current_tab_id().unwrap_or_default(),
        epoch,
        path: left.clone(),
        kind: Some(EntryKind::dir()),
    })
    .expect("send left kind response");
    tx.send(KindResolveResponse {
        tab_id: app.current_tab_id().unwrap_or_default(),
        epoch,
        path: right.clone(),
        kind: Some(EntryKind::dir()),
    })
    .expect("send right kind response");

    app.poll_kind_response();

    assert_eq!(app.find_entry_kind(&left), Some(EntryKind::dir()));
    assert_eq!(app.find_entry_kind(&right), Some(EntryKind::dir()));
    assert_eq!(
        app.shell.runtime.entries.as_ref(),
        &vec![left.clone(), right.clone()]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn inactive_tab_kind_response_is_retained_until_tab_activation() {
    let root = test_root("inactive-tab-kind-response-retained");
    fs::create_dir_all(&root).expect("create dir");
    let link = root.join("tail.lnk");
    fs::write(&link, "shortcut").expect("write shortcut");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    let inactive_tab_id = app.shell.tabs.get(0).expect("inactive tab").id;
    let epoch = 23;
    {
        let tab = app.shell.tabs.get_mut(0).expect("inactive tab");
        tab.index_state.build.index.source = IndexSource::Walker;
        tab.result_state.committed.all_entries = Arc::new(vec![unknown_entry(link.clone())]);
        tab.result_state.committed.entries = Arc::clone(&tab.result_state.committed.all_entries);
        tab.index_state.kind_resolution_epoch = epoch;
        tab.index_state
            .build
            .in_flight_kind_paths
            .insert(link.clone());
        tab.index_state.kind_resolution_in_progress = true;
        tab.result_state.committed.results = vec![(link.clone(), 0.0)];
    }

    let (tx, rx) = mpsc::channel::<KindResolveResponse>();
    app.shell.worker_bus.kind.rx = rx;
    tx.send(KindResolveResponse {
        tab_id: inactive_tab_id,
        epoch,
        path: link.clone(),
        kind: Some(EntryKind::link(false)),
    })
    .expect("send inactive tab kind response");

    app.poll_kind_response();

    let inactive_tab = app.shell.tabs.get(0).expect("inactive tab");
    assert!(!inactive_tab
        .index_state
        .build
        .in_flight_kind_paths
        .contains(&link));
    assert_eq!(
        inactive_tab.index_state.build.resolved_kind_updates,
        vec![(link.clone(), EntryKind::link(false))]
    );
    assert_eq!(
        inactive_tab.index_state.build.entry_kind_cache.get(&link),
        Some(EntryKind::link(false))
    );

    app.switch_to_tab_index(0);
    assert_eq!(app.find_entry_kind(&link), Some(EntryKind::link(false)));
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn kind_resolver_marks_symlink_as_link() {
    use std::os::unix::fs::symlink;

    let root = test_root("kind-resolver-symlink-link");
    fs::create_dir_all(&root).expect("create dir");
    let target = root.join("target.txt");
    let link = root.join("target-link.txt");
    fs::write(&target, "hello").expect("write target");
    symlink(&target, &link).expect("create symlink");

    let shutdown = Arc::new(AtomicBool::new(false));
    let latest_epochs = Arc::new(Mutex::new(HashMap::from([(1, 7)])));
    let (tx, rx, handle) =
        spawn_kind_resolver_worker(Default::default(), Arc::clone(&shutdown), latest_epochs);
    tx.send(KindResolveRequest {
        tab_id: 1,
        epoch: 7,
        path: link.clone(),
    })
    .expect("send kind resolve request");
    drop(tx);

    let response = rx
        .recv_timeout(Duration::from_secs(1))
        .expect("kind response");
    shutdown.store(true, Ordering::Relaxed);
    handle.join().expect("join kind resolver");

    assert_eq!(response.epoch, 7);
    assert_eq!(response.path, link);
    assert_eq!(response.kind, Some(EntryKind::link(false)));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn request_preview_queues_on_demand_kind_resolution_when_kind_unknown() {
    let root = test_root("preview-on-demand-kind");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("unknown.txt");
    fs::write(&path, "hello").expect("write file");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<KindResolveRequest>(256);
    app.shell.worker_bus.kind.tx = tx;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;

    app.request_preview_for_current();

    let req = rx.try_recv().expect("kind resolve request should be sent");
    assert_eq!(req.path, path);
    assert_eq!(req.epoch, app.shell.indexing.kind_resolution_epoch);
    assert_eq!(app.shell.runtime.preview, "Resolving entry type...");
    assert!(app.shell.worker_bus.preview.pending_request_id.is_none());
    assert!(!app.shell.worker_bus.preview.in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn request_preview_does_not_requeue_terminal_other_kind() {
    let root = test_root("preview-terminal-other-kind");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("socket");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<KindResolveRequest>(256);
    app.shell.worker_bus.kind.tx = tx;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&path, EntryKind::other());

    app.request_preview_for_current();

    assert!(rx.try_recv().is_err());
    assert_eq!(app.shell.runtime.preview, "<preview unavailable>");
    assert!(!app.shell.indexing.kind_resolution_in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn poll_kind_response_does_not_clone_arc_shared_entries_regression() {
    let root = test_root("kind-response-no-arc-clone-regression");
    let left = root.join("left");
    fs::create_dir_all(&left).expect("create left dir");

    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.committed_for_test_mut().all_entries =
        Arc::new(vec![unknown_entry(left.clone())]);
    app.shell.runtime.committed_for_test_mut().entries = Arc::clone(&app.shell.runtime.all_entries);

    // Simulate search worker holding a clone of the Arc, making strong_count > 1
    let worker_entries = Arc::clone(&app.shell.runtime.all_entries);
    assert!(Arc::strong_count(&app.shell.runtime.all_entries) > 1);

    let ptr_before = app.shell.runtime.all_entries.as_ptr();

    let (tx, rx) = mpsc::channel::<KindResolveResponse>();
    app.shell.worker_bus.kind.rx = rx;
    app.shell
        .indexing
        .build
        .in_flight_kind_paths
        .insert(left.clone());
    tx.send(KindResolveResponse {
        tab_id: app.current_tab_id().unwrap_or_default(),
        epoch: app.shell.indexing.kind_resolution_epoch,
        path: left.clone(),
        kind: Some(EntryKind::dir()),
    })
    .expect("send left kind response");

    app.poll_kind_response();

    let ptr_after = app.shell.runtime.all_entries.as_ptr();
    assert_eq!(
        ptr_before, ptr_after,
        "Arc<Vec> should not be reallocated/cloned during kind metadata updates. Arc cloning causes severe UI freezes (v0.16.0 regression)."
    );
    assert_eq!(app.find_entry_kind(&left), Some(EntryKind::dir()));

    // Keep it alive until the check passes
    drop(worker_entries);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn tc_237_cached_filters_coalesce_and_search_the_last_snapshot() {
    let scope = test_settings_scope("saved-filter");
    let root = test_root("saved-filter");
    let mut app = scope.app(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.runtime.use_filelist = true;
    app.shell.ui.ignore_list_enabled = false;
    app.shell.runtime.query_state.query = "needle".into();
    let mut entries = Vec::new();
    for i in 0..100_000 {
        let code = (i % 6) as u8;
        let path = root.join(format!("needle-{code}-{i}"));
        let kind = EntryKind::filelist_hint(code);
        if let Some(k) = kind {
            app.shell
                .indexing
                .build
                .entry_kind_cache
                .hints
                .observe(&path, i, k);
        }
        entries.push(crate::app::Entry::new(path, kind));
    }
    let all = Arc::new(entries);
    app.shell
        .runtime
        .install_entry_snapshots(all.clone(), all.clone());
    app.shell
        .runtime
        .set_cached_filelist_filters(app.shell.indexing.build.entry_kind_cache.hints.can_filter());
    assert!(app.cached_filelist_filters_available());
    let epoch = app.shell.indexing.next_request_id;
    let deadline = Instant::now() + Duration::from_secs(10);
    let toggle = |app: &mut FlistWalkerApp, files, dirs| {
        app.shell.runtime.include_files = files;
        app.shell.runtime.include_dirs = dirs;
        app.maybe_reindex_from_filter_toggles(false, true, true, false);
    };
    toggle(&mut app, true, false);
    // The first poll may already have a complete worker result.
    assert!(app.active_entry_filter_pending());
    app.poll_active_entry_filter();
    assert!(app.active_entry_filter_pending() || app.shell.runtime.entries.len() == 33_333);
    for (files, dirs, n) in [
        (false, true, 33_333),
        (true, false, 33_333),
        (true, true, 100_000),
    ] {
        let start = Instant::now();
        toggle(&mut app, files, dirs);
        let mut longest = start.elapsed();
        while app.active_entry_filter_pending() {
            assert!(Instant::now() < deadline);
            let at = Instant::now();
            app.poll_active_entry_filter();
            longest = longest.max(at.elapsed());
            thread::yield_now();
        }
        let prepared = start.elapsed();
        while app.shell.search.in_progress() {
            assert!(Instant::now() < deadline);
            app.poll_search_response();
            thread::yield_now();
        }
        eprintln!("100k snapshot files={files} dirs={dirs} prepared={prepared:?} longest_poll={longest:?} results={:?}",start.elapsed());
        assert_eq!(app.shell.indexing.next_request_id, epoch);
        assert!(Arc::ptr_eq(&all, &app.shell.runtime.all_entries));
        assert_eq!(app.shell.runtime.total_match_count, n);
        assert!(app.shell.indexing.build.pending_kind_paths.is_empty());
        assert!(app
            .shell
            .runtime
            .entries
            .iter()
            .all(|entry| entry.matches_filelist_filter(files, dirs)));
    }
}

#[test]
fn tc_237_creation_scan_cannot_refilter_saved_links() {
    let scope = test_settings_scope("kind-create-cancel");
    let root = test_root("kind-create-cancel");
    let mut app = scope.app(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    let (tx, rx) = bounded_request_channel(2);
    app.shell.indexing.tx = tx;
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.runtime.use_filelist = true;
    app.shell.runtime.include_files = false;
    app.shell.runtime.include_dirs = true;
    let path = root.join("link");
    let all = Arc::new(vec![crate::app::Entry::new(
        path.clone(),
        EntryKind::filelist_hint(5),
    )]);
    app.shell
        .runtime
        .install_entry_snapshots(all.clone(), all.clone());
    app.shell.runtime.set_cached_filelist_filters(true);
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    let req = rx.try_recv().unwrap();
    assert!(req.include_files && req.include_dirs && req.complete_walker_snapshot);
    app.queue_index_batch(
        req.request_id,
        vec![
            IndexEntry {
                path: root.join("file"),
                kind: EntryKind::file(),
                kind_known: true,
            },
            IndexEntry {
                path: path.clone(),
                kind: EntryKind::link_unknown(),
                kind_known: false,
            },
        ],
    );
    assert!(app.drain_queued_index_entries(req.request_id, 2));
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.kind.rx = rx;
    tx.send(KindResolveResponse {
        tab_id: app.current_tab_id().unwrap(),
        epoch: app.shell.indexing.kind_resolution_epoch,
        path: path.clone(),
        kind: Some(EntryKind::link(false)),
    })
    .unwrap();
    app.poll_kind_response();
    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::link(false)));
    assert!(!app.active_entry_filter_pending());
    assert_eq!(*app.shell.runtime.entries, *all);
    assert!(app.shell.indexing.build.pending_kind_paths.is_empty());
    assert!(app
        .shell
        .indexing
        .build
        .incremental_filtered_entries
        .is_empty());
    app.cancel_create_filelist();
    assert!(app.cached_filelist_filters_available());
    assert_eq!(*app.shell.runtime.entries, *all);
}

#[test]
fn tc_229_hiding_a_filelist_keeps_live_filter_work() {
    let scope = test_settings_scope("filelist-live-filter");
    let root = test_root("filelist-live-filter");
    let mut app = scope.app(root.clone(), 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.indexing.build.entry_kind_cache.hints.has_resolved = true;
    app.shell.runtime.set_cached_filelist_filters(false);
    app.shell.runtime.include_dirs = false;
    assert!(app.kind_resolution_needed_for_filters());
    let path = root.join("link");
    app.queue_kind_resolution(path.clone());
    app.switch_to_tab_index(0);
    let hidden = &app.shell.tabs.get(1).unwrap().index_state.build;
    assert_eq!(hidden.pending_kind_paths.front(), Some(&path));
    assert!(hidden.pending_kind_paths_set.contains(&path));
}

#[test]
fn tc_229_inherited_filelist_limits_display_checks_and_prioritizes_preview() {
    let scope = test_settings_scope("filelist-inherited-rows");
    let root = test_root("filelist-inherited-rows");
    let mut app = scope.app(root.clone(), 1_000, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell
        .indexing
        .set_lifecycle_for_test(TabResourceLifecycle::Ready);
    app.shell
        .indexing
        .set_committed_snapshot_present_for_test(true);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    let entries = Arc::new(
        (0..1_000)
            .map(|n| unknown_entry(root.join(n.to_string())))
            .collect(),
    );
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&entries), entries);
    app.shell.ui.show_preview = true;
    let (tx, rx) = bounded_request_channel(1);
    tx.send(KindResolveRequest {
        tab_id: app.current_tab_id().unwrap(),
        epoch: 1,
        path: root.join("busy"),
    })
    .unwrap();
    app.shell.worker_bus.kind.tx = tx;

    app.create_new_tab();
    assert_eq!(app.shell.runtime.results.len(), 1_000);
    assert_eq!(app.shell.indexing.build.pending_kind_paths.len(), 512);
    app.shell.runtime.committed_for_test_mut().current_row = Some(999);
    app.request_preview_for_current();
    let build = &app.shell.indexing.build;
    assert_eq!(build.pending_kind_paths.front(), Some(&root.join("999")));
    assert_eq!(build.pending_kind_paths.len(), 512);
    assert_eq!(build.pending_kind_paths_set.len(), 512);

    app.switch_to_tab_index(0);
    let inactive = &app.shell.tabs.get(1).unwrap().index_state;
    assert!(inactive.build.pending_kind_paths.is_empty());
    assert!(inactive.build.pending_kind_paths_set.is_empty());
    assert!(!inactive.kind_resolution_in_progress);
    assert_eq!(rx.try_recv().unwrap().path, root.join("busy"));
    app.switch_to_tab_index(1);
    assert_eq!(rx.try_recv().unwrap().path, root.join("999"));
}

#[test]
fn tc_221_unknown_file_reaches_preview_worker_without_gui_round_trip() {
    let root = test_root("kind-preview-direct");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("file.txt");
    fs::write(&path, "sample\n".repeat(601)).unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    assert_eq!(app.shell.runtime.preview, "Resolving entry type...");
    // Do not poll the kind receiver until the first page is already built.
    let reply = app
        .shell
        .worker_bus
        .preview
        .rx
        .recv_timeout(Duration::from_secs(2))
        .expect("kind resolution must start the selected preview before the next frame");
    assert_eq!(reply.path, path);
    assert_eq!(reply.document.as_ref().unwrap().line_count(), 100);
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.preview.rx = rx;
    tx.send(reply).unwrap();
    app.poll_preview_response();
    app.poll_kind_response();
    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::file()));
    assert_eq!(app.paged_preview_for_current().unwrap().line_count(), 100);
    assert!(!app.shell.worker_bus.preview.in_progress);
    assert!(app
        .shell
        .worker_bus
        .preview
        .worker_inflight_request_id
        .is_none());
    assert!(app.shell.worker_bus.preview.latest_request.is_none());
    assert!(!app.shell.indexing.kind_resolution_in_progress);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_221_unknown_file_late_page_releases_slot_for_latest_selection() {
    let root = test_root("kind-preview-superseded");
    fs::create_dir_all(&root).unwrap();
    let first = root.join("first.txt");
    let latest = root.join("latest.txt");
    fs::write(&first, "first\n").unwrap();
    fs::write(&latest, "latest\n").unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = true;
    app.shell.runtime.committed_for_test_mut().results =
        vec![(first.clone(), 0.0), (latest.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    let stale = app
        .shell
        .worker_bus
        .preview
        .rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    assert_eq!(stale.path, first);
    let (request_tx, requests) = mpsc::channel();
    let (responses, response_rx) = mpsc::channel();
    app.shell.worker_bus.preview.tx = request_tx;
    app.shell.worker_bus.preview.rx = response_rx;

    app.set_entry_kind(&latest, EntryKind::file());
    app.shell.runtime.committed_for_test_mut().current_row = Some(1);
    app.request_preview_for_current();
    let id = app.shell.worker_bus.preview.pending_request_id.unwrap();
    assert_ne!(id, stale.request_id);
    assert!(requests.try_recv().is_err());
    responses.send(stale).unwrap();
    app.poll_routed_worker_responses();
    assert!(app.paged_preview_for_current().is_none());
    let sent = requests.try_recv().unwrap();
    assert_eq!(sent.path, latest);
    assert_eq!(sent.request_id, id);
    assert!(requests.try_recv().is_err());
    assert_eq!(app.shell.worker_bus.preview.pending_request_id, Some(id));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_221_unknown_file_epoch_reset_revokes_unclaimed_preview() {
    let root = test_root("kind-preview-epoch");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    let (tx, requests) = bounded_request_channel(1);
    app.shell.worker_bus.kind.tx = tx;
    app.shell.ui.show_preview = true;
    let path = root.join("pending.txt");
    app.shell.runtime.committed_for_test_mut().results = vec![(path.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    assert_eq!(requests.try_recv().unwrap().path, path);
    assert!(app.shell.worker_bus.preview.offer.is_some());
    app.reset_kind_resolution_state();
    assert!(app.shell.worker_bus.preview.offer.is_none());
    assert!(app
        .shell
        .worker_bus
        .preview
        .worker_inflight_request_id
        .is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_221_unknown_file_kind_disconnect_releases_preview_before_next_selection() {
    let root = test_root("kind-preview-disconnect");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    let (tx, requests) = bounded_request_channel(1);
    let (replies, rx) = mpsc::channel();
    app.shell.worker_bus.kind.tx = tx;
    app.shell.worker_bus.kind.rx = rx;
    let (preview_tx, previews) = mpsc::channel();
    app.shell.worker_bus.preview.tx = preview_tx;
    app.shell.ui.show_preview = true;
    let path = root.join("pending.txt");
    let next = root.join("known.txt");
    app.shell.runtime.committed_for_test_mut().results =
        vec![(path.clone(), 0.0), (next.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.request_preview_for_current();
    assert_eq!(requests.try_recv().unwrap().path, path);
    drop(replies);
    app.poll_kind_response();
    assert!(!app.shell.indexing.kind_resolution_in_progress);
    assert!(app.shell.worker_bus.preview.offer.is_none());
    assert!(app
        .shell
        .worker_bus
        .preview
        .worker_inflight_request_id
        .is_none());
    assert_eq!(app.shell.runtime.preview, "<preview unavailable>");
    app.set_entry_kind(&next, EntryKind::file());
    app.shell.runtime.committed_for_test_mut().current_row = Some(1);
    app.request_preview_for_current();
    assert_eq!(previews.try_recv().unwrap().path, next);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn tc_237_inherited_filter_uses_pending_kind_selection() {
    let scope = test_settings_scope("pending-kind-new-tab");
    let root = test_root("pending-kind-new-tab");
    let mut app = scope.app(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell
        .indexing
        .apply_resource_transition(crate::app::tab_state::TabResourceTransition::Success);
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.runtime.use_filelist = true;
    app.shell.ui.ignore_list_enabled = false;
    let mut rows =
        vec![crate::app::Entry::new(root.join("directory"), EntryKind::filelist_hint(2)); 99_999];
    rows.push(crate::app::Entry::new(
        root.join("tail.txt"),
        EntryKind::filelist_hint(1),
    ));
    let all = Arc::new(rows);
    app.shell
        .runtime
        .install_entry_snapshots(Arc::clone(&all), all);
    app.shell.runtime.set_cached_filelist_filters(true);
    app.shell.runtime.include_dirs = false;
    app.maybe_reindex_from_filter_toggles(false, false, true, false);
    assert!(app.active_entry_filter_pending());
    let first = app.current_tab_id();
    app.create_new_tab();
    assert_ne!(app.current_tab_id(), first);
    assert!(!app.shell.runtime.include_dirs);
    let start = Instant::now();
    while app.active_entry_filter_pending() {
        app.poll_active_entry_filter();
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.entries.len(), 1);
    assert_eq!(app.shell.runtime.entries[0].path, root.join("tail.txt"));
}

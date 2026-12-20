use super::*;

fn indexed_filelist_app(name: &str) -> (FlistWalkerApp, PathBuf) {
    indexed_filelist_app_with_rows(name, "alpha.txt\n")
}

fn indexed_filelist_app_with_rows(name: &str, rows: &str) -> (FlistWalkerApp, PathBuf) {
    let root = test_root(name);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("FileList.txt"), rows).unwrap();
    fs::write(root.join("alpha.txt"), "alpha\n").unwrap();
    let scope = test_settings_scope(name);
    let mut app = scope.app(root.clone(), 50, String::new());
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.in_progress || app.shell.indexing.pending_finish.is_some() {
        app.poll_index_response();
        app.poll_search_response();
        assert!(Instant::now() < deadline, "index did not settle");
        thread::yield_now();
    }
    (app, root)
}

#[test]
fn freshness_display_is_acquired_snapshot_bound() {
    let (mut app, root) = indexed_filelist_app("freshness-source");
    assert!(
        app.source_text().contains("Loaded"),
        "{}",
        app.source_text()
    );
    let old_source = app.source_text();
    app.shell.runtime.use_filelist = false;
    app.request_index_refresh();
    // A new request must not relabel the last committed snapshot as Walker.
    assert!(app.source_text().contains("FileList"));
    assert!(app.source_text().contains("Refreshing"));
    assert!(old_source.contains("FileList"));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn freshness_new_session_starts_without_acquisition_time() {
    let scope = test_settings_scope("freshness-not-loaded");
    let mut app = scope.app(test_root("freshness-missing"), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    assert!(
        app.source_text().contains("Not loaded"),
        "{}",
        app.source_text()
    );
}

#[test]
fn freshness_initial_indexing_reports_pending_and_started_source_until_commit() {
    for source in [
        IndexSource::Walker,
        IndexSource::FileList(PathBuf::from("fixture/FileList.txt")),
        IndexSource::FileList(PathBuf::from("fixture/filelist.txt")),
    ] {
        let scope = test_settings_scope("freshness-initial-indexing");
        let mut app = scope.app(test_root("freshness-initial-indexing"), 50, String::new());
        reset_index_request_state_for_test(&mut app);
        let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
        app.shell.indexing.tx = tx;
        app.request_index_refresh();
        let request = rx.try_recv().expect("initial request");
        assert_eq!(app.source_text(), "Source: Detecting... · Indexing...");
        assert!(app.shell.runtime.freshness.is_none());

        let mailbox = app
            .shell
            .indexing
            .response_mailboxes
            .lock()
            .unwrap()
            .get(&request.request_id)
            .cloned()
            .expect("request mailbox");
        mailbox
            .try_publish(IndexResponse::Started {
                request_id: request.request_id,
                source: source.clone(),
            })
            .unwrap();
        app.poll_index_response();
        let expected = match &source {
            IndexSource::Walker => "Source: Walker · Indexing...".to_string(),
            IndexSource::FileList(path) => format!(
                "Source: FileList ({}) · Indexing...",
                path.file_name().unwrap().to_string_lossy()
            ),
            IndexSource::None => unreachable!(),
        };
        assert_eq!(app.source_text(), expected);
        assert!(
            app.shell.runtime.freshness.is_none(),
            "Started is not a successful acquisition"
        );

        // Receiving Finished does not commit the snapshot until finalization settles.
        app.shell.indexing.in_progress = false;
        app.shell.indexing.pending_finish = Some(PendingActiveIndexFinish {
            request_id: request.request_id,
            source,
        });
        assert_eq!(app.source_text(), expected);
        assert!(app.shell.runtime.freshness.is_none());
    }
}

use crate::app::freshness::worker::FreshnessMonitor;
use crate::app::freshness::{observe_file, FileListChange, FileObservation, SnapshotFreshness};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};

fn monitor_fixture(name: &str) -> (PathBuf, SnapshotFreshness) {
    let root = test_root(name);
    fs::create_dir_all(&root).unwrap();
    let path = root.join("FileList.txt");
    fs::write(&path, "alpha.txt\n").unwrap();
    let observation = observe_file(&path);
    let mut snapshot = SnapshotFreshness::acquired(
        17,
        root.clone(),
        IndexSource::FileList(path),
        observation.clone(),
        observation,
    );
    snapshot.last_checked_at = Instant::now() - Duration::from_secs(6);
    (root, snapshot)
}

fn settle_monitor(
    monitor: &mut FreshnessMonitor,
    snapshot: &mut SnapshotFreshness,
    tab_id: u64,
    root: &Path,
    now: Instant,
) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while monitor.in_progress() {
        monitor.tick(Some(snapshot), Some(tab_id), root, true, true, now);
        assert!(Instant::now() < deadline, "monitor did not settle");
        thread::yield_now();
    }
}

#[test]
fn freshness_monitor_checks_only_enabled_foreground_filelist_after_five_seconds() {
    let (root, mut snapshot) = monitor_fixture("freshness-monitor-schedule");
    let (mut monitor, handle) = FreshnessMonitor::new(Arc::new(AtomicBool::new(false)));
    let now = Instant::now();
    monitor.tick(Some(&mut snapshot), Some(1), &root, false, true, now);
    assert!(!monitor.in_progress());
    monitor.tick(Some(&mut snapshot), Some(1), &root, true, false, now);
    assert!(!monitor.in_progress());
    snapshot.source = IndexSource::Walker;
    monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
    assert!(!monitor.in_progress());
    snapshot.source = IndexSource::None;
    monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
    assert!(!monitor.in_progress());
    snapshot.source = IndexSource::FileList(root.join("FileList.txt"));
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root.join("other"),
        true,
        true,
        now,
    );
    assert!(!monitor.in_progress());
    snapshot.last_checked_at = now;
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(4),
    );
    assert!(!monitor.in_progress());
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(5),
    );
    assert!(monitor.in_progress());
    settle_monitor(
        &mut monitor,
        &mut snapshot,
        1,
        &root,
        now + Duration::from_secs(5),
    );
    assert_eq!(snapshot.change, FileListChange::Unchanged);
    monitor.disconnect();
    handle.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn freshness_monitor_latches_deletion_or_replacement_without_changing_acquired_time() {
    for replace in [false, true] {
        let (root, mut snapshot) = monitor_fixture(if replace {
            "freshness-replaced"
        } else {
            "freshness-deleted"
        });
        let path = root.join("FileList.txt");
        let acquired_at = snapshot.acquired_at;
        if replace {
            let replacement = root.join("replacement");
            fs::write(&replacement, "alpha.txt\n").unwrap();
            fs::remove_file(&path).unwrap();
            fs::rename(replacement, &path).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        let (mut monitor, handle) = FreshnessMonitor::new(Arc::new(AtomicBool::new(false)));
        let now = Instant::now();
        monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
        settle_monitor(&mut monitor, &mut snapshot, 1, &root, now);
        assert_eq!(snapshot.change, FileListChange::Changed);
        assert_eq!(snapshot.acquired_at, acquired_at);
        monitor.tick(
            Some(&mut snapshot),
            Some(1),
            &root,
            true,
            true,
            now + Duration::from_secs(10),
        );
        assert!(
            monitor.in_progress(),
            "Keep monitoring settings after the first edit"
        );
        settle_monitor(
            &mut monitor,
            &mut snapshot,
            1,
            &root,
            now + Duration::from_secs(10),
        );
        assert_eq!(snapshot.change, FileListChange::Changed);
        assert_eq!(snapshot.acquired_at, acquired_at);
        monitor.disconnect();
        handle.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn freshness_monitor_unavailable_retries_but_unknown_baseline_cannot_become_unchanged() {
    let (root, mut snapshot) = monitor_fixture("freshness-unavailable-retry");
    let baseline = snapshot.baseline.clone();
    let mut first = true;
    let (mut monitor, handle) =
        FreshnessMonitor::spawn_with(Arc::new(AtomicBool::new(false)), move |_| {
            if std::mem::take(&mut first) {
                FileObservation::Unavailable
            } else {
                baseline.clone()
            }
        });
    let now = Instant::now();
    monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
    settle_monitor(&mut monitor, &mut snapshot, 1, &root, now);
    assert_eq!(snapshot.change, FileListChange::Unavailable);
    assert!(!snapshot.monitor_suspended);
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(5),
    );
    settle_monitor(
        &mut monitor,
        &mut snapshot,
        1,
        &root,
        now + Duration::from_secs(5),
    );
    assert_eq!(snapshot.change, FileListChange::Unchanged);
    snapshot.baseline = FileObservation::Unavailable;
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(10),
    );
    settle_monitor(
        &mut monitor,
        &mut snapshot,
        1,
        &root,
        now + Duration::from_secs(10),
    );
    assert_eq!(snapshot.change, FileListChange::Unavailable);
    monitor.disconnect();
    handle.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn freshness_monitor_rejects_old_tab_root_generation_path_and_inactive_results() {
    for mismatch in [
        "tab",
        "root",
        "generation",
        "path",
        "foreground",
        "disabled",
        "no_snapshot",
    ] {
        let (root, mut snapshot) = monitor_fixture(&format!("freshness-stale-{mismatch}"));
        let (release_tx, release_rx) = mpsc::channel();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (mut monitor, handle) =
            FreshnessMonitor::spawn_with(Arc::new(AtomicBool::new(false)), move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                FileObservation::Missing
            });
        let now = Instant::now();
        monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let tab_id = if mismatch == "tab" { 2 } else { 1 };
        let active_root = if mismatch == "root" {
            root.join("other")
        } else {
            root.clone()
        };
        if mismatch == "generation" {
            snapshot.request_id += 1;
        }
        if mismatch == "path" {
            snapshot.source = IndexSource::FileList(root.join("filelist.txt"));
        }
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while monitor.in_progress() {
            let view = if mismatch == "no_snapshot" {
                None
            } else {
                Some(&mut snapshot)
            };
            monitor.tick(
                view,
                Some(tab_id),
                &active_root,
                mismatch != "disabled",
                mismatch != "foreground",
                now,
            );
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(snapshot.change, FileListChange::Unchanged, "{mismatch}");
        monitor.disconnect();
        handle.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn freshness_monitor_timeout_keeps_physical_slot_busy_and_discards_late_response() {
    let (root, mut snapshot) = monitor_fixture("freshness-monitor-timeout");
    let (release_tx, release_rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (mut monitor, handle) =
        FreshnessMonitor::spawn_with(Arc::new(AtomicBool::new(false)), move |_| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            FileObservation::Missing
        });
    let now = Instant::now();
    monitor.tick(Some(&mut snapshot), Some(1), &root, true, true, now);
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(2),
    );
    assert_eq!(snapshot.change, FileListChange::Unavailable);
    assert!(snapshot.monitor_suspended);
    assert!(
        monitor.in_progress(),
        "logical timeout must not free physical capacity"
    );
    let mut next = snapshot.clone();
    next.request_id += 1;
    next.monitor_suspended = false;
    next.change = FileListChange::Unchanged;
    next.last_checked_at = now - Duration::from_secs(6);
    monitor.tick(
        Some(&mut next),
        Some(2),
        &root,
        true,
        true,
        now + Duration::from_secs(10),
    );
    assert!(
        entered_rx.try_recv().is_err(),
        "no second physical probe may queue"
    );
    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    // Disable new scheduling while draining the late response.
    while monitor.in_progress() {
        monitor.tick(
            Some(&mut snapshot),
            Some(1),
            &root,
            false,
            true,
            now + Duration::from_secs(10),
        );
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(snapshot.change, FileListChange::Unavailable);
    monitor.tick(
        Some(&mut snapshot),
        Some(1),
        &root,
        true,
        true,
        now + Duration::from_secs(20),
    );
    assert!(
        !monitor.in_progress(),
        "timed-out snapshot remains suspended"
    );
    monitor.disconnect();
    handle.join().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn freshness_monitor_ui_tick_does_not_schedule_or_apply_while_index_refreshes() {
    let (mut app, root) = indexed_filelist_app("freshness-refresh-gate");
    app.filelist_auto_check_enabled = true;
    let (release_tx, release_rx) = mpsc::channel();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (monitor, handle) =
        FreshnessMonitor::spawn_with(Arc::new(AtomicBool::new(false)), move |_| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            FileObservation::Missing
        });
    app.freshness_monitor = monitor;
    app.shell
        .runtime
        .snapshot_freshness_mut()
        .unwrap()
        .last_checked_at = Instant::now() - Duration::from_secs(6);
    let acquired_at = app.shell.runtime.freshness.as_ref().unwrap().acquired_at;
    let ctx = egui::Context::default();
    app.shell.indexing.in_progress = true;
    let _ = ctx.run_ui(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| app.tick_freshness(&ctx),
    );
    assert!(!app.freshness_monitor.in_progress());
    assert!(entered_rx.try_recv().is_err());
    app.shell.indexing.in_progress = false;
    let _ = ctx.run_ui(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| app.tick_freshness(&ctx),
    );
    assert!(app.freshness_monitor.in_progress(),
        "eligible UI frame must schedule: focused={}, tab={:?}, root={:?}, pending_finish={}, snapshot={:?}",
        ctx.input(|input| input.focused), app.current_tab_id(), app.shell.runtime.root,
        app.shell.indexing.pending_finish.is_some(), app.shell.runtime.freshness);
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    app.shell.indexing.in_progress = true;
    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.freshness_monitor.in_progress() {
        let _ = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| app.tick_freshness(&ctx),
        );
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        app.shell.runtime.freshness.as_ref().unwrap().change,
        FileListChange::Unchanged
    );
    assert_eq!(
        app.shell.runtime.freshness.as_ref().unwrap().acquired_at,
        acquired_at
    );
    app.shell.indexing.in_progress = false;
    app.freshness_monitor.disconnect();
    handle.join().unwrap();
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_automatic_reload_keeps_search_and_selection_on_committed_rows_until_publish() {
    let (mut app, root) = indexed_filelist_app("auto-live-search");
    let old = Arc::clone(&app.shell.runtime.all_entries);
    let source = IndexSource::FileList(root.join("FileList.txt"));
    let (requests, queued) = bounded_request_channel(2);
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.tx = requests;
    app.shell.indexing.rx = rx;
    app.reload_filelist_in_background();
    let request_id = queued.try_recv().unwrap().request_id;
    let row = |name: &str| IndexEntry {
        path: root.join(name),
        kind: EntryKind::file(),
        kind_known: true,
    };
    tx.send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    tx.send(IndexResponse::Batch {
        request_id,
        entries: vec![row("partial.txt"), row("partial2.txt")],
    })
    .unwrap();
    app.poll_index_response();
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1);
    assert!(app.row_activation_enabled());
    let deadline = Instant::now() + Duration::from_secs(5);
    let search = |app: &mut FlistWalkerApp, query: &str| {
        app.shell.runtime.query_state.query = query.into();
        app.update_results();
        while app.shell.search.in_progress() || app.active_entry_filter_pending() {
            app.poll_active_entry_filter();
            app.poll_search_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    };
    search(&mut app, "alpha");
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    tx.send(IndexResponse::ReplaceAll {
        request_id,
        entries: vec![row("beta.txt")],
    })
    .unwrap();
    app.poll_index_response();
    search(&mut app, "");
    assert!(Arc::ptr_eq(&old, &app.shell.runtime.all_entries));
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    tx.send(IndexResponse::Batch {
        request_id,
        entries: vec![row("alpha.txt")],
    })
    .unwrap();
    tx.send(IndexResponse::Finished { request_id, source })
        .unwrap();
    while app.shell.indexing.pending_request_id.is_some() {
        app.poll_index_response();
        assert!(Instant::now() < deadline);
    }
    assert_eq!(app.shell.runtime.all_entries.len(), 2);
    assert_eq!(app.shell.runtime.results[0].0, root.join("beta.txt"));
    assert_eq!(app.shell.runtime.current_row, Some(1));
    assert!(!app.status_line_text().contains("Reloading FileList"));
    assert!(app.row_activation_enabled());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_automatic_reload_rechecks_filters_and_query_at_publication() {
    let (mut app, root) = indexed_filelist_app("auto-reload-policy");
    let old = Arc::clone(&app.shell.runtime.all_entries);
    app.shell.runtime.set_cached_filelist_filters(true);
    // An earlier Enable FileList finished before the user chose folders only.
    app.shell.indexing.build.enabling_filelist = true;
    app.shell.runtime.include_files = false;
    let (requests, queued) = bounded_request_channel(2);
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.tx = requests;
    app.shell.indexing.rx = rx;
    app.reload_filelist_in_background();
    let request_id = queued.try_recv().unwrap().request_id;
    let source = IndexSource::FileList(root.join("FileList.txt"));
    tx.send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    for batch in 0..8 {
        let entries = (0..1024)
            .map(|i| IndexEntry {
                path: root.join(format!("new-{batch}-{i}")),
                kind: EntryKind::filelist_hint(if i % 2 == 0 { 1 } else { 2 }).unwrap(),
                kind_known: true,
            })
            .collect();
        tx.send(IndexResponse::Batch {
            request_id,
            entries,
        })
        .unwrap();
        app.poll_index_response();
    }
    tx.send(IndexResponse::Finished { request_id, source })
        .unwrap();
    app.poll_index_response();
    assert!(app.shell.indexing.pending_finish.is_some());
    assert!(app.cached_filelist_filters_available());
    assert!(!app.shell.runtime.include_files);
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = false;
    app.maybe_reindex_from_filter_toggles(false, false, true, false);
    assert!(queued.try_recv().is_err());
    app.shell.runtime.query_state.query = "'new-7-102".into();
    app.update_results();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.shell.indexing.pending_request_id.is_some() {
        assert!(Arc::ptr_eq(&old, &app.shell.runtime.all_entries));
        app.poll_active_entry_filter();
        app.poll_index_response();
        assert!(Instant::now() < deadline);
    }
    while app.shell.search.in_progress() || app.active_entry_filter_pending() {
        app.poll_search_response();
        app.poll_active_entry_filter();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.all_entries.len(), 8192);
    assert_eq!(app.shell.runtime.entries.len(), 4096);
    assert!(app
        .shell
        .runtime
        .results
        .iter()
        .any(|(p, _)| p.ends_with("new-7-1022")));
    assert!(!app
        .shell
        .runtime
        .results
        .iter()
        .any(|(p, _)| p.ends_with("new-7-1023")));
    assert!(app.cached_filelist_filters_available());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_automatic_reload_keeps_previous_list_if_removed_or_stopped() {
    for stop in [false, true] {
        let (mut app, root) = indexed_filelist_app("auto-reload-interruption");
        let old = Arc::clone(&app.shell.runtime.all_entries);
        let generation = app.shell.runtime.freshness.as_ref().unwrap().request_id;
        fs::remove_file(root.join("FileList.txt")).unwrap();
        app.reload_filelist_in_background();
        if stop {
            app.stop_current_indexing();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.indexing.pending_request_id.is_some() {
            app.poll_index_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(!app.shell.indexing.build.filelist_reload);
        assert!(Arc::ptr_eq(&old, &app.shell.runtime.all_entries));
        assert_eq!(
            app.shell.runtime.freshness.as_ref().unwrap().request_id,
            generation
        );
        assert!(app.shell.runtime.results[0].0.ends_with("alpha.txt"));
        assert!(app.shell.indexing.background_states.is_empty());
        if !stop {
            assert!(app.source_text().contains("Refresh failed"));
        }
        fs::write(root.join("FileList.txt"), "restored.txt\n").unwrap();
        app.restart_current_index();
        while app.shell.indexing.pending_request_id.is_some() {
            app.poll_index_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(app.shell.runtime.results[0].0.ends_with("restored.txt"));
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn tc_238_automatic_reload_follows_its_tab_across_promotion() {
    let (mut app, root) = indexed_filelist_app("auto-reload-promotion");
    app.create_new_tab();
    app.switch_to_tab_index(0);
    app.shell.indexing.build.enabling_filelist = true;
    app.shell.runtime.include_dirs = false;
    let (requests, queued) = bounded_request_channel(2);
    let (tx, rx) = mpsc::channel();
    app.shell.indexing.tx = requests;
    app.shell.indexing.rx = rx;
    app.reload_filelist_in_background();
    let request_id = queued.try_recv().unwrap().request_id;
    let source = IndexSource::FileList(root.join("FileList.txt"));
    tx.send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    app.switch_to_tab_index(1);
    app.poll_index_response();
    assert!(!app.shell.indexing.build.filelist_reload);
    tx.send(IndexResponse::Batch {
        request_id,
        entries: vec![IndexEntry {
            path: root.join("replacement.txt"),
            kind: EntryKind::file(),
            kind_known: true,
        }],
    })
    .unwrap();
    app.poll_index_response();
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    app.switch_to_tab_index(0);
    app.poll_index_response();
    assert!(app.shell.indexing.build.filelist_reload);
    assert!(!app.shell.runtime.include_dirs);
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    tx.send(IndexResponse::Finished { request_id, source })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.pending_request_id.is_some() {
        app.poll_index_response();
        assert!(Instant::now() < deadline);
    }
    assert_eq!(app.shell.runtime.results[0].0, root.join("replacement.txt"));
    app.switch_to_tab_index(1);
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_automatic_reload_restores_selection_after_metadata_sort() {
    for inactive in [false, true] {
        let (mut app, root) = indexed_filelist_app("auto-reload-sort");
        if inactive {
            app.create_new_tab();
            app.switch_to_tab_index(0);
        }
        app.shell.runtime.query_state.query = "txt".into();
        app.shell.runtime.result_sort_mode = ResultSortMode::SizeAsc;
        app.shell.runtime.result_sort_scope = ResultSortScope::ShownResults;
        fs::write(root.join("other.txt"), "").unwrap();
        fs::write(root.join("FileList.txt"), "other.txt\nalpha.txt\n").unwrap();
        app.reload_filelist_in_background();
        if inactive {
            app.switch_to_tab_index(1);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            app.poll_index_response();
            app.poll_search_response();
            app.poll_sort_response();
            let results = if inactive {
                &app.shell
                    .tabs
                    .get(0)
                    .unwrap()
                    .result_state
                    .committed
                    .results
            } else {
                &app.shell.runtime.results
            };
            if results.len() == 2 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "sort timed out, inactive={inactive}"
            );
            thread::yield_now();
        }
        if inactive {
            assert_eq!(app.shell.runtime.results.len(), 1);
            app.switch_to_tab_index(0);
        }
        assert_eq!(app.shell.runtime.results[1].0, root.join("alpha.txt"));
        assert_eq!(
            app.shell.runtime.current_row,
            Some(1),
            "inactive={inactive}"
        );
        assert!(app.shell.runtime.evicted_selected_path.is_none());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn tc_238_automatic_reload_selection_is_superseded_by_a_new_query() {
    let (mut app, root) = indexed_filelist_app("auto-reload-query");
    app.shell.runtime.query_state.query = "alpha".into();
    fs::write(root.join("FileList.txt"), "a.txt\nalpha.txt\n").unwrap();
    app.reload_filelist_in_background();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.pending_request_id.is_some() {
        app.poll_index_response();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert!(app.shell.search.in_progress());
    assert_eq!(app.shell.runtime.results[0].0, root.join("alpha.txt"));
    app.shell.runtime.query_state.query.clear();
    app.mark_query_edited();
    app.update_results();
    app.poll_search_response();
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert_eq!(app.shell.runtime.results[0].0, root.join("a.txt"));
    assert!(app.shell.runtime.evicted_selected_path.is_none());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tc_238_automatic_reload_honors_navigation_while_results_are_pending() {
    for wait_for_sort in [false, true] {
        let (mut app, root) =
            indexed_filelist_app_with_rows("auto-reload-navigation", "alpha.txt\nbeta.txt\n");
        fs::write(root.join("beta.txt"), "b").unwrap();
        fs::write(root.join("FileList.txt"), "beta.txt\nalpha.txt\n").unwrap();
        app.shell.runtime.query_state.query = "txt".into();
        if wait_for_sort {
            app.shell.runtime.result_sort_mode = ResultSortMode::SizeAsc;
        }
        app.reload_filelist_in_background();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.indexing.pending_request_id.is_some() {
            app.poll_index_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(app.shell.search.in_progress());
        if wait_for_sort {
            while !app.shell.worker_bus.sort.in_progress {
                app.poll_search_response();
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
        }
        assert_eq!(app.shell.runtime.current_row, Some(0));
        app.move_row(1);
        assert_eq!(app.shell.runtime.results[1].0, root.join("beta.txt"));
        while app.shell.search.in_progress() || app.shell.worker_bus.sort.in_progress {
            app.poll_search_response();
            app.poll_sort_response();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let row = app.shell.runtime.current_row.unwrap();
        assert_eq!(app.shell.runtime.results[row].0, root.join("beta.txt"));
        assert!(app.shell.runtime.evicted_selected_path.is_none());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn explicit_changed_filelist_refresh_rereads_root_rules_and_keeps_sort() {
    let (mut app, root) =
        indexed_filelist_app_with_rows("changed-list-rules", "alpha.txt\nbeta.txt\n");
    app.shell.ui.ignore_list_enabled = true;
    app.shell.runtime.result_sort_mode = ResultSortMode::NameAsc;
    fs::write(root.join(".flistwalkerignore"), "beta.txt\n").unwrap();
    fs::write(
        root.join("FileList.txt"),
        "alpha.txt\nbeta.txt\ngamma.txt\n",
    )
    .unwrap();
    app.refresh_changed_filelist();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.pending_request_id.is_some()
        || app.shell.indexing.pending_finish.is_some()
    {
        app.poll_index_response();
        app.poll_search_response();
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(app.shell.runtime.all_entries.len(), 3);
    assert_eq!(
        app.shell
            .runtime
            .entries
            .iter()
            .map(|e| e.path().file_name().unwrap())
            .collect::<Vec<_>>(),
        ["alpha.txt", "gamma.txt"]
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

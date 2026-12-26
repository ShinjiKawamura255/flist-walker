use super::*;

#[test]
fn tc_151_prepared_filelist_assembly_drops_aborted_generation() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-abort");
    drop(job);
    assert!(!mailbox.assembling());
    app.shell.indexing.pending_request_id = Some(req.request_id + 1);
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1024);
}

#[test]
fn tc_151_prepared_filelist_assembly_declines_a_new_policy_without_losing_raw_rows() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-decline");
    app.shell.ui.ignore_list_enabled = false;
    app.poll_index_response();
    assert!(job.stop_requested());
    let (rows, sent) = job.finish(|| true).unwrap().unwrap();
    let rows: Vec<_> = rows.into_rows().collect();
    assert_eq!(sent, 1024);
    assert_eq!(rows.len(), 1027);
    assert_eq!(rows[1024].path, req.root.join("hidden"));
    assert_eq!(app.shell.indexing.build.live_len(), 1024);
    assert!(!mailbox.assembling());
}

#[test]
fn tc_151_prepared_filelist_assembly_stops_on_demotion_and_does_not_publish_to_another_tab() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-demote");
    app.create_new_tab();
    assert_ne!(app.current_tab_id(), Some(req.tab_id));
    assert!(job.stop_requested());
    let (rows, sent) = job.finish(|| true).unwrap().unwrap();
    let rows: Vec<_> = rows.into_rows().collect();
    assert_eq!(sent, 1024);
    assert_eq!(rows[1025].path, req.root.join("needle"));
    assert!(!mailbox.assembling());
    assert_ne!(entries_count_from_status(&app.status_line_text()), 1027);
}

#[test]
fn tc_151_prepared_filelist_assembly_checks_cancellation_and_close_during_handoff() {
    for close in [true, false] {
        let (mut app, req, mailbox, job) = staged_filelist(if close {
            "tc-151-assembly-close"
        } else {
            "tc-151-assembly-stop"
        });
        app.shell
            .indexing
            .superseded_request_ids
            .insert(req.request_id);
        app.shell.runtime.query_state.query = "needle".into();
        assert!(!app.request_assembly_for_search());
        assert!(!job.stop_requested());
        if close {
            mailbox.close();
        }
        assert!(job.finish(|| close).is_err());
        assert!(!mailbox.assembling());
        assert_eq!(app.shell.indexing.build.live_len(), 1024);
    }
}

#[test]
fn tc_151_prepared_filelist_startup_window_arms_the_mailbox_before_dispatch() {
    for pending in [false, true] {
        let mut app = FlistWalkerApp::new(test_root("startup-dispatch"), 50, String::new());
        reset_index_request_state_for_test(&mut app);
        app.pending_window = pending;
        let (tx, rx) = bounded_request_channel::<IndexRequest>(1);
        app.shell.indexing.tx = tx;
        let mailboxes = Arc::clone(&app.shell.indexing.response_mailboxes);
        app.shell.indexing.after_index_send = Some(Box::new(move || {
            let request = rx.try_recv().unwrap();
            let mailbox = mailboxes.lock().unwrap()[&request.request_id].clone();
            assert_eq!(mailbox.awaiting_first_poll(), pending);
            assert!(mailbox.try_recv().is_none());
            assert!(!mailbox.awaiting_first_poll());
        }));
        app.request_index_refresh();
        assert!(app.shell.indexing.after_index_send.is_none());
    }
}

#[test]
fn tc_151_prepared_filelist_startup_window_keeps_completed_arrays_until_the_first_poll() {
    let (mut app, _, mailbox, job) = staged_filelist("pending-native-window");
    // The fixture already polled its first page. Model the same ready
    // arrays before a native window is available.
    app.pending_window = true;
    mailbox.allow_assembly(app.shell.runtime.limit, true);
    let create = app.into_window_creator();
    thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let worker = scope.spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let ready = std::cell::Cell::new(Some(tx));
            job.finish(|| {
                if let Some(tx) = ready.take() {
                    let _ = tx.send(());
                }
                Instant::now() < deadline
            })
        });
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        // Native startup can take longer than the normal exchange timeout.
        thread::sleep(Duration::from_millis(150));
        let mut app = create();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !worker.is_finished() && Instant::now() < deadline {
            app.poll_index_response();
            thread::yield_now();
        }
        if !worker.is_finished() {
            mailbox.close();
        }
        assert!(
            worker.join().unwrap().unwrap().is_none(),
            "startup forced a full replay"
        );
        assert_eq!(app.shell.indexing.build.live_len(), 1027);
        assert_eq!(app.shell.runtime.total_match_count, 1026);
    });
}

#[test]
fn tc_151_prepared_filelist_startup_window_release_restores_normal_replay_and_cancellation() {
    for abandon in [false, true] {
        let (mut app, _, mailbox, job) = staged_filelist("startup-assembly-release");
        app.pending_window = true;
        mailbox.allow_assembly(app.shell.runtime.limit, true);
        let shutdown = app.shell.worker_runtime.as_ref().unwrap().shutdown_token();
        let create = app.into_window_creator();
        if abandon {
            drop(create);
            assert!(job
                .finish(|| !shutdown.load(std::sync::atomic::Ordering::Acquire))
                .is_err());
        } else {
            let app = create();
            assert!(!app.pending_window);
            assert!(mailbox.try_recv().is_none());
            // A consumer that has started polling and then stalls gets
            // the same bounded replay as a later folder change.
            let deadline = Instant::now() + Duration::from_secs(2);
            let (rows, sent) = job.finish(|| Instant::now() < deadline).unwrap().unwrap();
            assert_eq!((rows.into_rows().count(), sent), (1027, 1024));
        }
        assert!(!mailbox.assembling());
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_waits_for_the_reported_prefix_on_replay() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-replay");
    mailbox.decline_assembly();
    let (rows, sent) = job.finish(|| true).unwrap().unwrap();
    let rows: Vec<_> = rows.into_rows().collect();
    assert_eq!(sent, 1024);
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(
        !app.shell.search.in_progress(),
        "replay has not reached the reported rows yet"
    );
    assert!(!app.row_activation_enabled());
    for (index, row) in rows.into_iter().enumerate().skip(sent) {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id: req.request_id,
                entries: vec![IndexEntry {
                    path: row.path.to_path_buf(),
                    kind: row.kind.unwrap(),
                    kind_known: false,
                }],
            })
            .unwrap();
        app.poll_index_response();
        if index < 1026 {
            assert!(!app.shell.search.in_progress());
            assert!(!app.row_activation_enabled());
        }
        assert_eq!(entries_count_from_status(&app.status_line_text()), 1027);
    }
    assert_eq!(app.shell.indexing.last_search_snapshot_len, 1026);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < deadline);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.results[0].0, req.root.join("needle"));
    assert!(app.row_activation_enabled());
}

#[test]
fn tc_151_prepared_filelist_raw_loan_replays_distinct_frames_in_source_order() {
    let (mut app, req, mailbox, mut job, worker) = unfiltered_filelist("tc-151-replay-order");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "sample".into();
    app.update_results();
    let append = |job: &mut Assembly, frame: usize| {
        let mut rows = packed_test_entries(
            (0..1024).map(|row| req.root.join(format!("frame-{frame}-{row:04}"))),
        );
        for (i, row) in rows.iter_mut().enumerate() {
            row.kind = EntryKind::filelist_hint(1 + (i % 2) as u8);
        }
        assert!(job.wait_for_room(rows.len(), || true).unwrap());
        let (batch, rows) = worker.prepare_packed(rows, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
    };
    append(&mut job, 1);
    app.resume_ready_filelist_search();
    let reader = searches.try_recv().unwrap();
    append(&mut job, 2);
    append(&mut job, 3);
    mailbox.decline_assembly();
    let (rows, sent) = job.finish(|| true).unwrap().unwrap();
    assert_eq!(sent, 1024);
    let mut replay = rows.into_rows().skip(sent);
    // The reader still owns the first two unsent frames. The last two
    // are in the separate tail and must follow them exactly once.
    for frame in 0..4 {
        for i in 0..1024 {
            let row = replay.next().expect("missing replay row");
            let (name, code) = if frame == 0 {
                (format!("sample-{i:04}"), 1)
            } else {
                (format!("frame-{frame}-{i:04}"), 1 + (i % 2) as u8)
            };
            assert_eq!(row.path(), req.root.join(name));
            assert_eq!(row.kind, EntryKind::filelist_hint(code));
        }
    }
    assert!(replay.next().is_none());
    assert_eq!(reader.entries.len(), 3072);
}

#[test]
fn tc_151_prepared_filelist_raw_loan_keeps_the_tail_bounded_and_replays_both_parts() {
    const LIMIT: usize = crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES;
    for decline in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = unfiltered_filelist("tc-151-raw-reader");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let reading = searches.try_recv().unwrap();
        let n = reading.entries.len();
        let original = reading.entries.as_ptr();
        assert_eq!(n, 3072);
        if decline {
            // Simulate being descheduled between the capacity check and
            // taking the mailbox lock. The entire tail now fits, even
            // though the earlier observation would have delayed it.
            assert!(job
                .wait_for_room(LIMIT, || {
                    std::thread::sleep(std::time::Duration::from_millis(110));
                    true
                })
                .unwrap());
        }
        for _ in 0..LIMIT / 1024 {
            assert!(job.wait_for_room(1024, || true).unwrap());
            assert!(!append_packed_frame(&mut job, &worker, &req.root));
        }
        assert!(job.wait_for_room(1, || false).is_err());
        app.poll_index_response();
        assert_eq!(
            entries_count_from_status(&app.status_line_text()),
            n + LIMIT
        );
        if decline {
            mailbox.decline_assembly();
            assert!(!job.wait_for_room(1, || true).unwrap());
            let (rows, sent) = job.finish(|| true).unwrap().unwrap();
            assert_eq!(sent, 1024);
            let paths: Vec<_> = rows.into_rows().skip(sent).map(|e| e.into_path()).collect();
            assert_eq!(paths.len(), n + LIMIT - sent);
            for (i, path) in paths.into_iter().enumerate() {
                assert_eq!(path, req.root.join(format!("sample-{:04}", i % 1024)));
            }
            assert_eq!(reading.entries.len(), n);
            continue;
        }
        transfer_staged_filelist(&mut app, job);
        let build = &mut app.shell.indexing.build;
        assert_eq!(build.borrowed_tail_len(), LIMIT);
        assert_eq!(build.live_len(), n + LIMIT);
        assert_eq!(build.incremental_filtered_entries.capacity(), 0);
        let hints = &build.entry_kind_cache.hints;
        assert_eq!(
            hints.get_split(
                &req.root.join("sample-1023"),
                build.prefix(),
                &build.index.entries
            ),
            EntryKind::filelist_hint(1)
        );
        drop(reading);
        assert!(build.try_join_search_prefix());
        assert_eq!(build.index.entries.as_ptr(), original);
        assert_eq!(build.live_len(), n + LIMIT);
        assert_eq!(mailbox.perf_observation().batches, 1);
    }
}

#[test]
fn tc_151_prepared_filelist_raw_loan_resumes_the_latest_edit_after_a_warm_handoff() {
    let (mut app, req, mailbox, mut job, worker) = unfiltered_filelist("tc-151-raw-warm");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "sample".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let first = searches.try_recv().unwrap();
    let allocation = first.entries.as_ptr();
    app.shell.runtime.query_state.query = "item".into();
    app.update_results();
    assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert!(job.wait_for_room(3 * 1024, || true).unwrap());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    assert!(!app.row_activation_enabled());
    app.create_new_tab();
    transfer_staged_filelist(&mut app, job);
    assert_ne!(app.current_tab_id(), Some(req.tab_id));
    let previous = &app.shell.tabs.get(0).unwrap().index_state;
    assert_eq!(previous.build.live_len(), 4096);
    assert_eq!(previous.build.borrowed_tail_len(), 1024);
    assert!(previous.search_resume_pending);
    assert!(searches.try_recv().is_err());
    assert!(matches!(
        app.shell.search.route_response(first.request_id),
        SearchResponseRoute::Stale
    ));
    drop(first);
    app.switch_to_tab_index(0);
    app.poll_index_response();
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.query, "item");
    assert_eq!(latest.entries.len(), 4096);
    assert_eq!(latest.entries.as_ptr(), allocation);
    assert!(!app.row_activation_enabled());
    assert_eq!(mailbox.perf_observation().batches, 1);
}

#[test]
fn tc_151_prepared_filelist_raw_loan_ranks_only_the_unseen_tail_at_completion() {
    let (mut app, req, mailbox, mut job, worker) = unfiltered_filelist("tc-151-raw-completion");
    for _ in 0..19 {
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
    }
    app.poll_index_response();
    app.shell.search.perf_enabled = true;
    app.shell.runtime.query_state.query = "sample".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let until = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < until);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 21 * 1024);
    assert!(job.wait_for_room(1024, || true).unwrap());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    transfer_staged_filelist(&mut app, job);
    mailbox
        .try_publish(IndexResponse::Finished {
            request_id: req.request_id,
            source: IndexSource::FileList(req.root.join("FileList.txt")),
        })
        .unwrap();
    while app.shell.indexing.pending_request_id.is_some()
        || app.shell.search.in_progress()
        || app.active_entry_filter_pending()
    {
        assert!(Instant::now() < until);
        app.poll_search_response();
        app.poll_active_entry_filter();
        app.poll_index_response();
        thread::yield_now();
    }
    let rt = &app.shell.runtime;
    assert_eq!(rt.total_match_count, 22 * 1024);
    assert_eq!(rt.entries.len(), 23 * 1024);
    assert!(Arc::ptr_eq(&rt.entries, &rt.all_entries));
    assert_eq!(rt.results.len(), rt.limit);
    assert!(rt.results.iter().all(|(path, _)| path
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("sample-")));
    let mut scanned: Vec<_> = app
        .shell
        .search
        .perf_workers
        .values()
        .map(|w| w.lock().unwrap().evaluated_candidates)
        .collect();
    scanned.sort_unstable();
    assert_eq!(scanned, [1024, 22 * 1024]);
}

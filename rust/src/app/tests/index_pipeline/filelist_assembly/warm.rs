use super::*;

#[test]
fn tc_151_prepared_filelist_warm_assembly_can_be_promoted_before_handoff() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-warm-promote");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    app.create_new_tab();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.switch_to_tab_index(0);
    app.poll_index_response();
    assert_eq!(app.current_tab_id(), Some(req.tab_id));
    assert_eq!(entries_count_from_status(&app.status_line_text()), 3075);
    assert!(!job.stop_requested());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    transfer_staged_filelist(&mut app, job);
    assert_eq!(app.shell.indexing.build.live_len(), 4099);
    assert_eq!(app.shell.indexing.build.filtered_len(), 4098);
    assert!(app.incremental_entry_filter_current());
    assert_eq!(entries_count_from_status(&app.status_line_text()), 4099);
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_rejects_a_different_filter_before_handoff() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-warm-filter");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    app.create_new_tab();
    app.shell.tabs.get_mut(0).unwrap().ignore_rules = Arc::new(vec!["needle".to_owned()].into());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    let (raw, sent) = finish_staged_filelist(&mut app, job).expect("replay only the unsent rows");
    assert_eq!(sent, 1024);
    assert_eq!(raw.into_rows().count(), 3075);
    let index = &app.shell.tabs.get(0).unwrap().index_state;
    assert_eq!(index.build.live_len(), sent);
    assert!(index.build.accepted_filelist.is_none());
    assert!(app.shell.runtime.all_entries.is_empty());
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_uses_its_own_ignore_override() {
    for (default, preset, accept) in [
        (false, Some(true), true),
        (true, Some(false), false),
        (false, None, false),
        (true, None, true),
    ] {
        let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-warm-override");
        let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.poll_index_response();
        app.create_new_tab();
        app.shell.ui.ignore_list_enabled = default;
        app.shell.ui.activate_preset_ignore(Some(!default));
        app.shell.tabs.get_mut(0).unwrap().preset_ignore = preset;
        let replay = finish_staged_filelist(&mut app, job);
        let build = &app.shell.tabs.get(0).unwrap().index_state.build;
        if accept {
            assert!(replay.is_none());
            assert_eq!(build.accepted_filelist, Some((req.request_id, 2051)));
            assert_eq!(build.filtered_len(), 2050);
        } else {
            let (raw, sent) = replay.unwrap();
            assert_eq!((raw.into_rows().count(), sent), (2051, 1024));
            assert!(build.accepted_filelist.is_none());
        }
        assert!(app.shell.runtime.all_entries.is_empty());
    }
}

fn warm_filelist_with_deferred_search(
    name: &str,
) -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    mpsc::Receiver<SearchRequest>,
) {
    let (mut app, req, mailbox, mut job) = staged_filelist(name);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!app.row_activation_enabled());
    app.create_new_tab();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    transfer_staged_filelist(&mut app, job);
    let tab = app.shell.tabs.get(0).unwrap();
    assert_eq!(tab.index_state.build.live_len(), 3075);
    assert!(tab.index_state.search_resume_pending);
    assert!(searches.try_recv().is_err());
    (app, req, mailbox, searches)
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_deferred_search_resumes_on_promotion() {
    let (mut app, req, _mailbox, searches) =
        warm_filelist_with_deferred_search("tc-151-warm-resume");
    app.switch_to_tab_index(0);
    assert_eq!(app.current_tab_id(), Some(req.tab_id));
    assert!(!app.row_activation_enabled());
    app.poll_index_response();
    let search = searches.try_recv().expect("resume deferred query");
    assert_eq!(search.query, "needle");
    assert_eq!(search.entries.len(), 3074);
    assert!(!app.row_activation_enabled());
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_deferred_search_guards_both_interruptions() {
    for fail in [false, true] {
        let (mut app, req, mailbox, _searches) =
            warm_filelist_with_deferred_search(&format!("tc-151-warm-interrupt-{fail}"));
        let request_id = req.request_id;
        mailbox
            .try_publish(if fail {
                IndexResponse::Failed {
                    request_id,
                    error: "interrupted".into(),
                }
            } else {
                IndexResponse::Canceled { request_id }
            })
            .unwrap();
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
        let tab = app.shell.tabs.get(0).unwrap();
        assert!(tab.index_state.pending_index_request_id.is_none());
        assert!(tab.query_state.activation_index_floor > request_id);
    }
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_deferred_search_restarts_on_reopen() {
    let (mut app, req, _mailbox, searches) =
        warm_filelist_with_deferred_search("tc-151-warm-reopen");
    let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(4);
    app.shell.indexing.tx = index_tx;
    app.close_tab_index(0);
    app.restore_recently_closed_tab();
    let restored = app.current_tab_id().unwrap();
    assert_ne!(restored, req.tab_id);
    assert_eq!(app.shell.runtime.query_state.query, "needle");
    assert!(!app.row_activation_enabled());
    assert!(std::iter::from_fn(|| index_rx.try_recv().ok())
        .any(|r| r.tab_id == restored && r.request_id > req.request_id));
    assert!(searches.try_iter().any(|r| r.query == "needle"));
}

fn accepted_warm_filelist(name: &str) -> (FlistWalkerApp, IndexRequest, Arc<IndexResponseMailbox>) {
    let (mut app, req, mailbox, mut job) = staged_filelist(name);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    app.create_new_tab();
    assert_eq!(app.shell.indexing.warm_tab_id, Some(req.tab_id));
    assert_ne!(app.current_tab_id(), Some(req.tab_id));
    assert!(!job.stop_requested());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    transfer_staged_filelist(&mut app, job);
    let tab = app.shell.tabs.get(0).unwrap();
    let build = &tab.index_state.build;
    assert_eq!(tab.id, req.tab_id);
    assert_eq!(build.live_len(), 3075);
    assert_eq!(build.index.entries[1024].path(), req.root.join("hidden"));
    assert_eq!(
        build.index.entries[3074].path(),
        req.root.join("sample-1023")
    );
    assert_eq!(build.filtered_len(), 3074);
    assert_ne!(entries_count_from_status(&app.status_line_text()), 3075);
    assert!(app.shell.runtime.all_entries.is_empty());
    assert!(!mailbox.assembling());

    (app, req, mailbox)
}

fn finish_warm_filelist(
    app: &mut FlistWalkerApp,
    req: &IndexRequest,
    mailbox: &Arc<IndexResponseMailbox>,
) {
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Finished {
        request_id: req.request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
}

fn settle_warm_filelist(app: &mut FlistWalkerApp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app
        .shell
        .tabs
        .get(0)
        .unwrap()
        .index_state
        .pending_index_request_id
        .is_some()
    {
        assert!(
            Instant::now() < deadline,
            "background commit did not settle"
        );
        app.poll_index_response();
        thread::yield_now();
    }
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_keeps_the_packed_index_with_its_owner() {
    let (mut app, req, mailbox) = accepted_warm_filelist("tc-151-packed-warm");
    let index = &mut app.shell.tabs.get_mut(0).unwrap().index_state;
    let raw = index.build.index.entries.as_ptr();
    let visible = index.build.incremental_filtered_entries.as_ptr();
    // A display-only response can arrive after publication, before Finished.
    let path = req.root.join("item-0");
    index.build.in_flight_kind_paths.insert(path.clone());
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.kind.rx = rx;
    tx.send(KindResolveResponse {
        tab_id: req.tab_id,
        epoch: index.kind_resolution_epoch,
        path,
        kind: Some(EntryKind::dir()),
    })
    .unwrap();
    app.poll_kind_response();
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .unwrap()
            .index_state
            .build
            .resolved_kind_updates
            .len(),
        1
    );
    finish_warm_filelist(&mut app, &req, &mailbox);
    settle_warm_filelist(&mut app);
    let committed = &app.shell.tabs.get(0).unwrap().result_state.committed;
    assert_eq!(committed.all_entries.len(), 3075);
    assert_eq!(committed.entries.len(), 3074);
    assert_eq!(committed.all_entries.as_ptr(), raw);
    assert_eq!(committed.entries.as_ptr(), visible);
    assert_eq!(committed.entries[1024].path(), req.root.join("needle"));
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_retires_superseded_candidates() {
    let (mut app, req, mailbox) = accepted_warm_filelist("tc-151-warm-tail");
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Batch {
        request_id: req.request_id,
        entries: vec![IndexEntry {
            path: req.root.join("late-row"),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        }],
    })
    .unwrap();
    finish_warm_filelist(&mut app, &req, &mailbox);
    settle_warm_filelist(&mut app);
    let tab = app.shell.tabs.get(0).unwrap();
    assert_eq!(tab.result_state.committed.all_entries.len(), 3076);
    assert_eq!(tab.result_state.committed.entries.len(), 3075);
    assert_eq!(
        tab.result_state.committed.entries.last().unwrap().path(),
        req.root.join("late-row")
    );
    assert_eq!(
        tab.index_state
            .build
            .incremental_filtered_entries
            .capacity(),
        0
    );
}

#[test]
fn tc_151_prepared_filelist_warm_assembly_on_policy_change_waits_for_retirement() {
    let (mut app, req, mailbox) = accepted_warm_filelist("tc-151-warm-policy");
    let tab = app.shell.tabs.get_mut(0).unwrap();
    tab.preset_ignore = Some(false);
    let raw = tab.index_state.build.index.entries.as_ptr();
    let visible = tab.index_state.build.incremental_filtered_entries.as_ptr();
    let hints = tab.index_state.build.entry_kind_cache.hints.len();
    assert!(hints > 0);
    app.shell.tabs.pause_resource_reclaimer();
    for i in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut spare = app.capture_active_tab_state(8900 + i as u64);
        spare.result_state.committed.all_entries =
            Arc::new(vec![file_entry(req.root.join("held"))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(spare.take_heavy_resources())
            .expect("fill reclaimer");
    }
    finish_warm_filelist(&mut app, &req, &mailbox);
    for _ in 0..3 {
        app.poll_index_response();
    }
    let index = &app.shell.tabs.get(0).unwrap().index_state;
    assert_eq!(index.pending_index_request_id, Some(req.request_id));
    assert_eq!(index.build.index.entries.as_ptr(), raw);
    assert_eq!(index.build.incremental_filtered_entries.as_ptr(), visible);
    assert_eq!(index.build.entry_kind_cache.hints.len(), hints);
    app.shell.tabs.resume_resource_reclaimer();
    settle_warm_filelist(&mut app);
    let tab = app.shell.tabs.get(0).unwrap();
    assert_eq!(tab.result_state.committed.entries.len(), 3075);
    assert_eq!(
        tab.result_state.committed.entries[1024].path(),
        req.root.join("hidden")
    );
    assert_eq!(
        tab.index_state
            .build
            .incremental_filtered_entries
            .capacity(),
        0
    );
}

#[test]
fn tc_151_prepared_filelist_assembly_protects_interrupted_search_in_either_tab() {
    for background in [false, true] {
        let (mut app, req, _mailbox, _job) = staged_filelist(if background {
            "tc-151-assembly-int-bg"
        } else {
            "tc-151-assembly-int-fg"
        });
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        if background {
            app.create_new_tab();
            let old = app.find_tab_index_by_id(req.tab_id).unwrap();
            app.stop_all_indexing();
            assert!(
                app.shell
                    .tabs
                    .get(old)
                    .unwrap()
                    .query_state
                    .activation_index_floor
                    > req.request_id
            );
        } else {
            app.stop_all_indexing();
            assert!(app.shell.runtime.query_state.activation_index_floor > req.request_id);
        }
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_blocks_the_old_row_after_failure_or_stop() {
    for background in [false, true] {
        for fail in [false, true] {
            let (mut app, req, mailbox, job) =
                staged_filelist(&format!("tc-151-assembly-terminal-{background}-{fail}"));
            let request_id = req.request_id;
            app.shell.runtime.query_state.query = "needle".into();
            app.update_results();
            if background {
                app.create_new_tab();
            }
            drop(job);
            mailbox
                .try_publish(if fail {
                    IndexResponse::Failed {
                        request_id,
                        error: "interrupted".into(),
                    }
                } else {
                    IndexResponse::Canceled { request_id }
                })
                .unwrap();
            app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
            if background {
                let tab = app.shell.tabs.get(0).unwrap();
                assert!(tab.index_state.pending_index_request_id.is_none());
                assert!(tab.query_state.activation_index_floor > req.request_id);
            } else {
                assert!(app.shell.indexing.pending_request_id.is_none());
                assert!(!app.row_activation_enabled());
            }
        }
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_reissues_deferred_search_when_reopening() {
    for background in [false, true] {
        let (mut app, req, _mailbox, job) =
            staged_filelist(&format!("tc-151-assembly-restore-{background}"));
        let id = app.shell.tabs.take_next_tab_id();
        let other = crate::app::AppTabState::new_tab_from_shell(&app, id);
        app.shell.tabs.insert(1, other);
        let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(4);
        app.shell.indexing.tx = index_tx;
        let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = search_tx;
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        if background {
            app.switch_to_tab_index(1);
        }
        assert!(search_rx.try_recv().is_err());
        app.close_tab_index(0);
        assert_eq!(app.shell.tabs.len(), 1);
        drop(job);
        app.restore_recently_closed_tab();
        assert_eq!(app.shell.runtime.query_state.query, "needle");
        assert!(!app.row_activation_enabled(), "old row must stay guarded");
        let current = app.current_tab_id().unwrap();
        assert_ne!(current, req.tab_id);
        assert!(std::iter::from_fn(|| index_rx.try_recv().ok())
            .any(|next| next.tab_id == current && next.request_id > req.request_id));
        assert!(search_rx.try_iter().any(|r| r.query == "needle"));
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_superseded_warm_cannot_reactivate_an_old_row() {
    for terminal in [false, true] {
        for committed in [false, true] {
            let (mut app, req, _mailbox, job) =
                staged_filelist(&format!("tc-151-assembly-warm-{terminal}-{committed}"));
            if committed {
                let catalog = Arc::new(vec![file_entry(req.root.join("needle"))]);
                app.shell
                    .runtime
                    .install_entry_snapshots(catalog.clone(), catalog);
            }
            app.shell
                .indexing
                .set_committed_snapshot_present_for_test(committed);
            app.shell.runtime.query_state.query = "needle".into();
            app.update_results();
            app.create_new_tab();
            assert_eq!(app.shell.indexing.warm_tab_id, Some(req.tab_id));
            let other = app.current_tab_id();
            app.shell.indexing.replace_warm_tab(other);
            assert!(app.shell.indexing.is_superseded_request(req.request_id));
            drop(job);
            if terminal {
                assert!(app.stage_stale_terminal_reclaim(req.request_id));
            }
            let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(4);
            app.shell.indexing.tx = index_tx;
            let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
            app.shell.search.tx = search_tx;
            app.switch_to_tab_index(0);
            assert_eq!(app.current_tab_id(), Some(req.tab_id));
            assert!(
                !app.row_activation_enabled(),
                "interrupted query guarded at activation"
            );
            if committed {
                assert!(
                    index_rx.try_recv().is_err(),
                    "avoid unnecessary I/O for a committed catalog"
                );
                let r = search_rx.try_recv().unwrap();
                assert_eq!(r.query, "needle");
                assert_eq!(r.entries.len(), 1);
                assert_eq!(r.entries[0].path, req.root.join("needle"));
            } else {
                assert_eq!(index_rx.try_recv().unwrap().tab_id, req.tab_id);
                assert!(app.shell.indexing.search_resume_pending);
            }
        }
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_reopens_displaced_warm_from_committed_rows() {
    for terminal in [false, true] {
        let (mut app, req, _mailbox, job) =
            staged_filelist(&format!("tc-151-assembly-reopen-warm-{terminal}"));
        let path = req.root.join("needle");
        let catalog = Arc::new(vec![file_entry(path.clone())]);
        app.shell
            .runtime
            .install_entry_snapshots(catalog.clone(), catalog);
        app.shell
            .indexing
            .set_committed_snapshot_present_for_test(true);
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        app.create_new_tab();
        assert_eq!(app.shell.indexing.warm_tab_id, Some(req.tab_id));
        let other = app.current_tab_id();
        app.shell.indexing.replace_warm_tab(other);
        assert!(app.shell.indexing.is_superseded_request(req.request_id));
        drop(job);
        if terminal {
            assert!(app.stage_stale_terminal_reclaim(req.request_id));
        }
        let (index_tx, index_rx) = bounded_request_channel::<IndexRequest>(4);
        app.shell.indexing.tx = index_tx;
        app.close_tab_index(0);
        assert_eq!(app.shell.tabs.len(), 1);
        app.restore_recently_closed_tab();
        assert_eq!(app.shell.runtime.query_state.query, "needle");
        assert!(index_rx.try_recv().is_err(), "use the committed rows");
        assert!(!app.row_activation_enabled());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.search.in_progress() {
            assert!(Instant::now() < deadline);
            app.poll_search_response();
            thread::yield_now();
        }
        assert_eq!(app.shell.runtime.results.len(), 1);
        assert_eq!(app.shell.runtime.results[0].0, path);
        assert!(
            app.row_activation_enabled(),
            "restored result is usable (terminal={terminal})"
        );
    }
}

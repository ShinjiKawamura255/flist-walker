use super::*;
use crate::app::index_mailbox::IndexResponseMailbox;
use crate::app::{
    BackgroundIndexFinalizeIdentity, BackgroundIndexFinalizeInputs, BackgroundIndexFinalizePolicy,
    PendingBackgroundIndexFinalize,
};

fn install_mailbox(
    app: &mut FlistWalkerApp,
    request_id: u64,
    capacity: usize,
) -> Arc<IndexResponseMailbox> {
    let mailbox = Arc::new(IndexResponseMailbox::with_data_capacity(capacity));
    app.shell
        .indexing
        .response_mailboxes
        .lock()
        .expect("mailboxes")
        .insert(request_id, Arc::clone(&mailbox));
    mailbox
}

fn publish_batches(mailbox: &IndexResponseMailbox, request_id: u64, root: &Path, count: usize) {
    for sequence in 0..count {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id,
                entries: vec![IndexEntry {
                    path: root.join(format!("{request_id}-{sequence}.txt")),
                    kind: EntryKind::file(),
                    kind_known: true,
                }],
            })
            .expect("publish batch");
    }
}

fn register_background_request(app: &mut FlistWalkerApp, tab_index: usize) -> u64 {
    let tab_id = app.shell.tabs.get(tab_index).expect("background tab").id;
    let request_id = app.shell.indexing.allocate_request_id(Some(tab_id));
    let tab = app.shell.tabs.get_mut(tab_index).expect("background tab");
    tab.index_state.pending_index_request_id = Some(request_id);
    tab.index_state.index_in_progress = true;
    request_id
}

#[test]
fn tc_229_ignore_refresh_revokes_the_producer_before_closing_its_mailbox() {
    let root = test_root("tc-229-ignore-refresh-close");
    let mut app = FlistWalkerApp::new(root, 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.indexing.perf_observe_requests = true;
    app.request_index_refresh();
    let old = rx.try_recv().expect("original request");
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&old.request_id].clone();
    publish_batches(&mailbox, old.request_id, &old.root, 1);

    // Reproduce the worker's next send at the very first observable close.
    let latest = Arc::clone(&app.shell.indexing.latest_request_ids);
    let weak = Arc::downgrade(&mailbox);
    let tab = old.tab_id;
    let id = old.request_id;
    assert!(mailbox
        .after_close
        .set(Box::new(move || {
            let send = crate::app::index_worker::mailbox_response_sink_for_test(
                &old,
                weak.upgrade().unwrap(),
                Arc::clone(&latest),
                Arc::new(false.into()),
            );
            assert!(send(IndexResponse::Batch {
                request_id: id,
                entries: vec![]
            })
            .is_err());
            assert!(send(IndexResponse::Failed {
                request_id: id,
                error: "index receiver closed".into(),
            })
            .is_err());
        }))
        .is_ok());
    app.shell.ui.ignore_list_enabled = true;
    app.maybe_reindex_from_filter_toggles(false, false, false, true);

    let observed = mailbox.perf_observation();
    assert_eq!(observed.terminal_offer_kind, Some("failed"));
    assert_eq!(observed.terminal_offer_current, Some(false));
    assert!(observed.terminal_published.is_none());
    let next = rx.try_recv().expect("replacement request");
    assert_eq!(next.tab_id, tab);
    assert!(next.request_id > id);
    assert_eq!(
        app.shell.indexing.latest_request_for_tab(tab),
        Some(next.request_id)
    );
}

#[test]
fn tc_229_background_retirement_revokes_only_its_own_request_before_close() {
    let root = test_root("tc-229-background-close");
    let mut app = FlistWalkerApp::new(root, 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);
    // Keep the startup worker out of this deterministic lock-order check.
    app.shell.indexing.latest_request_ids = Default::default();
    let active = app.current_tab_id().unwrap();
    let live = app.shell.indexing.allocate_request_id(Some(active));
    let background = app.shell.tabs.get(0).unwrap().id;
    let old = register_background_request(&mut app, 0);
    let mailbox = install_mailbox(&mut app, old, 1);
    mailbox.enable_perf_observation();
    let latest = Arc::clone(&app.shell.indexing.latest_request_ids);
    assert!(mailbox
        .after_close
        .set(Box::new(move || {
            let latest = latest
                .try_lock()
                .expect("close must not hold the generation lock");
            assert_eq!(latest.get(&background), None);
            assert_eq!(latest.get(&active), Some(&live));
        }))
        .is_ok());

    assert!(app.try_retire_tab_index_build_resources(0));
    assert!(mailbox.perf_observation().mailbox_closed);
    assert_eq!(
        app.shell.indexing.latest_request_for_tab(active),
        Some(live)
    );
}

#[test]
fn tc_206_active_refills_share_one_frame_budget_without_waiting() {
    let root = test_root("tc-206-active-refill");
    let mut app = FlistWalkerApp::new(root, 50, String::new());
    reset_index_request_state_for_test(&mut app);
    let tab = app.current_tab_id();
    let id = app.shell.indexing.allocate_request_id(tab);
    app.shell.indexing.pending_request_id = Some(id);
    app.shell.indexing.in_progress = true;
    let mailbox = install_mailbox(&mut app, id, 8);
    mailbox.enable_perf_observation();

    // Simulate a producer refilling immediately after the GUI saw an empty
    // mailbox. Each refill must respect both the mailbox and the frame cap.
    let refill = move |mailbox: &IndexResponseMailbox| {
        let start = mailbox.perf_observation().entries_emitted;
        for batch in 0..8 {
            let entries = (0..1024)
                .map(|i| IndexEntry {
                    path: PathBuf::from((start + batch * 1024 + i).to_string()),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: false,
                })
                .collect();
            mailbox
                .try_publish(IndexResponse::Batch {
                    request_id: id,
                    entries,
                })
                .unwrap();
        }
    };
    refill(&mailbox);
    mailbox.after_empty.set(Box::new(refill)).ok().unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(5));
    let build = &app.shell.indexing.build;
    assert_eq!(build.index.entries.len(), 32_768);
    assert!(build.pending_entries.is_empty());
    assert_eq!(app.shell.indexing.mailbox_selection_trace, vec![id; 32]);
    for (i, entry) in build.index.entries.iter().enumerate() {
        assert_eq!(entry.path(), Path::new(&i.to_string()));
    }
    assert!(mailbox.has_payload());
}

#[test]
fn tc_207_one_frame_mailbox_arbitration_is_active_then_warm_then_sorted_and_retains_tail() {
    let root = test_root("tc-207-one-frame-mailbox-order");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);

    let residual_low = register_background_request(&mut app, 0);
    let residual_high = register_background_request(&mut app, 1);
    let warm = register_background_request(&mut app, 2);
    let active_tab_id = app.current_tab_id().expect("active tab");
    let active = app.shell.indexing.allocate_request_id(Some(active_tab_id));
    app.shell.indexing.pending_request_id = Some(active);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.warm_tab_id = app.shell.tabs.get(2).map(|tab| tab.id);

    let mailboxes = [residual_low, residual_high, warm, active]
        .map(|request_id| (request_id, install_mailbox(&mut app, request_id, 64)));
    for (request_id, mailbox) in &mailboxes {
        publish_batches(mailbox, *request_id, &root, 60);
    }

    app.shell.indexing.mailbox_selection_trace.clear();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));

    let trace = &app.shell.indexing.mailbox_selection_trace;
    assert_eq!(trace.len(), 64);
    assert_eq!(&trace[..48], vec![active; 48].as_slice());
    assert_eq!(&trace[48..56], vec![warm; 8].as_slice());
    assert_eq!(&trace[56..], vec![residual_low; 8].as_slice());
    assert!(
        mailboxes[0].1.has_payload(),
        "residual tail must stay queued"
    );
    assert!(
        mailboxes[1].1.has_payload(),
        "later residual mailbox must stay queued"
    );
    assert!(mailboxes[2].1.has_payload(), "warm tail must stay queued");
    assert!(mailboxes[3].1.has_payload(), "active tail must stay queued");
}

#[test]
fn tc_207_one_frame_active_backlog_blocks_active_mailbox_without_blocking_warm() {
    let root = test_root("tc-207-one-frame-active-backlog");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);

    let warm = register_background_request(&mut app, 0);
    let active_tab_id = app.current_tab_id().expect("active tab");
    let active = app.shell.indexing.allocate_request_id(Some(active_tab_id));
    app.shell.indexing.pending_request_id = Some(active);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.warm_tab_id = app.shell.tabs.get(0).map(|tab| tab.id);
    app.shell.indexing.pending_entries_request_id = Some(active);
    app.shell.indexing.build.pending_entries = (0..32_768)
        .map(|sequence| IndexEntry {
            path: root.join(format!("backlog-{sequence}.txt")),
            kind: EntryKind::file(),
            kind_known: true,
        })
        .collect();

    let active_mailbox = install_mailbox(&mut app, active, 64);
    let warm_mailbox = install_mailbox(&mut app, warm, 64);
    publish_batches(&active_mailbox, active, &root, 1);
    publish_batches(&warm_mailbox, warm, &root, 1);

    app.shell.indexing.mailbox_selection_trace.clear();
    app.poll_index_response_with_budget_for_test(Duration::ZERO);

    assert_eq!(app.shell.indexing.mailbox_selection_trace, vec![warm]);
    assert!(active_mailbox.has_payload());
    assert!(!warm_mailbox.has_payload());
}

fn empty_finalizer(tab_id: u64, request_id: u64, root: &Path) -> PendingBackgroundIndexFinalize {
    PendingBackgroundIndexFinalize::new(
        BackgroundIndexFinalizeIdentity {
            tab_id,
            request_id,
            source: IndexSource::Walker,
        },
        BackgroundIndexFinalizePolicy {
            include_files: true,
            include_dirs: true,
            root: root.to_path_buf(),
            prefer_relative: false,
            ignore_case: true,
            ignore_list_enabled: false,
            ignore_terms_source: Arc::default(),
        },
        BackgroundIndexFinalizeInputs {
            initial_entries: VecDeque::new(),
            pending_entries: VecDeque::new(),
            continuation_entries: VecDeque::new(),
            discarded_entries: VecDeque::new(),
            discarded_pending_entries: VecDeque::new(),
            capture_filelist_paths: false,
        },
    )
}

#[test]
fn tc_207_one_frame_full_finalizers_retain_latest_terminal_but_admit_stale_terminal() {
    let root = test_root("tc-207-one-frame-full-terminal-admission");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.create_new_tab();
    app.create_new_tab();
    app.create_new_tab();
    reset_index_request_state_for_test(&mut app);

    for tab_index in 0..2 {
        let request_id = register_background_request(&mut app, tab_index);
        let tab_id = app.shell.tabs.get(tab_index).expect("finalizer tab").id;
        app.shell
            .indexing
            .background_finalizations
            .insert(request_id, empty_finalizer(tab_id, request_id, &root));
    }
    assert!(app.shell.indexing.background_finalizations.is_full());

    let stale_tab_id = app.shell.tabs.get(2).expect("stale tab").id;
    let stale = app.shell.indexing.allocate_request_id(Some(stale_tab_id));
    let stale_mailbox = install_mailbox(&mut app, stale, 8);
    stale_mailbox
        .try_publish(IndexResponse::Canceled { request_id: stale })
        .expect("publish stale terminal");

    let latest = register_background_request(&mut app, 2);
    let latest_mailbox = install_mailbox(&mut app, latest, 8);
    latest_mailbox
        .try_publish(IndexResponse::Finished {
            request_id: latest,
            source: IndexSource::Walker,
        })
        .expect("publish latest terminal");

    app.shell.indexing.mailbox_selection_trace.clear();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));

    assert_eq!(app.shell.indexing.mailbox_selection_trace, vec![stale]);
    assert!(latest_mailbox.has_terminal_response());
    assert!(!stale_mailbox.has_terminal_response());
}

#[test]
fn tc_207_poll_loop_delegates_response_mutation_to_typed_owner() {
    // Use the rustfmt method boundary, independent of the next helper's name.
    let (_, method) = include_str!("../../pipeline.rs")
        .split_once("fn poll_index_response_with_budget(")
        .expect("poll function");
    let (body, _) = method.split_once("\n    }").expect("end of poll function");

    assert!(body.contains("IndexResponseApplicationOwner"));
    for forbidden in [
        "resource_state",
        "pending_finish",
        "pending_entries",
        "runtime.",
        "set_notice(",
        "stage_stale_",
        "queue_index_batch",
        "incremental_",
        "inflight_requests",
    ] {
        assert!(
            !body.contains(forbidden),
            "poll loop must delegate `{forbidden}` mutation to the response owner"
        );
    }
}

#[test]
fn tc_207_borrowed_terminal_waits_without_republishing_when_slots_fill() {
    let root = test_root("tc-207-borrowed-terminal");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    for _ in 0..3 {
        app.create_new_tab();
    }
    reset_index_request_state_for_test(&mut app);
    let id = register_background_request(&mut app, 0);
    let mailbox = install_mailbox(&mut app, id, 8);
    let build = &mut app.shell.tabs.get_mut(0).unwrap().index_state.build;
    build.index.entries.push(file_entry(root.join("prefix")));
    let held = build.lend_search_entries().unwrap();
    build.index.entries.push(file_entry(root.join("suffix")));
    app.handle_background_index_response(
        0,
        IndexResponse::Finished {
            request_id: id,
            source: IndexSource::Walker,
        },
    );
    let mut slots = vec![];
    for i in 1..=2 {
        let other = register_background_request(&mut app, i);
        let tab = app.shell.tabs.get(i).unwrap().id;
        app.shell
            .indexing
            .background_finalizations
            .insert(other, empty_finalizer(tab, other, &root));
        slots.push(other);
    }
    drop(held);
    for _ in 0..3 {
        app.retry_pending_background_index_finish();
        assert!(
            !mailbox.has_terminal_response(),
            "pending tab must stay sole terminal owner"
        );
        assert!(app
            .shell
            .tabs
            .get(0)
            .unwrap()
            .index_state
            .pending_index_finish
            .is_some());
    }
    for id in slots {
        app.shell.indexing.background_finalizations.remove(&id);
    }
    app.retry_pending_background_index_finish();
    let tab = app.shell.tabs.get(0).unwrap();
    assert_eq!(
        tab.result_state.committed.all_entries.as_slice(),
        &[
            file_entry(root.join("prefix")),
            file_entry(root.join("suffix"))
        ]
    );
    assert!(!app.shell.indexing.request_tabs.contains_key(&id));
}

#[test]
fn tc_206_cache_capacity_reserves_only_for_the_active_generation_without_counting_ahead() {
    let root = test_root("tc-206-cache-reserve");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    reset_index_request_state_for_test(&mut app);
    let tab = app.current_tab_id();
    let stale = app.shell.indexing.allocate_request_id(tab);
    install_mailbox(&mut app, stale, 8)
        .record_cache_rows(1_000_000)
        .unwrap();
    let id = app.shell.indexing.allocate_request_id(tab);
    let mailbox = install_mailbox(&mut app, id, 8);
    mailbox.record_cache_rows(20_000).unwrap();
    app.shell.indexing.pending_request_id = Some(id);
    app.shell.indexing.in_progress = true;
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    publish_batches(&mailbox, id, &root, 1);
    app.poll_index_response();
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1);
    let entries = &app.shell.indexing.build.index.entries;
    assert_eq!(entries.len(), 1);
    assert!(mailbox.take_cache_rows().is_none());
    assert!((20_000..1_000_000).contains(&entries.capacity()));
    let ptr = entries.as_ptr();
    for offset in (1..20_000).step_by(1024) {
        let batch = (offset..(offset + 1024).min(20_000))
            .map(|i| IndexEntry {
                path: root.join(format!("item-{i}")),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .collect();
        app.queue_index_batch(id, batch);
        assert!(app.drain_queued_index_entries(id, 1024));
        assert_eq!(app.shell.indexing.build.index.entries.as_ptr(), ptr);
    }
    assert_eq!(entries_count_from_status(&app.status_line_text()), 20_000);
    mailbox
        .try_publish(IndexResponse::ReplaceAll {
            request_id: id,
            entries: vec![IndexEntry {
                path: root.join("only.txt"),
                kind: EntryKind::file(),
                kind_known: true,
            }],
        })
        .unwrap();
    app.poll_index_response();
    let replaced = &app.shell.indexing.build.index.entries;
    assert_eq!(replaced.len(), 1);
    assert_eq!(replaced[0].path, root.join("only.txt"));
    assert!(
        replaced.capacity() < 20_000,
        "replacement inherited the parent allocation"
    );
}

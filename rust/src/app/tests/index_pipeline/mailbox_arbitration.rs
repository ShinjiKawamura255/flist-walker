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

pub(super) fn prepared_request(
    name: &str,
) -> (FlistWalkerApp, IndexRequest, Arc<IndexResponseMailbox>) {
    prepared_request_with_ignore(name, true)
}

pub(super) fn prepared_request_with_ignore(
    name: &str,
    ignore: bool,
) -> (FlistWalkerApp, IndexRequest, Arc<IndexResponseMailbox>) {
    let root = test_root(name);
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let (tx, rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    reset_index_request_state_for_test(&mut app);
    app.shell.runtime.use_filelist = true;
    app.shell.runtime.include_files = true;
    app.shell.runtime.include_dirs = true;
    app.shell.runtime.ignore_case = true;
    app.shell.ui.ignore_list_enabled = ignore;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["hidden".into()].into());
    app.request_index_refresh();
    let req = rx.try_recv().unwrap();
    let request_id = req.request_id;
    let mailbox = app.shell.indexing.response_mailboxes.lock().unwrap()[&request_id].clone();
    (app, req, mailbox)
}

// The worker must prepare candidates before the first UI poll. A successful
// admission transfers the actual path buffers, not a second UI-built copy.
#[test]
fn tc_151_prepared_filelist_batches_follow_the_active_policy() {
    let (mut app, req, mailbox) = prepared_request("tc-151-prepared-candidates");
    let request_id = req.request_id;
    let root = req.root.clone();
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    let source = IndexSource::FileList(root.join("FileList.txt"));
    send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    mailbox.record_cache_rows(6).unwrap();
    let batch = || IndexResponse::Batch {
        request_id,
        entries: [("first", 1), ("HIDDEN", 1), ("last", 2)]
            .into_iter()
            .map(|(s, k)| IndexEntry {
                path: root.join(s),
                kind: EntryKind::filelist_hint(k).unwrap(),
                kind_known: false,
            })
            .collect(),
    };
    send(batch()).unwrap();
    let path_ptr = mailbox
        .first_prepared_path_for_test()
        .expect("worker-built visible path");
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 3);
    assert_eq!(build.filtered_len(), 2);
    assert_eq!(
        build
            .filtered_entry(0)
            .path
            .as_os_str()
            .as_encoded_bytes()
            .as_ptr(),
        path_ptr
    );
    assert_eq!(
        build
            .entry_kind_cache
            .hints
            .get(&root.join("last"), &build.index.entries),
        EntryKind::filelist_hint(2)
    );
    // Rejected rows still own their hints if the ignore policy changes.
    assert_eq!(
        build
            .entry_kind_cache
            .hints
            .get(&root.join("HIDDEN"), &build.index.entries),
        EntryKind::filelist_hint(1)
    );
    assert!(app.incremental_entry_filter_current());
    send(batch()).unwrap();
    assert!(mailbox.first_prepared_path_for_test().is_some());
    app.shell.runtime.ignore_case = false;
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 6);
    assert_eq!(
        build.filtered_entry(build.filtered_len() - 2).path,
        root.join("HIDDEN")
    );
    assert_eq!(
        build.filtered_entry(build.filtered_len() - 1).path,
        root.join("last")
    );
    assert_eq!(build.entry_kind_cache.hints.len(), 3);
    send(IndexResponse::Finished { request_id, source }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.pending_request_id.is_some() || app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline, "final filter did not settle");
        app.poll_active_entry_filter();
        app.poll_index_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.all_entries.len(), 6);
    assert_eq!(app.shell.runtime.entries.len(), 6);
}

#[test]
fn tc_151_prepared_filelist_preserves_directory_probes_and_duplicate_order() {
    let (mut app, req, mailbox) = prepared_request("tc-151-link-probe");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    let path = req.root.join("link");
    for kind in [EntryKind::filelist_hint(1).unwrap(), EntryKind::link(true)] {
        send(IndexResponse::Batch {
            request_id,
            entries: vec![IndexEntry {
                path: path.clone(),
                kind,
                kind_known: false,
            }],
        })
        .unwrap();
    }
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    let b = &app.shell.indexing.build;
    assert_eq!(b.live_entry(1).kind, Some(EntryKind::link_unknown()));
    assert_eq!(
        b.entry_kind_cache.hints.get(&path, &b.index.entries),
        Some(EntryKind::link_unknown())
    );
    assert_eq!(b.entry_kind_cache.get(&path), None);
}

#[test]
fn tc_151_prepared_filelist_cannot_overtake_a_pending_batch_or_survive_refresh() {
    let (mut app, req, mailbox) = prepared_request("tc-151-prepared-order");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    let source = IndexSource::FileList(req.root.join("FileList.txt"));
    send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    let row = |s: &str| IndexEntry {
        path: req.root.join(s),
        kind: EntryKind::filelist_hint(1).unwrap(),
        kind_known: false,
    };
    app.queue_index_batch(request_id, vec![row("pending")]);
    send(IndexResponse::Batch {
        request_id,
        entries: vec![row("new")],
    })
    .unwrap();
    assert!(mailbox.first_prepared_path_for_test().is_some());
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    let b = &app.shell.indexing.build;
    assert_eq!(b.live_len(), 2);
    assert_eq!(b.filtered_entry(0).path, req.root.join("pending"));
    assert_eq!(b.filtered_entry(1).path, req.root.join("new"));
    send(IndexResponse::Batch {
        request_id,
        entries: vec![row("superseded")],
    })
    .unwrap();
    assert!(mailbox.first_prepared_path_for_test().is_some());
    send(IndexResponse::Finished { request_id, source }).unwrap();
    let (tx, _rx) = bounded_request_channel::<IndexRequest>(2);
    app.shell.indexing.tx = tx;
    app.request_index_refresh();
    let current = app.shell.indexing.pending_request_id.unwrap();
    assert_ne!(current, request_id);
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(app.shell.indexing.pending_request_id, Some(current));
    assert_eq!(app.shell.indexing.build.live_len(), 0);
    assert_eq!(app.shell.indexing.build.filtered_len(), 0);
}

#[test]
fn tc_151_prepared_filelist_retires_stale_candidates_with_original_rows_on_full() {
    let (mut app, req, mailbox) = prepared_request("tc-151-prepared-retirement");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    send(IndexResponse::Batch {
        request_id,
        entries: vec![IndexEntry {
            path: req.root.join("candidate"),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        }],
    })
    .unwrap();
    let ptr = mailbox.first_prepared_path_for_test().unwrap();
    app.shell.indexing.superseded_request_ids.insert(request_id);
    app.shell.tabs.pause_resource_reclaimer();
    for i in 0..TAB_RESOURCE_RECLAIMER_CAPACITY {
        let mut tab = app.capture_active_tab_state(4200 + i as u64);
        tab.result_state.committed.all_entries = Arc::new(vec![file_entry(req.root.join("held"))]);
        app.shell
            .tabs
            .retire_tab_resources_for_test(tab.take_heavy_resources())
            .unwrap();
    }
    let _guard = lock_reclaim_drop_observer_for_test();
    let (tx, rx) = mpsc::channel();
    set_reclaim_drop_observer(Some(tx));
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    set_reclaim_drop_observer(None);
    assert_eq!(app.shell.indexing.build.live_len(), 0);
    let (_, held) = app
        .shell
        .indexing
        .pending_stale_build_reclaim
        .as_mut()
        .expect("full reclaimer");
    let (raw, visible) = held.rejected_rows_for_test();
    assert_eq!(raw.len(), 1);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].path.as_os_str().as_encoded_bytes().as_ptr(), ptr);
    assert!(rx.try_recv().is_err());
    app.shell.tabs.resume_resource_reclaimer();
    assert!(app.retry_pending_stale_build_reclaim());
    assert!(app.shell.indexing.pending_stale_build_reclaim.is_none());
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        "flistwalker-tab-reclaimer"
    );
}

#[test]
fn tc_151_prepared_filelist_cancels_before_filtering_a_superseded_batch() {
    let (app, req, mailbox) = prepared_request("tc-151-prepared-cancel");
    let request_id = req.request_id;
    let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        shutdown.clone(),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    shutdown.store(true, std::sync::atomic::Ordering::Release);
    assert!(send(IndexResponse::Batch {
        request_id,
        entries: vec![IndexEntry {
            path: req.root.join("candidate"),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false
        }]
    })
    .is_err());
    assert!(matches!(
        mailbox.try_recv(),
        Some(IndexResponse::Started { .. })
    ));
    assert!(mailbox.try_recv().is_none());
}

#[test]
fn tc_151_prepared_filelist_discards_partial_candidates_on_mid_batch_cancel() {
    let (_app, req, mailbox) = prepared_request("tc-151-prepared-partial");
    let builder = crate::app::index_mailbox::FileListBuilder::new(&mailbox, &req.root).unwrap();
    let rows = vec![
        IndexEntry {
            path: req.root.join("candidate"),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        };
        1024
    ];
    let checks = std::cell::Cell::new(0);
    let result = builder.prepare(&rows, || {
        checks.set(checks.get() + 1);
        checks.get() == 1
    });
    assert!(result.is_err());
    assert_eq!(checks.get(), 2);
    let retry = builder.prepare(&rows, || true).unwrap().unwrap();
    assert_eq!(retry.visible.len(), rows.len());
}

#[test]
fn tc_151_prepared_filelist_keeps_whole_batches_for_the_next_frame() {
    let (mut app, req, mailbox) = prepared_request("tc-151-remainder");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    let row = |s: &str| IndexEntry {
        path: req.root.join(s),
        kind: EntryKind::file(),
        kind_known: false,
    };
    // The next prepared batch cannot fit this frame once the
    // earlier raw entries have been ingested. Keep its prepared paths.
    app.queue_index_batch(request_id, vec![row("queued"); 32_767]);
    send(IndexResponse::Batch {
        request_id,
        entries: vec![row("kept"), row("hidden")],
    })
    .unwrap();
    let ptr = mailbox.first_prepared_path_for_test().unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(5));
    assert_eq!(app.shell.indexing.build.live_len(), 32_767);
    assert!(app.shell.indexing.build.pending_entries.is_empty());
    assert_eq!(mailbox.first_prepared_path_for_test(), Some(ptr));
    app.poll_index_response_with_budget_for_test(Duration::from_secs(5));
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 32_769);
    assert_eq!(build.filtered_len(), 32_768);
    assert_eq!(
        build
            .filtered_entry(32_767)
            .path
            .as_os_str()
            .as_encoded_bytes()
            .as_ptr(),
        ptr
    );
    assert_eq!(build.live_entry(32_768).path, req.root.join("hidden"));
}

#[test]
fn tc_151_prepared_filelist_waits_for_search_without_rebuilding_candidates() {
    let (mut app, req, mailbox) = prepared_request("tc-151-search-backpressure");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    let source = IndexSource::FileList(req.root.join("FileList.txt"));
    send(IndexResponse::Started {
        request_id,
        source: source.clone(),
    })
    .unwrap();
    let batch = |start: usize, count: usize| {
        send(IndexResponse::Batch {
            request_id,
            entries: (start..start + count)
                .map(|i| IndexEntry {
                    path: req.root.join(format!("file-{i}")),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: false,
                })
                .collect(),
        })
        .unwrap();
    };
    let poll = |app: &mut FlistWalkerApp| {
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1))
    };
    batch(0, 1024);
    poll(&mut app);
    let reader = app.shell.indexing.build.lend_filtered_entries().unwrap();
    let mut next = 1024;
    for i in 0..8 {
        let count = if i == 7 { 4095 } else { 4096 };
        batch(next, count);
        next += count;
    }
    // A full mailbox must still yield progress on successive frames while
    // the same reader is active. Don't consume the entire suffix at once.
    for i in 1..=8 {
        poll(&mut app);
        assert_eq!(
            app.shell.indexing.build.live_len(),
            (1024 + i * 4096).min(next)
        );
    }
    // The next batch won't fit the borrowed suffix. Neither its prepared
    // candidates nor a later terminal may leave the mailbox yet.
    assert_eq!(app.shell.indexing.build.borrowed_tail_len(), 32767);
    batch(next, 2);
    let ptr = mailbox.first_prepared_path_for_test().unwrap();
    send(IndexResponse::Finished { request_id, source }).unwrap();
    poll(&mut app);
    assert_eq!(mailbox.first_prepared_path_for_test(), Some(ptr));
    assert!(app.shell.indexing.build.pending_entries.is_empty());
    assert!(app.shell.indexing.pending_finish.is_none());
    assert_eq!(reader.len(), 1024);
    drop(reader);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.indexing.pending_request_id.is_some() || app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
        poll(&mut app);
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.entries.len(), next + 2);
    assert_eq!(
        app.shell.runtime.entries[next]
            .path
            .as_os_str()
            .as_encoded_bytes()
            .as_ptr(),
        ptr
    );
    assert_eq!(
        app.shell.runtime.entries[next + 1].path,
        req.root.join(format!("file-{}", next + 1))
    );
}

#[test]
fn tc_151_prepared_filelist_paired_batches_avoid_excess_candidate_capacity() {
    let (mut app, req, mailbox) = prepared_request("tc-151-cache-capacity");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    mailbox.record_cache_rows(8192).unwrap();
    let mut count = 0;
    for size in [1024, 2048, 2048, 2048, 1024] {
        send(IndexResponse::Batch {
            request_id,
            entries: (count..count + size)
                .map(|i| IndexEntry {
                    path: req.root.join(format!("item-{i}")),
                    kind: EntryKind::filelist_hint(1).unwrap(),
                    kind_known: false,
                })
                .collect(),
        })
        .unwrap();
        count += size;
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
        assert_eq!(app.shell.indexing.build.filtered_len(), count);
    }
    // Starting with 1024 followed by pairs must not grow via 3072, 6144, 12288.
    assert!(
        app.shell
            .indexing
            .build
            .incremental_filtered_entries
            .capacity()
            <= 8192
    );
}

#[test]
fn tc_151_prepared_filelist_pressure_batch_rechecks_policy_after_publication() {
    let (mut app, req, mailbox) = prepared_request("tc-151-pressure-policy");
    let request_id = req.request_id;
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        &req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    let paths: Vec<_> = (0..3072)
        .map(|i| {
            req.root.join(if i % 1024 == 0 {
                format!("hidden-{i}")
            } else {
                format!("visible-{i}")
            })
        })
        .collect();
    send(IndexResponse::Batch {
        request_id,
        entries: paths
            .iter()
            .map(|path| IndexEntry {
                path: path.clone(),
                kind: EntryKind::file(),
                kind_known: false,
            })
            .collect(),
    })
    .unwrap();
    assert!(mailbox.first_prepared_path_for_test().is_some());
    // Policy changed while the worker was ahead. Replay even the first
    // (previously hidden) row in every constituent frame in source order.
    app.shell.ui.ignore_list_enabled = false;
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), paths.len());
    for (i, path) in paths.iter().enumerate() {
        assert_eq!(build.live_entry(i).path(), path);
    }
    assert!(build.incremental_filtered_entries.is_empty());
}

#[test]
fn tc_151_prepared_filelist_dense_candidates_avoid_late_growth() {
    const ROWS: usize = 262_144;
    let (mut app, req, mailbox) = prepared_request("tc-151-dense-reserve");
    let builder = crate::app::index_mailbox::FileListBuilder::new(&mailbox, &req.root).unwrap();
    let build = &mut app.shell.indexing.build;
    build.index.source = IndexSource::FileList(req.root.join("FileList.txt"));
    // Simulate the raw allocation made on the first verified cache batch.
    build.index.entries.reserve_exact(ROWS);
    let row = |name: &str| IndexEntry {
        path: req.root.join(name),
        kind: EntryKind::file(),
        kind_known: false,
    };
    let add = |app: &mut FlistWalkerApp, count: usize, excluded: usize| {
        let mut batch = vec![row("visible"); count];
        batch[..excluded].fill(row("hidden"));
        let prepared = builder.prepare(&batch, || true).unwrap().unwrap();
        assert!(prepared.applicable(app, count));
        prepared.append(app, batch);
    };
    add(&mut app, 1024, 3);
    assert_eq!(
        app.shell
            .indexing
            .build
            .incremental_filtered_entries
            .capacity(),
        2048
    );
    for _ in 0..16 {
        add(&mut app, 2048, 0);
    }
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 33_792);
    assert_eq!(build.filtered_len(), 33_789);
    assert_eq!(build.incremental_filtered_entries.capacity(), ROWS - 3);
    let ptr = build.incremental_filtered_entries.as_ptr();
    for _ in 0..48 {
        add(&mut app, 2048, 0);
    }
    let build = &app.shell.indexing.build;
    assert_eq!(build.incremental_filtered_entries.as_ptr(), ptr);
    assert_eq!(build.live_len(), 132_096);
    assert_eq!(build.filtered_len(), 132_093);
}

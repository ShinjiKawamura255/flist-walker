use super::mailbox_arbitration::prepared_request;
use super::*;
use crate::app::index_mailbox::{Assembly, FileListBuilder, IndexResponseMailbox};

mod loan;
mod progress;
mod ranking;
mod replay;
mod warm;

fn start_cached_filelist(
    app: &FlistWalkerApp,
    req: &IndexRequest,
    mailbox: &Arc<IndexResponseMailbox>,
) -> impl Fn(IndexResponse) -> Result<(), ()> {
    let send = crate::app::index_worker::mailbox_response_sink_for_test(
        req,
        mailbox.clone(),
        app.shell.indexing.latest_request_ids.clone(),
        Arc::new(false.into()),
    );
    send(IndexResponse::Started {
        request_id: req.request_id,
        source: IndexSource::FileList(req.root.join("FileList.txt")),
    })
    .unwrap();
    mailbox.record_cache_rows(131_072).unwrap();
    send
}

fn initial_rows(req: &IndexRequest, hint: u8) -> Vec<IndexEntry> {
    (0..1024)
        .map(|i| IndexEntry {
            path: req.root.join(format!("item-{i}")),
            kind: EntryKind::filelist_hint(hint).unwrap(),
            kind_known: false,
        })
        .collect()
}

#[test]
fn tc_151_prepared_filelist_batch_checks_rule_identity_and_effective_ignore() {
    let (mut app, req, mailbox) = prepared_request("tc-151-prepared-policy");
    let mut rules = crate::ignore_list::IgnoreRules::default();
    rules.root = Some(req.root.clone());
    mailbox.accept_rules(rules).unwrap();
    let _send = start_cached_filelist(&app, &req, &mailbox);
    app.poll_index_response();
    let rows = initial_rows(&req, 1);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let batch = worker.prepare(&rows, || true).unwrap().unwrap();
    assert!(app.shell.runtime.ignore_list_terms.is_empty());
    assert!(batch.applicable(&app, rows.len()));
    app.shell.ui.ignore_list_enabled = false;
    assert!(batch.applicable(&app, rows.len()));
    let original = app.shell.runtime.ignore_list_terms.clone();
    app.shell.runtime.ignore_list_terms = Arc::new((*original).clone());
    assert!(!batch.applicable(&app, rows.len()));
    app.shell.runtime.ignore_list_terms = original;
    app.shell
        .indexing
        .build
        .pending_entries
        .push_back(rows[0].clone());
    assert!(!batch.applicable(&app, rows.len()));
    app.shell.indexing.build.pending_entries.clear();
    assert!(batch.applicable(&app, rows.len()));
    app.shell.indexing.build.entry_kind_cache.hints.has_resolved = true;
    assert!(!batch.applicable(&app, rows.len()));
}

#[test]
fn tc_151_prepared_filelist_checks_capacity_and_restarts_after_partial_page_drop() {
    let (app, req, mailbox) = prepared_request("tc-151-partial-restart");
    let _send = start_cached_filelist(&app, &req, &mailbox);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let entries = initial_rows(&req, 1);
    assert!(Assembly::start(&mailbox, &worker, &entries, 1024, || true)
        .unwrap()
        .is_none());
    let mut sparse = entries.clone();
    for row in &mut sparse[49..] {
        row.path = req.root.join("hidden");
    }
    let partial = Assembly::start(&mailbox, &worker, &sparse, 131_072, || true)
        .unwrap()
        .unwrap();
    assert!(partial.needs_page());
    drop(partial);
    assert!(!mailbox.assembling());
    let restarted = Assembly::start(&mailbox, &worker, &entries, 131_072, || true)
        .unwrap()
        .unwrap();
    assert!(!restarted.needs_page());
    assert!(mailbox.assembling());
}

fn staged_filelist(
    name: &str,
) -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    Assembly,
) {
    let (mut app, req, mailbox) = prepared_request(name);
    mailbox.enable_perf_observation();
    let request_id = req.request_id;
    let send = start_cached_filelist(&app, &req, &mailbox);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let entries = initial_rows(&req, 1);
    let mut job = Assembly::start(&mailbox, &worker, &entries, 131_072, || true)
        .unwrap()
        .unwrap();
    send(IndexResponse::Batch {
        request_id,
        entries,
    })
    .unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1024);
    assert!(app.shell.indexing.build.index.entries.capacity() < 131_072);
    let extra = ["hidden", "needle", "item-0"]
        .into_iter()
        .map(|name| IndexEntry {
            path: req.root.join(name),
            kind: EntryKind::filelist_hint(2).unwrap(),
            kind_known: false,
        })
        .collect::<Vec<_>>();
    let (prepared, extra) = worker.prepare_frame(extra, || true).unwrap();
    assert!(!job.append(prepared, extra).unwrap());
    app.poll_index_response();
    assert_eq!(app.shell.indexing.build.live_len(), 1024);
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1027);
    assert_eq!(app.shell.runtime.total_match_count, 1026);
    assert_eq!(app.shell.runtime.results[0].0, req.root.join("item-0"));
    drop(send);
    (app, req, mailbox, job)
}

#[test]
fn tc_151_prepared_filelist_shares_dense_paths_only_with_the_matching_rows() {
    let (_app, req, mailbox) = prepared_request("tc-151-frame-ownership");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let rows = |keep: usize, short: bool| {
        (0..1024)
            .map(|i| {
                // Repeated names, alternating hints and differing native spelling
                // must remain independent rows in their original order.
                let path = if i >= keep {
                    req.root.join("hidden")
                } else if short {
                    PathBuf::from("f")
                } else {
                    req.root.join(format!(
                        "{}/{}file-{}",
                        "d".repeat(72),
                        if i % 2 == 0 { "./" } else { "" },
                        i % 5
                    ))
                };
                IndexEntry {
                    path,
                    kind: EntryKind::filelist_hint(1 + (i % 2) as u8).unwrap(),
                    kind_known: false,
                }
            })
            .collect::<Vec<_>>()
    };
    let ptr = |p: &Path| p.as_os_str().as_encoded_bytes().as_ptr();
    for (keep, short, share) in [
        (1000, false, true),
        (1, false, false),
        (1024, true, false),
        (0, false, false),
    ] {
        let frame = rows(keep, short);
        let expected: Vec<_> = frame
            .iter()
            .map(|r| (r.path.clone(), r.entry_kind(), ptr(&r.path)))
            .collect();
        let (batch, raw) = worker.prepare_frame(frame, || true).unwrap();
        assert_eq!(raw.len(), 1024);
        assert_eq!(batch.visible.len(), keep);
        for (i, (path, kind, address)) in expected.iter().enumerate() {
            let original = &raw[i];
            assert_eq!(ptr(&original.path), *address);
            assert_eq!(original.path.as_os_str(), path.as_os_str());
            assert_eq!(original.kind, *kind);
            if i < keep {
                let candidate = &batch.visible[i];
                assert_eq!(candidate.path.as_os_str(), path.as_os_str());
                assert_eq!(candidate.kind, *kind);
                assert_eq!(
                    ptr(&candidate.path) == *address,
                    share,
                    "keep={keep}, row={i}"
                );
            }
        }
        drop(raw);
        for (i, candidate) in batch.visible.iter().enumerate() {
            assert_eq!(candidate.path.as_os_str(), expected[i].0.as_os_str());
            assert_eq!(candidate.kind, expected[i].1);
        }
    }
    assert!(worker.prepare_frame(rows(1024, false), || false).is_err());
    assert_eq!(size_of::<Entry>(), size_of::<crate::entry::Entry>());
}

#[test]
fn tc_155_shared_filelist_paths_do_not_merge_search_snapshot_identities() {
    let (_app, req, mailbox) = prepared_request("tc-155-frame-cache");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let rows = (0..1024)
        .map(|i| IndexEntry {
            path: req.root.join(format!("{}-{i}", "name".repeat(20))),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        })
        .collect();
    let (batch, raw) = worker.prepare_frame(rows, || true).unwrap();
    let original = Arc::new(raw);
    let mut candidates = batch.visible;
    candidates.reverse();
    let reversed = Arc::new(candidates);
    let mut cache = crate::search::SearchPrefixCache::default();
    cache.maybe_store(&original, &req.root, true, true, "name", vec![0, 1]);
    assert!(cache
        .lookup_candidates(&reversed, &req.root, true, true, "name2")
        .is_none());
    assert_eq!(
        cache
            .lookup_candidates(&original, &req.root, true, true, "name2")
            .unwrap()
            .as_slice(),
        &[0, 1]
    );
    let weak = Arc::downgrade(&original);
    drop(original);
    assert!(weak.upgrade().is_none());
    assert_eq!(
        reversed[0].path,
        req.root.join(format!("{}-1023", "name".repeat(20)))
    );
    let public = Arc::new(vec![crate::entry::Entry::unknown(req.root.join("name2"))]);
    assert!(cache
        .lookup_candidates(&public, &req.root, true, true, "name2")
        .is_none());
}

#[test]
fn tc_151_prepared_filelist_assembly_reuses_ordered_hints_across_frames_and_split() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-ordered-hints");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let path = |i| match i {
        0 => req.root.join("hidden"),
        1 => req.root.join("needle"),
        _ => req.root.join(format!("path/{i:04}")),
    };
    let row = |i, k| IndexEntry {
        path: path(i),
        kind: EntryKind::filelist_hint(k).unwrap(),
        kind_known: false,
    };
    let code = |i| 1 + (i % 5) as u8;
    for start in [0, 1024] {
        let frame = (start..start + 1024).map(|i| row(i, code(i))).collect();
        let (batch, raw) = worker.prepare_frame(frame, || true).unwrap();
        assert!(!job.append(batch, raw).unwrap());
    }
    // The next frame is ordered internally, but overlaps the previous
    // one. A later spelling of the same path wins, including links.
    let mut tail: Vec<_> = (1536..2560).map(|i| row(i, 5)).collect();
    tail[0].path = req.root.join("path/./1536/");
    let (batch, raw) = worker.prepare_frame(tail, || true).unwrap();
    assert!(!job.append(batch, raw).unwrap());
    transfer_staged_filelist(&mut app, job);
    let build = &app.shell.indexing.build;
    let entries = &build.index.entries;
    let hints = &build.entry_kind_cache.hints;
    assert_eq!(entries.len(), 1027 + 3072);
    assert!(hints.can_filter());
    for split in [0, 1027, 1701, 3075, entries.len()] {
        let (prefix, tail) = entries.split_at(split);
        let get = |p: &std::path::Path| hints.get_split(p, prefix, tail);
        assert_eq!(get(&req.root.join("item-0")), EntryKind::filelist_hint(2));
        assert_eq!(get(&req.root.join("nothing")), None);
        for i in [0, 1, 2, 3, 4, 1023, 1024, 1535, 1536, 2047, 2048, 2559] {
            assert_eq!(
                get(&path(i)),
                EntryKind::filelist_hint(if i >= 1536 { 5 } else { code(i) }),
                "i={i} split={split}"
            );
        }
    }
    assert!(
        hints.hashed_rows() <= 1027 + 1024,
        "do not hash the ordered range again on a later inversion"
    );
}

#[test]
fn tc_151_prepared_filelist_resumes_ordered_hints_after_a_mixed_frame() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-mixed-order");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let path = |i| req.root.join(format!("file-{i:05}"));
    let mut expected = std::collections::HashMap::new();
    for chunk in 0..6 {
        let rows = (0..1024)
            .map(|j| {
                // One inversion inside a frame, a later duplicate at a frame
                // boundary, and newer duplicates in both storage forms.
                let pos = match (chunk, j) {
                    (1, 127) => 2,
                    (3, 0) => 3,
                    (4, 100) => 4,
                    (5, 0) => 2,
                    _ => chunk * 1024 + j,
                };
                let kind = EntryKind::filelist_hint(1 + (chunk % 5) as u8).unwrap();
                expected.insert(path(pos), kind);
                IndexEntry {
                    path: path(pos),
                    kind,
                    kind_known: false,
                }
            })
            .collect();
        let (batch, rows) = worker.prepare_frame(rows, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
    }
    transfer_staged_filelist(&mut app, job);
    let build = &app.shell.indexing.build;
    let entries = &build.index.entries;
    let hints = &build.entry_kind_cache.hints;
    assert_eq!(entries.len(), 1027 + 6 * 1024);
    for split in [0, 1027, 3077, 4444, entries.len()] {
        let (prefix, tail) = entries.split_at(split);
        for (path, kind) in &expected {
            assert_eq!(
                hints.get_split(path, prefix, tail),
                Some(*kind),
                "{path:?} at {split}"
            );
        }
        assert_eq!(hints.get_split(&path(99999), prefix, tail), None);
    }
    assert!(
        hints.hashed_rows() <= 1027 + 2 * 1024,
        "only the two interrupted frames need hash keys"
    );
}

#[test]
fn tc_151_prepared_filelist_limits_failed_order_checks_independently_of_runs() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-unordered-stream");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    for chunk in 0..9 {
        let mut rows = (0..32)
            .map(|i| IndexEntry {
                path: req.root.join(format!("mixed-{chunk}-{i:02}")),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .collect::<Vec<_>>();
        if chunk < 8 {
            rows.swap(30, 31);
        }
        let (batch, rows) = worker.prepare_frame(rows, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
    }
    transfer_staged_filelist(&mut app, job);
    let build = &app.shell.indexing.build;
    let hints = &build.entry_kind_cache.hints;
    assert_eq!(hints.hashed_rows(), hints.len());
    assert_eq!(
        hints.get(&req.root.join("mixed-8-31"), &build.index.entries),
        EntryKind::filelist_hint(1)
    );
}

#[test]
fn tc_151_prepared_filelist_assembly_transfers_order_hints_and_latest_search() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-query");
    app.shell.runtime.query_state.query = "old".into();
    app.update_results();
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!app.shell.search.in_progress());
    assert!(app.shell.indexing.search_resume_pending);
    assert!(!app.row_activation_enabled());
    assert!(!app.selection_activation_enabled());
    let deadline = Instant::now() + Duration::from_secs(5);
    transfer_staged_filelist(&mut app, job);
    assert!(!mailbox.assembling());
    let observation = mailbox.perf_observation();
    assert_eq!(observation.batches, 1);
    assert_eq!(observation.entries_emitted, 1027);
    let build = &app.shell.indexing.build;
    assert!(build.index.entries.capacity() >= 131_072);
    assert_eq!(build.live_len(), 1027);
    assert_eq!(build.filtered_len(), 1026);
    assert_eq!(build.live_entry(1024).path, req.root.join("hidden"));
    assert_eq!(build.filtered_entry(1024).path, req.root.join("needle"));
    assert_eq!(
        build
            .entry_kind_cache
            .hints
            .get(&req.root.join("item-0"), &build.index.entries),
        EntryKind::filelist_hint(2)
    );
    assert_eq!(app.shell.indexing.last_search_snapshot_len, 1026);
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
fn tc_151_prepared_filelist_assembly_dispatches_ready_search_at_end_of_input_frame() {
    let (mut app, req, mailbox, job) = staged_filelist("tc-151-assembly-frame");
    let (search_tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = search_tx;
    let ctx = eframe::egui::Context::default();
    app.shell.runtime.query_state.query = "old".into();
    app.update_results();
    // No ready arrays yet. The frame must complete without waiting.
    let _ = ctx.run_ui(Default::default(), |ui| app.run_ui_frame(ui));
    assert!(searches.try_recv().is_err());
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    thread::scope(|scope| {
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = scope.spawn(move || {
            // finish calls current outside the mailbox lock, after publishing.
            let signaled = std::cell::Cell::new(false);
            job.finish(|| {
                if !signaled.replace(true) {
                    ready_tx.send(()).unwrap();
                    done_rx.recv_timeout(Duration::from_secs(5)).is_ok()
                } else {
                    true
                }
            })
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let _ = ctx.run_ui(Default::default(), |ui| app.run_ui_frame(ui));
        done_tx.send(()).unwrap();
        let search = searches
            .try_recv()
            .expect("dispatch without another update cycle");
        assert_eq!(search.query, "needle");
        assert_eq!(search.entries.len(), 1026);
        assert_eq!(search.entries[1024].path(), req.root.join("needle"));
        assert!(worker.join().unwrap().unwrap().is_none());
    });
    assert!(!mailbox.assembling());
    app.poll_index_response();
    assert!(searches.try_recv().is_err());
}

fn append_packed_frame(
    job: &mut Assembly,
    worker: &FileListBuilder,
    root: &std::path::Path,
) -> bool {
    let rows = packed_test_entries((0..1024).map(|row| root.join(format!("sample-{row:04}"))));
    let (batch, rows) = worker.prepare_packed(rows, || true).unwrap();
    job.append(batch, rows).unwrap()
}

fn packed_test_entries(paths: impl Iterator<Item = std::path::PathBuf>) -> Vec<Entry> {
    use crate::app::catalog_entry::{FrameText, PackedPath};
    let mut text = FrameText::new();
    let mut offsets = Vec::new();
    for path in paths {
        let start = text.len() as u32;
        #[cfg(unix)]
        text.extend_from_slice(path.as_os_str().as_encoded_bytes());
        #[cfg(windows)]
        text.push_str(path.to_str().unwrap());
        offsets.push(start..text.len() as u32);
    }
    let text = Arc::new(text);
    offsets
        .into_iter()
        .map(|bytes| {
            Entry::packed(
                PackedPath {
                    text: Arc::clone(&text),
                    bytes,
                },
                EntryKind::filelist_hint(1),
            )
        })
        .collect()
}

fn transfer_staged_filelist(app: &mut FlistWalkerApp, job: Assembly) {
    assert!(finish_staged_filelist(app, job).is_none());
}

fn finish_staged_filelist(
    app: &mut FlistWalkerApp,
    job: Assembly,
) -> Option<(crate::app::tab_state::ReplayRows, usize)> {
    let deadline = Instant::now() + Duration::from_secs(5);
    thread::scope(|scope| {
        let worker = scope.spawn(|| job.finish(|| true));
        while !worker.is_finished() {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            thread::yield_now();
        }
        worker.join().unwrap().unwrap()
    })
}

#[test]
fn tc_151_prepared_filelist_assembly_preserves_a_shown_only_sort() {
    let (mut app, _req, _mailbox, job) = staged_filelist("tc-151-assembly-shown");
    app.set_result_sort_scope(ResultSortScope::ShownResults);
    app.set_result_sort_mode(ResultSortMode::NameDesc);
    let sorted = app.shell.runtime.results.clone();
    assert_eq!(sorted.len(), 50);
    app.poll_index_response();
    transfer_staged_filelist(&mut app, job);
    assert!(!app.shell.search.in_progress());
    assert_eq!(app.shell.indexing.build.live_len(), 1027);
    assert_eq!(app.shell.runtime.results, sorted);
    assert!(app.row_activation_enabled());
}

fn dense_search_frame(
    job: &mut Assembly,
    worker: &FileListBuilder,
    root: &std::path::Path,
) -> bool {
    let rows = (0..1024)
        .map(|i| IndexEntry {
            path: root.join(format!("keep-{i}")),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        })
        .collect();
    let (batch, rows) = worker.prepare_frame(rows, || true).unwrap();
    job.append(batch, rows).unwrap()
}

fn unfiltered_filelist(
    name: &str,
) -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    Assembly,
    FileListBuilder,
) {
    let (mut app, req, mailbox) =
        super::mailbox_arbitration::prepared_request_with_ignore(name, false);
    mailbox.enable_perf_observation();
    let request_id = req.request_id;
    let send = start_cached_filelist(&app, &req, &mailbox);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let entries = initial_rows(&req, 2);
    let mut job = Assembly::start(&mailbox, &worker, &entries, 131_072, || true)
        .unwrap()
        .unwrap();
    send(IndexResponse::Batch {
        request_id,
        entries,
    })
    .unwrap();
    drop(send);
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    assert_eq!(app.shell.runtime.total_match_count, 2048);
    (app, req, mailbox, job, worker)
}

fn dense_filelist(
    name: &str,
) -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    Assembly,
    FileListBuilder,
) {
    let (mut app, req, mailbox, mut job) = staged_filelist(name);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    for _ in 0..20 {
        assert!(!dense_search_frame(&mut job, &worker, &req.root));
    }
    app.poll_index_response();
    (app, req, mailbox, job, worker)
}

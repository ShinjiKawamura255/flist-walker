use super::mailbox_arbitration::prepared_request;
use super::*;
use crate::app::index_mailbox::{Assembly, FileListBuilder, IndexResponseMailbox};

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
fn tc_151_prepared_filelist_assembly_fills_sparse_pages_without_skipping_rows() {
    let (mut app, req, mailbox) = prepared_request("tc-151-sparse-page");
    let request_id = req.request_id;
    let send = start_cached_filelist(&app, &req, &mailbox);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let rows = |start: usize, first: usize| {
        (start..start + 1024)
            .map(|n| IndexEntry {
                path: req.root.join(if n < first {
                    format!("hidden-{n}")
                } else {
                    format!("file-{n}")
                }),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .collect::<Vec<_>>()
    };
    let initial = rows(0, 999);
    let mut job = Assembly::start(&mailbox, &worker, &initial, 131_072, || true)
        .unwrap()
        .unwrap();
    send(IndexResponse::Batch {
        request_id,
        entries: initial,
    })
    .unwrap();
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(app.shell.runtime.total_match_count, 25);
    assert_eq!(app.shell.runtime.results.len(), 25);
    assert!(app.shell.indexing.build.index.entries.capacity() < 131_072);

    let next = rows(1024, 1050);
    let batch = worker.prepare(&next, || true).unwrap().unwrap();
    assert!(!job.append(batch, next.clone()).unwrap());
    // The producer can get here while the second GUI batch is in transit.
    app.poll_index_response();
    assert_eq!(entries_count_from_status(&app.status_line_text()), 1024);
    assert_eq!(app.shell.runtime.total_match_count, 25);
    assert!(!job.stop_requested());
    send(IndexResponse::Batch {
        request_id,
        entries: next,
    })
    .unwrap();
    let tail = rows(2048, 0);
    let batch = worker.prepare(&tail, || true).unwrap().unwrap();
    assert!(!job.append(batch, tail).unwrap());
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(app.shell.indexing.build.live_len(), 2048);
    assert_eq!(entries_count_from_status(&app.status_line_text()), 3072);
    assert_eq!(app.shell.runtime.total_match_count, 2047);
    assert_eq!(app.shell.runtime.results.len(), 50);
    assert_eq!(app.shell.runtime.results[24].0, req.root.join("file-1023"));
    assert_eq!(app.shell.runtime.results[25].0, req.root.join("file-1050"));
    transfer_staged_filelist(&mut app, job);
    assert_eq!(app.shell.indexing.build.live_len(), 3072);
    assert_eq!(app.shell.indexing.build.filtered_len(), 2047);
    assert_eq!(
        app.shell.indexing.build.filtered_entry(2046).path,
        req.root.join("file-3071")
    );
    assert!(!mailbox.assembling());

    // A long excluded run must not keep cloning batches without bound.
    let hidden = rows(0, usize::MAX);
    let mut sparse = Assembly::start(&mailbox, &worker, &hidden, 131_072, || true)
        .unwrap()
        .unwrap();
    for n in 2..=4 {
        let batch = worker.prepare(&hidden, || true).unwrap().unwrap();
        assert!(!sparse.append(batch, hidden.clone()).unwrap());
        assert_eq!(sparse.needs_page(), n < 4);
    }
    assert_eq!(mailbox.assembly_progress_for_test(), Some((4096, 0)));
}

fn staged_sparse_prefix(
    initial: usize,
) -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    Assembly,
) {
    let (mut app, req, mailbox) = prepared_request("tc-151-sparse-entries");
    let request_id = req.request_id;
    let send = start_cached_filelist(&app, &req, &mailbox);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let frame = |chunk: usize, accepted: usize| {
        (0..1024)
            .map(|i| IndexEntry {
                path: req.root.join(format!(
                    "{}-{chunk}-{i}",
                    if i < accepted { "item" } else { "hidden" }
                )),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .collect::<Vec<_>>()
    };
    let first = frame(0, initial);
    let mut job = Assembly::start(&mailbox, &worker, &first, 131_072, || true)
        .unwrap()
        .unwrap();
    send(IndexResponse::Batch {
        request_id,
        entries: first,
    })
    .unwrap();
    for i in 1..4 {
        let rows = frame(i, 0);
        let batch = worker.prepare(&rows, || true).unwrap().unwrap();
        assert!(!job.append(batch, rows.clone()).unwrap());
        send(IndexResponse::Batch {
            request_id,
            entries: rows,
        })
        .unwrap();
    }
    assert!(!job.needs_page());
    app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
    assert_eq!(app.shell.runtime.results.len(), initial);
    (app, req, mailbox, job)
}

fn staged_sparse_page() -> (
    FlistWalkerApp,
    IndexRequest,
    Arc<IndexResponseMailbox>,
    Assembly,
) {
    let (mut app, req, mailbox, mut job) = staged_sparse_prefix(2);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    for (chunk, retained, total) in [(4, 0, 2), (5, 13, 15), (6, 1024, 1039), (7, 100, 1139)] {
        let rows = packed_test_entries((0..1024).map(|i| {
            req.root.join(format!(
                "{}-{chunk}-{i}",
                if i < retained { "item" } else { "hidden" }
            ))
        }));
        let (batch, rows) = worker.prepare_packed(rows, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
        app.poll_index_response();
        assert_eq!(app.shell.indexing.build.live_len(), 4096);
        assert_eq!(app.shell.indexing.build.filtered_len(), 2);
        assert_eq!(app.shell.runtime.total_match_count, total);
        assert_eq!(app.shell.runtime.results.len(), total.min(50));
        assert_eq!(
            entries_count_from_status(&app.status_line_text()),
            (chunk + 1) * 1024
        );
    }
    let page = &app.shell.runtime.results;
    assert_eq!(page[1].0, req.root.join("item-0-1"));
    assert_eq!(page[2].0, req.root.join("item-5-0"));
    assert_eq!(page[49].0, req.root.join("item-6-34"));

    (app, req, mailbox, job)
}

#[test]
fn tc_151_prepared_filelist_sparse_page_fills_during_an_active_search() {
    for initial in [2, 0] {
        let (mut app, req, mailbox, mut job) = staged_sparse_prefix(initial);
        let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.poll_index_response();
        let until = Instant::now() + Duration::from_secs(5);
        while app.shell.search.in_progress() {
            assert!(Instant::now() < until);
            app.poll_search_response();
            thread::yield_now();
        }
        assert_eq!(app.shell.runtime.results.len(), 50);
        assert_eq!(app.shell.runtime.total_match_count, 1024);
        app.shell.runtime.set_current_row(Some(9));
        app.shell.runtime.begin_query_selection();
        app.shell.runtime.query_state.query.clear();
        app.update_results();
        let check = |app: &FlistWalkerApp| {
            assert_eq!(app.shell.runtime.current_row, Some(9));
            assert_eq!(app.shell.runtime.results.len(), 50);
            assert_eq!(app.shell.runtime.total_match_count, 1024 + initial);
            assert_eq!(
                app.shell.runtime.results[initial].0,
                req.root.join("sample-0000")
            );
        };
        check(&app);
        app.poll_index_response();
        check(&app);
        if initial == 0 {
            transfer_staged_filelist(&mut app, job);
        } else {
            mailbox.decline_assembly();
            let (replay, sent) = job.finish(|| true).unwrap().unwrap();
            assert_eq!(sent, 4096);
            let entries = replay
                .into_rows()
                .skip(sent)
                .map(|entry| IndexEntry {
                    kind: entry.kind.unwrap(),
                    path: entry.into_path(),
                    kind_known: false,
                })
                .collect();
            mailbox
                .try_publish(IndexResponse::Batch {
                    request_id: req.request_id,
                    entries,
                })
                .unwrap();
            app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
            assert_eq!(app.shell.indexing.build.live_len(), 5120);
        }
        check(&app);
        assert!(app.shell.indexing.build.assembly_page.is_none());
    }
}

#[test]
fn tc_151_prepared_filelist_sparse_page_uses_latest_hint_for_sorted_duplicates() {
    let (mut app, req, mailbox, mut job) = staged_sparse_prefix(2);
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let path = req.root.join("item-0-0x");
    let duplicate = req.root.join("item-0-1");
    let rows = (0..1024)
        .map(|i| IndexEntry {
            path: match i {
                0 | 1 => path.clone(),
                2 => duplicate.clone(),
                _ => req.root.join(format!("hidden-{i}")),
            },
            kind: EntryKind::filelist_hint(if i == 0 { 1 } else { 2 }).unwrap(),
            kind_known: false,
        })
        .collect();
    let (batch, rows) = worker.prepare_frame(rows, || true).unwrap();
    assert!(!job.append(batch, rows).unwrap());
    app.poll_index_response();
    assert_eq!(app.shell.runtime.results.len(), 5);
    app.set_result_sort_scope(ResultSortScope::ShownResults);
    app.set_result_sort_mode(ResultSortMode::NameDesc);
    for row in &app.shell.runtime.results[2..4] {
        assert_eq!(row.0, path);
        assert_eq!(app.assembly_page_hint(&row.0), EntryKind::filelist_hint(2));
    }
    assert_eq!(
        app.assembly_page_hint(&duplicate),
        EntryKind::filelist_hint(2)
    );
}

#[test]
fn tc_151_prepared_filelist_sparse_page_replays_only_unsent_frames_without_losing_selection() {
    let (mut app, req, mailbox, job) = staged_sparse_page();
    let request_id = req.request_id;
    let page = app.shell.runtime.results.clone();
    mailbox.decline_assembly();
    let (replay, sent) = job.finish(|| true).unwrap().unwrap();
    assert_eq!(sent, 4096);
    let rows = replay.into_rows().skip(sent).collect::<Vec<_>>();
    assert_eq!(rows.len(), 4096);
    assert_eq!(rows[0].path, req.root.join("hidden-4-0"));
    assert_eq!(rows[1024].path, req.root.join("item-5-0"));
    assert_eq!(rows.last().unwrap().path, req.root.join("hidden-7-1023"));
    app.shell.runtime.set_current_row(Some(9));
    for batch in rows.chunks(1024) {
        mailbox
            .try_publish(IndexResponse::Batch {
                request_id,
                entries: batch
                    .iter()
                    .map(|row| IndexEntry {
                        path: row.path.to_path_buf(),
                        kind: row.kind.unwrap(),
                        kind_known: false,
                    })
                    .collect(),
            })
            .unwrap();
        app.poll_index_response_with_budget_for_test(Duration::from_secs(1));
        assert_eq!(
            app.shell.runtime.results.len(),
            50,
            "replayed only part of the prefix"
        );
        assert_eq!(app.shell.runtime.total_match_count, 1139);
        assert_eq!(app.shell.runtime.results, page);
        assert_eq!(app.shell.runtime.current_row, Some(9));
    }
    assert_eq!(app.shell.indexing.build.filtered_len(), 1139);
}

#[test]
fn tc_151_prepared_filelist_sparse_page_keeps_selection_when_edited_back_to_empty() {
    let (mut app, _req, _mailbox, job) = staged_sparse_page();
    let page = app.shell.runtime.results.clone();
    // An ordinary query edit back to empty preserves the selected
    // row. Do not publish the shorter mirrored prefix even once.
    app.shell.runtime.set_current_row(Some(9));
    app.shell.runtime.begin_query_selection();
    assert!(app.try_publish_live_empty_query_results(false));
    assert_eq!(app.shell.runtime.current_row, Some(9));
    assert_eq!(app.shell.runtime.results, page);
    assert_eq!(app.shell.runtime.total_match_count, 1139);
    transfer_staged_filelist(&mut app, job);
    assert_eq!(app.shell.indexing.build.live_len(), 8192);
    assert_eq!(app.shell.indexing.build.filtered_len(), 1139);
    assert_eq!(app.shell.runtime.results, page);
}

#[test]
fn tc_151_prepared_filelist_sparse_page_respects_sorted_row_and_policy_change() {
    let (mut app, req, _mailbox, job) = staged_sparse_page();
    let path = &req.root.join("item-6-34");
    assert_eq!(app.assembly_page_hint(path), EntryKind::filelist_hint(1));
    app.shell.runtime.result_sort_mode = ResultSortMode::NameDesc;
    assert_eq!(app.assembly_page_hint(path), EntryKind::filelist_hint(1));
    assert_eq!(app.assembly_page_hint(&req.root.join("missing")), None);
    app.shell.runtime.result_sort_mode = ResultSortMode::Score;
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["item".to_string()].into());
    assert!(!app.try_publish_live_empty_query_results(true));
    assert_eq!(app.assembly_page_hint(path), None);
    app.poll_index_response();
    assert!(job.stop_requested());
}

#[test]
fn tc_151_prepared_filelist_sparse_page_follows_the_warm_tab_only() {
    let (mut app, req, _mailbox, job) = staged_sparse_page();
    let page = app.shell.runtime.results.clone();
    app.shell.runtime.set_current_row(Some(9));
    app.create_new_tab();
    transfer_staged_filelist(&mut app, job);
    assert_ne!(app.current_tab_id(), Some(req.tab_id));
    assert_ne!(app.shell.runtime.results, page);
    app.switch_to_tab_index(0);
    assert_eq!(app.current_tab_id(), Some(req.tab_id));
    assert_eq!(app.shell.runtime.results, page);
    assert_eq!(app.shell.runtime.current_row, Some(9));
    assert_eq!(app.shell.indexing.build.live_len(), 8192);
    assert_eq!(app.shell.indexing.build.filtered_len(), 1139);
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

#[test]
fn tc_151_prepared_filelist_packed_loan_handles_a_nearly_full_candidate_array() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-packed-early-loan");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let reading = searches.try_recv().unwrap();
    assert_eq!(reading.entries.len(), 3074);
    assert!(
        reading.entries.capacity() - reading.entries.len()
            >= crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES
    );
    assert!(mailbox.assembling());
    assert!(!job.stop_requested());
    assert_eq!(reading.entries[1024].path(), req.root.join("needle"));
    // The early reservation only guaranteed room for an ordinary tail.
    // It must still transfer without replay when the reader stays busy.
    for _ in 0..crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES / 1024 {
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
    }
    let expected = reading.entries.len() + crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES;
    transfer_staged_filelist(&mut app, job);
    assert!(app.shell.indexing.build.search_prefix_in_use());
    drop(reading);
    assert!(app.shell.indexing.build.try_join_search_prefix());
    assert_eq!(app.shell.indexing.build.filtered_len(), expected);
}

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
    let deadline = Instant::now() + Duration::from_secs(5);
    let (raw, sent) = thread::scope(|scope| {
        let w = scope.spawn(|| job.finish(|| true));
        while !w.is_finished() {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            thread::yield_now();
        }
        w.join()
            .unwrap()
            .unwrap()
            .expect("replay only the unsent rows")
    });
    assert_eq!(sent, 1024);
    assert_eq!(raw.into_rows().count(), 3075);
    let index = &app.shell.tabs.get(0).unwrap().index_state;
    assert_eq!(index.build.live_len(), sent);
    assert!(index.build.accepted_filelist.is_none());
    assert!(app.shell.runtime.all_entries.is_empty());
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

fn transfer_staged_filelist(app: &mut FlistWalkerApp, job: Assembly) {
    let deadline = Instant::now() + Duration::from_secs(5);
    thread::scope(|scope| {
        let worker = scope.spawn(|| job.finish(|| true));
        while !worker.is_finished() {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            thread::yield_now();
        }
        assert!(worker.join().unwrap().unwrap().is_none());
    });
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

#[test]
fn tc_151_prepared_filelist_assembly_lends_filtered_candidates() {
    let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-assembly-lend");
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!app.row_activation_enabled());
    app.poll_index_response();
    assert!(
        !dense_search_frame(&mut job, &worker, &req.root),
        "continue assembling during search"
    );
    app.poll_index_response();
    assert_eq!(
        app.shell.indexing.last_search_snapshot_len,
        1026 + 21 * 1024
    );
    assert!(mailbox.assembling());
    assert_eq!(app.shell.indexing.build.live_len(), 1024);
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < deadline);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.results[0].0, req.root.join("needle"));
    assert!(app.row_activation_enabled());
    assert_eq!(
        entries_count_from_status(&app.status_line_text()),
        1027 + 22 * 1024
    );
    // The match lives beyond the GUI seed, but its first paint must
    // already carry its saved kind. A live check still takes precedence.
    let draw = |app: &mut FlistWalkerApp| {
        let ctx = eframe::egui::Context::default();
        let out = ctx.run_ui(Default::default(), |ui| {
            crate::app::render_panels::render_results_list(app, ui)
        });
        out.shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                eframe::egui::Shape::Text(t) if t.galley.text().contains("needle") => {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let label = draw(&mut app);
    assert!(label.contains("DIR  needle"), "{label}");
    app.set_entry_kind(&req.root.join("needle"), EntryKind::file());
    assert!(draw(&mut app).contains("FILE needle"));
    transfer_staged_filelist(&mut app, job);
    let build = &app.shell.indexing.build;
    assert_eq!(build.live_len(), 1027 + 22 * 1024);
    assert_eq!(build.filtered_len(), 1026 + 22 * 1024);
    assert_eq!(build.filtered_entry(1024).path(), req.root.join("needle"));
    assert_eq!(
        build.filtered_entry(build.filtered_len() - 1).path(),
        req.root.join("keep-1023")
    );
    assert_eq!(mailbox.perf_observation().batches, 1);
    assert!(!app.shell.search.in_progress());
}

#[test]
fn tc_151_prepared_filelist_assembly_bounds_the_loan_and_includes_the_tail_on_edit() {
    const LIMIT: usize = crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES;
    let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-assembly-edit");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let first = searches.try_recv().unwrap();
    let original = first.entries.as_ptr();
    let n = first.entries.len();
    for _ in 0..LIMIT / 1024 {
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!dense_search_frame(&mut job, &worker, &req.root));
    }
    // A superseding generation interrupts even a reader that never releases.
    assert!(job.wait_for_room(1, || false).is_err());
    app.poll_index_response();
    assert_eq!(
        entries_count_from_status(&app.status_line_text()),
        n + 1 + LIMIT
    );
    app.shell.runtime.query_state.query = "keep".into();
    app.update_results();
    assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert!(!app.row_activation_enabled());
    assert!(!job.wait_for_room(1, || true).unwrap());
    assert!(job.stop_requested());
    assert!(searches.try_recv().is_err());
    drop(first);
    transfer_staged_filelist(&mut app, job);
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.entries.as_ptr(), original);
    assert_eq!(latest.entries.len(), n + LIMIT);
    assert_eq!(latest.query, "keep");
    assert!(searches.try_recv().is_err());
    assert_eq!(mailbox.perf_observation().batches, 1);
}

#[test]
fn tc_151_prepared_filelist_assembly_replays_only_raw_rows_when_loan_is_demoted() {
    let (mut app, req, _mailbox, mut job, worker) = dense_filelist("tc-151-assembly-demote-loan");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    let reading = searches.try_recv().unwrap();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.create_new_tab();
    assert_ne!(app.current_tab_id(), Some(req.tab_id));
    assert!(job.stop_requested());
    let (rows, sent) = job.finish(|| true).unwrap().unwrap();
    let rows: Vec<_> = rows.into_rows().collect();
    assert_eq!(rows.len(), 1027 + 22 * 1024);
    assert_eq!(sent, 1024);
    assert_eq!(rows[sent].path(), req.root.join("hidden"));
    assert_eq!(reading.entries[1024].path(), req.root.join("needle"));
    assert_ne!(
        entries_count_from_status(&app.status_line_text()),
        rows.len()
    );
}

#[test]
fn tc_151_prepared_filelist_assembly_does_not_dispatch_an_obsolete_loan() {
    let (mut app, req, _mailbox, mut job, worker) = dense_filelist("tc-151-assembly-latest");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    // Another edit before the frame polls the offer must cover both arrivals.
    app.shell.runtime.query_state.query = "keep".into();
    app.update_results();
    app.poll_index_response();
    assert!(job.stop_requested());
    assert!(searches.try_recv().is_err());
    transfer_staged_filelist(&mut app, job);
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.query, "keep");
    assert_eq!(latest.entries.len(), 1026 + 22 * 1024);
    assert!(searches.try_recv().is_err());
}

#[test]
fn tc_151_prepared_filelist_packed_reedit_lends_latest_prefix_without_flushing() {
    for dispatched in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-reedit");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "keep".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        let first = dispatched.then(|| {
            app.resume_ready_filelist_search();
            searches.try_recv().unwrap()
        });
        // A complete run and a filtered tail arrive before the next edit.
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        let extra = ["last", "hidden", "last"].map(|name| IndexEntry {
            path: req.root.join(name),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        });
        let (batch, rows) = worker.prepare_frame(extra.to_vec(), || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
        app.shell.runtime.query_state.query = "last".into();
        app.update_results();
        if let Some(first) = &first {
            assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
            assert!(matches!(
                app.shell.search.route_response(first.request_id),
                SearchResponseRoute::Stale
            ));
        }
        // Even if the input landed after the worker's last room check,
        // never dispatch the previous snapshot or abandon assembly.
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        assert!(!app.row_activation_enabled());
        assert!(searches.try_recv().is_err());
        let before = 1026 + 22 * 1024;
        assert_eq!(
            entries_count_from_status(&app.status_line_text()),
            before + 1024 + 4
        );
        let original = first.as_ref().map(|r| r.entries.as_ptr());
        drop(first);
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let next = searches.try_recv().unwrap();
        assert_eq!(next.query, "last");
        assert!(original.is_none_or(|ptr| ptr == next.entries.as_ptr()));
        assert_eq!(next.entries.len(), before + 2 + 2 * 1024);
        assert_eq!(
            next.entries[before - 1].path(),
            req.root.join("sample-1023")
        );
        assert_eq!(next.entries[before].path(), req.root.join("last"));
        assert_eq!(next.entries[before + 1].path(), req.root.join("last"));
        assert_eq!(
            next.entries[before + 2].path(),
            req.root.join("sample-0000")
        );
        assert!(!job.stop_requested());
        drop(next);
        transfer_staged_filelist(&mut app, job);
        assert_eq!(mailbox.perf_observation().batches, 1);
        assert!(searches.try_recv().is_err());
    }
}

#[test]
fn tc_151_prepared_filelist_packed_reedit_can_clear_or_switch_before_reader_returns() {
    for switch in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-reedit-tab");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "keep".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let old = searches.try_recv().unwrap();
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        assert!(!app.row_activation_enabled());
        if switch {
            app.create_new_tab();
            assert_ne!(app.current_tab_id(), Some(req.tab_id));
        } else {
            app.shell.runtime.query_state.query.clear();
            app.update_results();
            app.poll_index_response();
            assert_eq!(
                app.shell.runtime.total_match_count,
                old.entries.len() + 1024
            );
        }
        assert!(matches!(
            app.shell.search.route_response(old.request_id),
            SearchResponseRoute::Stale
        ));
        let count = old.entries.len() + 2048;
        drop(old);
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        transfer_staged_filelist(&mut app, job);
        assert!(searches.try_recv().is_err());
        if switch {
            app.switch_to_tab_index(0);
            assert_eq!(app.current_tab_id(), Some(req.tab_id));
            app.poll_index_response();
            let current = searches.try_recv().unwrap();
            assert_eq!(current.query, "sample");
            assert_eq!(current.entries.len(), count);
            assert!(!app.row_activation_enabled());
        } else {
            assert_eq!(app.shell.runtime.total_match_count, count);
            assert_eq!(app.shell.runtime.results[0].0, req.root.join("item-0"));
        }
        assert_eq!(mailbox.perf_observation().batches, 1);
    }
}

#[test]
fn tc_151_prepared_filelist_assembly_does_not_wait_for_another_frame_on_an_idle_pipe() {
    let (mut app, _, _, job, _) = dense_filelist("tc-151-assembly-lend-idle");
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    // The idle-pipe flush has no further rows on which to offer a prefix.
    assert!(job.stop_requested());
    transfer_staged_filelist(&mut app, job);
    assert_eq!(
        app.shell.indexing.last_search_snapshot_len,
        1026 + 20 * 1024
    );
}

#[test]
fn tc_151_prepared_filelist_assembly_clearing_a_query_restores_all_counts() {
    let (mut app, req, _, mut job, worker) = dense_filelist("tc-151-assembly-clear");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    let old = searches.try_recv().unwrap();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.shell.runtime.query_state.query.clear();
    app.update_results();
    app.poll_index_response();
    assert!(old.cancel.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(
        entries_count_from_status(&app.status_line_text()),
        1027 + 22 * 1024
    );
    assert_eq!(app.shell.runtime.total_match_count, 1026 + 22 * 1024);
    assert_eq!(app.shell.runtime.results[0].0, req.root.join("item-0"));
    assert!(!job.stop_requested());
    drop(old);
    assert!(job.wait_for_room(1024, || true).unwrap());
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    transfer_staged_filelist(&mut app, job);
    assert_eq!(app.shell.runtime.total_match_count, 1026 + 23 * 1024);
    assert!(searches.try_recv().is_err());
}

#[test]
fn tc_151_prepared_filelist_assembly_searches_the_tail_once_after_an_empty_page() {
    let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-assembly-miss");
    let path = req.root.join("last-only");
    app.shell.indexing.perf_observe_aux = true;
    app.shell.runtime.query_state.query = "last-only".into();
    app.update_results();
    assert!(!dense_search_frame(&mut job, &worker, &req.root));
    app.poll_index_response();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < deadline);
        app.poll_search_response();
        thread::yield_now();
    }
    assert!(app.shell.runtime.results.is_empty());
    assert_eq!(app.shell.indexing.perf_search_bindings.len(), 1);
    let (batch, rows) = worker
        .prepare_frame(
            vec![IndexEntry {
                path: path.clone(),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            }],
            || true,
        )
        .unwrap();
    assert!(!job.append(batch, rows).unwrap());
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
        assert!(Instant::now() < deadline, "terminal did not settle");
        app.poll_search_response();
        app.poll_active_entry_filter();
        app.poll_index_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.results[0].0, path);
    let dispatches = app
        .shell
        .indexing
        .perf_search_bindings
        .iter()
        .map(|d| d.candidates)
        .collect::<Vec<_>>();
    assert_eq!(dispatches, [1026 + 21 * 1024, 1027 + 21 * 1024]);
}

fn transfer_unclaimed_filelist(app: &mut FlistWalkerApp, job: Assembly) {
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let wait = scope.spawn(move || {
            job.finish(|| {
                let _ = tx.send(());
                true
            })
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.resume_ready_filelist_search();
        assert!(wait.join().unwrap().unwrap().is_none());
    });
}

#[test]
fn tc_151_prepared_filelist_assembly_searches_an_unclaimed_loan_at_handoff() {
    let (mut app, req, _, mut job, worker) = dense_filelist("tc-151-assembly-unclaimed");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    for _ in 0..2 {
        assert!(!dense_search_frame(&mut job, &worker, &req.root));
    }
    assert!(searches.try_recv().is_err());
    transfer_unclaimed_filelist(&mut app, job);
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.query, "needle");
    assert_eq!(latest.entries.len(), 1026 + 22 * 1024);
    assert!(searches.try_recv().is_err());
}

#[test]
fn tc_151_prepared_filelist_assembly_continues_packed_rows_while_reader_is_busy() {
    let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-run");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let first = searches.try_recv().unwrap();
    let start = first.entries.len();
    let allocation = first.entries.as_ptr();
    // More than the ordinary pending limit, while the full search snapshot
    // is still in use. The index owns the only copy of these packed rows.
    for _ in 0..40 {
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
    }
    // A later partial frame must keep its exclusions and its original order.
    let additional = ["last", "hidden", "last"]
        .map(|name| IndexEntry {
            path: req.root.join(name),
            kind: EntryKind::filelist_hint(1).unwrap(),
            kind_known: false,
        })
        .to_vec();
    let (batch, rows) = worker.prepare_frame(additional, || true).unwrap();
    assert!(!job.append(batch, rows).unwrap());
    app.poll_index_response();
    let total = start + 40 * 1024 + 2;
    assert_eq!(
        mailbox.assembly_progress_for_test(),
        Some((total + 2, total))
    );
    assert_eq!(
        entries_count_from_status(&app.status_line_text()),
        total + 2
    );
    assert_eq!(first.entries.len(), start);
    app.shell.runtime.query_state.query = "last".into();
    app.update_results();
    assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
    drop(first);
    transfer_staged_filelist(&mut app, job);
    let next = searches.try_recv().unwrap();
    assert_eq!(next.entries.as_ptr(), allocation);
    assert_eq!(next.entries.len(), total);
    assert_eq!(next.entries[start].path(), req.root.join("sample-0000"));
    assert_eq!(next.entries[total - 3].path(), req.root.join("sample-1023"));
    assert_eq!(next.entries[total - 2].path(), req.root.join("last"));
    assert_eq!(next.entries[total - 1].path(), req.root.join("last"));
    assert_eq!(next.query, "last");
}

#[test]
fn tc_151_prepared_filelist_packed_run_aborts_or_replays_if_reader_stays_busy() {
    for canceled in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-unreleased");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let reader = searches.try_recv().unwrap();
        for _ in 0..3 {
            assert!(!append_packed_frame(&mut job, &worker, &req.root));
        }
        let len = reader.entries.len();
        let result = job.finish(|| !canceled);
        if canceled {
            assert!(result.is_err());
        } else {
            let (rows, sent) = result.unwrap().unwrap();
            let rows: Vec<_> = rows.into_rows().collect();
            assert_eq!(sent, 1024);
            assert_eq!(rows.len(), len + 1 + 3 * 1024);
            assert_eq!(rows[sent].path(), req.root.join("hidden"));
            assert_eq!(rows.last().unwrap().path(), req.root.join("sample-1023"));
        }
        assert!(!mailbox.assembling());
        assert_eq!(reader.entries.len(), len);
    }
}

fn assert_matches_full_ranking(app: &FlistWalkerApp, req: &IndexRequest, query: &str) {
    let rt = &app.shell.runtime;
    use crate::search::{rank_search_results_cancellable_with_cache, SearchRunOutcome, SearchWork};
    let SearchRunOutcome::Completed(all, None) = rank_search_results_cancellable_with_cache(
        &rt.entries,
        query,
        &req.root,
        rt.limit,
        false,
        rt.ignore_case,
        app.prefer_relative_display(),
        SearchWork::Uncached,
        rt.result_sort_mode,
        rt.result_sort_scope,
        &|| false,
        None,
    ) else {
        panic!("full ranking failed")
    };
    assert_eq!(rt.results.as_slice(), all.results.as_slice());
}

#[test]
fn tc_151_prepared_filelist_completion_ranks_repeated_letters_like_one_pass() {
    let (mut app, req, mailbox, mut job) = staged_filelist("tc-151-repeated-letters");
    let worker = FileListBuilder::new(&mailbox, &req.root).unwrap();
    let mut append = |paths: Vec<PathBuf>| {
        assert!(job.wait_for_room(paths.len(), || true).unwrap());
        let rows = packed_test_entries(paths.into_iter());
        let (batch, rows) = worker.prepare_packed(rows, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
    };
    // Lend 20,001 matches, then add only one visible candidate in the
    // remaining raw frames. The intervening hidden rows must not be scored.
    for frame in 0..20 {
        if frame == 19 {
            app.poll_index_response();
            app.shell.runtime.query_state.query = "aaa".into();
            app.update_results();
        }
        append(
            (0..1024)
                .map(|i| {
                    req.root.join(match frame * 1024 + i {
                        0 => "caaa",
                        1..=19_999 => "a-a-a",
                        20_000 => "aa-a",
                        _ => "hidden",
                    })
                })
                .collect(),
        );
    }
    app.resume_ready_filelist_search();
    let until = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < until);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 20_001);
    assert_eq!(app.shell.runtime.results[0].0, req.root.join("caaa"));
    let mut left = 131_072 - 1027 - 20 * 1024;
    while left > 0 {
        let n = left.min(1024);
        let mut rows = vec![req.root.join("hidden"); n];
        left -= n;
        if left == 0 {
            rows[n - 1] = req.root.join("baaa");
        }
        append(rows);
    }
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
    assert_eq!(rt.all_entries.len(), 131_072);
    assert_eq!(rt.total_match_count, 20_002);
    assert_matches_full_ranking(&app, &req, "aaa");
}

#[test]
fn tc_151_prepared_filelist_assembly_reranks_only_new_candidates_after_a_dense_page() {
    for changed in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-finish");
        app.shell.search.perf_enabled = true;
        app.shell.runtime.query_state.query = "keep".into();
        app.update_results();
        assert!(!dense_search_frame(&mut job, &worker, &req.root));
        app.poll_index_response();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.search.in_progress() {
            assert!(Instant::now() < deadline);
            app.poll_search_response();
            thread::yield_now();
        }
        assert_eq!(app.shell.runtime.total_match_count, 21 * 1024);
        let last = ["keep", "hidden", "other", "keep-1"]
            .map(|name| IndexEntry {
                path: req.root.join(name),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            })
            .to_vec();
        let (batch, rows) = worker.prepare_frame(last, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
        transfer_staged_filelist(&mut app, job);
        if changed {
            app.shell.runtime.query_state.query = "other".into();
        }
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
            assert!(Instant::now() < deadline);
            app.poll_search_response();
            app.poll_active_entry_filter();
            app.poll_index_response();
            thread::yield_now();
        }
        let rt = &app.shell.runtime;
        let query = if changed { "other" } else { "keep" };
        assert_eq!(
            rt.total_match_count,
            if changed { 1 } else { 21 * 1024 + 2 }
        );
        assert_eq!(rt.results[0].0, req.root.join(query));
        assert_matches_full_ranking(&app, &req, query);
        let mut costs: Vec<_> = app
            .shell
            .search
            .perf_workers
            .values()
            .map(|work| {
                let item = work.lock().unwrap();
                (item.candidates, item.evaluated_candidates)
            })
            .collect();
        costs.sort_unstable();
        let n = 1026 + 21 * 1024;
        assert_eq!(costs, [(n, n), (n + 3, if changed { n + 3 } else { 3 })]);
    }
}

#[test]
fn tc_151_prepared_filelist_packed_run_keeps_room_for_the_last_partial_frame() {
    for earlier in [0, 64, 84] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-packed-last");
        // Also cover an edit with less than one ordinary tail remaining.
        for _ in 0..earlier {
            assert!(!append_packed_frame(&mut job, &worker, &req.root));
        }
        app.poll_index_response();
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "needle".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        if earlier == 64 {
            // Not quite enough room for the entire tail. A stalled stream
            // must still hand off immediately. A busy stream can reduce
            // the remainder by ten frames before lending.
            assert!(job.stop_requested());
            app.resume_ready_filelist_search();
            assert!(searches.try_recv().is_err());
            for _ in 0..10 {
                assert!(!append_packed_frame(&mut job, &worker, &req.root));
            }
        }
        app.resume_ready_filelist_search();
        let reader = searches.try_recv().unwrap();
        let allocation = reader.entries.as_ptr();
        // The catalog has exactly one excluded row before the loan. With a
        // reader still active, even a short final frame fits the original Vec.
        const RAW: usize = 131_072;
        assert!(reader.entries.capacity() >= RAW - 1);
        let mut left = RAW - 1 - reader.entries.len();
        assert_eq!(
            left > crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES,
            earlier == 0
        );
        while left >= 1024 {
            assert!(job.wait_for_room(1024, || true).unwrap());
            assert!(!append_packed_frame(&mut job, &worker, &req.root));
            left -= 1024;
        }
        assert!((1..1024).contains(&left));
        assert!(job.wait_for_room(left, || true).unwrap());
        let last = vec![
            IndexEntry {
                path: req.root.join("last"),
                kind: EntryKind::filelist_hint(1).unwrap(),
                kind_known: false,
            };
            left
        ];
        let (batch, rows) = worker.prepare_frame(last, || true).unwrap();
        assert!(!job.append(batch, rows).unwrap());
        assert_eq!(mailbox.assembly_progress_for_test(), Some((RAW, RAW - 1)));
        // Include helper frames in the bound before the allocation is returned.
        let excess = reader.entries.capacity() - (RAW - 1) + 1;
        assert!(job.wait_for_room(excess, || false).is_err());
        app.poll_index_response();
        assert_eq!(entries_count_from_status(&app.status_line_text()), RAW);
        if earlier > 0 {
            // The ordinary bounded tail can be transferred while a reader
            // still holds the entire prefix. Do not replay the raw index.
            transfer_staged_filelist(&mut app, job);
            assert!(app.shell.indexing.build.search_prefix_in_use());
            drop(reader);
            assert!(app.shell.indexing.build.try_join_search_prefix());
        } else {
            drop(reader);
            transfer_staged_filelist(&mut app, job);
        }
        let entries = &app.shell.indexing.build.incremental_filtered_entries;
        assert_eq!(entries.as_ptr(), allocation);
        assert_eq!(entries.len(), RAW - 1);
        assert_eq!(entries.last().unwrap().path(), req.root.join("last"));
    }
}

#[test]
fn tc_151_prepared_filelist_reuses_finished_work_before_or_after_response_poll() {
    for (polled, canceled) in [(false, false), (true, false), (false, true)] {
        let (mut app, req, mailbox, mut job, worker) = dense_filelist("tc-151-full-search");
        app.shell.search.perf_enabled = true;
        app.shell.runtime.query_state.query = "keep".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        // The producer reaches EOF before the GUI can dispatch the loan.
        // The resulting request searches the entire accepted allocation.
        transfer_unclaimed_filelist(&mut app, job);
        let deadline = Instant::now() + Duration::from_secs(5);
        let n = 1026 + 21 * 1024;
        assert!(app.shell.search.in_progress());
        while app.shell.indexing.build.search_prefix_in_use() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        if canceled {
            // Even completed scores cannot cross a revoked request.
            app.shell.search.clear_for_tab(req.tab_id);
        }
        if polled {
            while app.shell.search.in_progress() {
                assert!(Instant::now() < deadline);
                app.poll_search_response();
                thread::yield_now();
            }
        }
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
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            app.poll_search_response();
            app.poll_active_entry_filter();
            thread::yield_now();
        }
        let rt = &app.shell.runtime;
        assert_eq!(rt.entries.len(), n);
        assert_eq!(rt.total_match_count, 20 * 1024);
        assert_eq!(rt.results.len(), rt.limit);
        assert_eq!(rt.results[0].0, req.root.join("keep-0"));
        let cost = app
            .shell
            .search
            .perf_workers
            .values()
            .map(|w| w.lock().unwrap().evaluated_candidates)
            .sum::<usize>();
        assert_eq!(
            cost,
            if canceled { 2 * n } else { n },
            "polled={polled}, canceled={canceled}"
        );
    }
}

#[test]
fn tc_151_prepared_filelist_idle_reedit_relends_the_returned_prefix_with_its_tail() {
    for filtered in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = if filtered {
            dense_filelist("tc-151-idle-edit-filtered")
        } else {
            unfiltered_filelist("tc-151-idle-edit-raw")
        };
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "item".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let first = searches.try_recv().unwrap();
        let ptr = first.entries.as_ptr();
        let n = first.entries.len();
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(first.cancel.load(std::sync::atomic::Ordering::Acquire));
        drop(first);
        // A pipe timeout arrives before the next admission check. Search
        // can use the same allocation and all rows through this pause.
        assert!(
            !job.handoff_on_idle(|| true).unwrap(),
            "idle handoff lost the packed stream"
        );
        app.resume_ready_filelist_search();
        let next = searches.try_recv().unwrap();
        assert_eq!(next.query, "sample");
        assert_eq!(next.entries.as_ptr(), ptr);
        assert_eq!(next.entries.len(), n + 1024);
        assert_eq!(next.entries[n].path(), req.root.join("sample-0000"));
        assert_eq!(next.entries[n + 1023].path(), req.root.join("sample-1023"));
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        drop(next);
        transfer_staged_filelist(&mut app, job);
        assert_eq!(mailbox.perf_observation().batches, 1);
        assert!(searches.try_recv().is_err());
    }
}

#[test]
fn tc_151_prepared_filelist_idle_edit_hands_off_if_the_old_reader_is_busy() {
    let (mut app, req, _, mut job, worker) = dense_filelist("tc-151-idle-edit-busy");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "item".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let first = searches.try_recv().unwrap();
    let n = first.entries.len();
    assert!(job.wait_for_room(1024, || true).unwrap());
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.shell.runtime.query_state.query = "sample".into();
    app.update_results();
    assert!(job.handoff_on_idle(|| true).unwrap());
    app.resume_ready_filelist_search();
    assert!(searches.try_recv().is_err());
    assert!(!app.row_activation_enabled());
    drop(first);
    transfer_staged_filelist(&mut app, job);
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.query, "sample");
    assert_eq!(latest.entries.len(), n + 1024);
    assert!(searches.try_recv().is_err());
}

#[test]
fn tc_151_prepared_filelist_idle_loan_rechecks_cancellation_and_closed_tabs() {
    for close in [false, true] {
        let (mut app, req, mailbox, mut job, _worker) = unfiltered_filelist("tc-151-idle-closed");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        if close {
            app.create_new_tab();
            app.close_tab_index(0);
            assert_ne!(app.current_tab_id(), Some(req.tab_id));
            assert_eq!(app.shell.tabs.len(), 1);
            assert!(app
                .shell
                .indexing
                .request_ids_for_tab(req.tab_id)
                .is_empty());
            let current = || {
                app.shell
                    .indexing
                    .latest_request_ids
                    .lock()
                    .unwrap()
                    .get(&req.tab_id)
                    == Some(&req.request_id)
            };
            assert!(!current());
            assert!(job.handoff_on_idle(current).is_err());
        } else {
            // Close after the worker starts checking the loan. It must
            // recheck the mailbox before publishing the snapshot.
            let first = std::cell::Cell::new(true);
            assert!(job
                .handoff_on_idle(|| {
                    if !first.replace(false) {
                        mailbox.close();
                    }
                    true
                })
                .is_err());
        }
        drop(job);
        app.resume_ready_filelist_search();
        assert!(searches.try_recv().is_err());
    }
}

#[test]
fn tc_151_prepared_filelist_reedit_includes_the_last_buffered_match_on_idle() {
    let (mut app, req, _mailbox, mut job, worker) = dense_filelist("tc-151-idle-buffered");
    let (tx, searches) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = tx;
    app.shell.runtime.query_state.query = "item".into();
    app.update_results();
    assert!(!append_packed_frame(&mut job, &worker, &req.root));
    app.resume_ready_filelist_search();
    let first = searches.try_recv().unwrap();
    let n = first.entries.len();
    drop(first);
    // The old allocation has already returned. Two frames are in flight
    // when the edit arrives. Only the very last row matches the new query.
    assert!(job.wait_for_room(2048, || true).unwrap());
    app.shell.runtime.query_state.query = "needle".into();
    app.update_results();
    let target = req.root.join("needle");
    let mut drain = false;
    for queued in [1, 0] {
        let entries = packed_test_entries((0..1024).map(|i| {
            if queued == 0 && i == 1023 {
                target.clone()
            } else {
                req.root.join(format!("extra-{queued}-{i:04}"))
            }
        }));
        let (batch, rows) = worker.prepare_packed(entries, || true).unwrap();
        let stop = job.append_buffered(batch, rows, queued).unwrap();
        if queued == 1 {
            drain = stop;
        } else {
            assert!(!stop);
        }
    }
    assert!(!job.handoff_on_idle(|| true).unwrap());
    app.resume_ready_filelist_search();
    let latest = searches.try_recv().unwrap();
    assert_eq!(latest.query, "needle");
    assert_eq!(latest.entries.len(), n + 2048);
    assert_eq!(latest.entries.last().unwrap().path(), target);
    assert!(
        drain,
        "receive the queued frame before waiting for more input"
    );
    assert!(searches.try_recv().is_err());
}

#[test]
fn tc_151_prepared_filelist_clear_keeps_the_last_reported_count_before_the_next_poll() {
    for filtered in [true, false] {
        let (mut app, req, _, mut job, worker) = if filtered {
            dense_filelist("tc-151-clear-count-filtered")
        } else {
            unfiltered_filelist("tc-151-clear-count-raw")
        };
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.resume_ready_filelist_search();
        let old = searches.try_recv().unwrap();
        let visible = old.entries.len();
        let known = entries_count_from_status(&app.status_line_text());
        assert_eq!(known, visible + usize::from(filtered));
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.shell.runtime.query_state.query.clear();
        app.update_results();
        // The header is drawn in the input frame, before another poll.
        assert_eq!(
            app.shell.runtime.total_match_count, visible,
            "filtered={filtered}"
        );
        assert_eq!(entries_count_from_status(&app.status_line_text()), known);
        assert_eq!(app.shell.runtime.results.len(), app.shell.runtime.limit);
        assert!(old.cancel.load(std::sync::atomic::Ordering::Acquire));
        app.poll_index_response();
        assert_eq!(app.shell.runtime.total_match_count, visible + 1024);
        drop(old);
        transfer_staged_filelist(&mut app, job);
        assert_eq!(app.shell.runtime.total_match_count, visible + 1024);
        assert!(searches.try_recv().is_err());
    }
}

#[test]
fn tc_151_prepared_filelist_dense_counts_follow_the_request_and_filter_policy() {
    let (mut app, req, _mailbox, _job, _worker) = dense_filelist("tc-151-count-policy");
    let reported = app.shell.runtime.total_match_count;
    assert!(reported > app.shell.indexing.build.filtered_len());
    let page = app.shell.indexing.build.assembly_page.as_ref().unwrap();
    assert_eq!(page.capacity(), 0, "a full page needs no extra paths");
    app.shell.indexing.pending_request_id = Some(req.request_id + 1);
    assert!(!app.try_publish_live_empty_query_results(false));
    app.shell.indexing.pending_request_id = Some(req.request_id);
    app.shell.runtime.ignore_list_terms = Arc::new(vec!["item".to_string()].into());
    assert!(!app.try_publish_live_empty_query_results(false));

    let (mut raw, req, _mailbox, _job, _worker) = unfiltered_filelist("tc-151-count-raw-request");
    let mirrored = raw.shell.indexing.build.live_len();
    assert!(raw.shell.runtime.total_match_count > mirrored);
    raw.shell.indexing.pending_request_id = Some(req.request_id + 1);
    assert!(raw.try_publish_live_empty_query_results(false));
    assert_eq!(raw.shell.runtime.total_match_count, mirrored);
}

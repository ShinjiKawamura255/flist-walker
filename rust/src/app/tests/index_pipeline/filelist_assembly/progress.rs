use super::*;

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

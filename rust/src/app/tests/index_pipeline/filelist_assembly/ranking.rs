use super::*;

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

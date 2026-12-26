use super::*;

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
fn tc_151_prepared_filelist_raw_reedit_revokes_only_an_unclaimed_loan() {
    for dispatched in [false, true] {
        let (mut app, req, _, mut job, worker) = unfiltered_filelist("tc-151-raw-reedit");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.shell.runtime.query_state.query = "item".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        let first = dispatched.then(|| {
            app.resume_ready_filelist_search();
            searches.try_recv().unwrap()
        });
        assert!(job.wait_for_room(1024, || true).unwrap());
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        // Cancelling a reader does not release the allocation. A snapshot
        // that never left the mailbox, however, must be reusable immediately.
        let original = first.map(|reading| {
            assert!(reading.cancel.load(std::sync::atomic::Ordering::Acquire));
            assert!(job.handoff_on_idle(|| true).unwrap());
            app.resume_ready_filelist_search();
            assert!(searches.try_recv().is_err());
            reading.entries.as_ptr()
        });
        assert!(!job.handoff_on_idle(|| true).unwrap());
        app.resume_ready_filelist_search();
        let latest = searches.try_recv().unwrap();
        assert_eq!(latest.query, "sample");
        assert_eq!(latest.entries.len(), 4096);
        if let Some(original) = original {
            assert_eq!(latest.entries.as_ptr(), original);
        }
        assert!(searches.try_recv().is_err());
    }
}

#[test]
fn tc_151_prepared_filelist_unclaimed_loan_survives_until_handoff_or_replay() {
    for decline in [false, true] {
        let (mut app, req, mailbox, mut job, worker) = unfiltered_filelist("tc-151-unclaimed");
        let (tx, searches) = mpsc::channel::<SearchRequest>();
        app.shell.search.tx = tx;
        app.set_result_sort_scope(ResultSortScope::ShownResults);
        app.shell.runtime.query_state.query = "sample".into();
        app.update_results();
        assert!(!append_packed_frame(&mut job, &worker, &req.root));
        if decline {
            mailbox.decline_assembly();
        } else {
            app.set_result_sort_mode(ResultSortMode::NameDesc);
            app.poll_filelist_assembly();
        }
        // Probe one beyond the tail budget. An early release would let the
        // producer rejoin the prefix instead of stopping for the handoff.
        let over_budget = crate::app::pipeline::MAX_PENDING_INDEX_ENTRIES + 1;
        assert!(!job.wait_for_room(over_budget, || true).unwrap());
        assert!(searches.try_recv().is_err());
        if decline {
            let (rows, sent) = job.finish(|| true).unwrap().unwrap();
            assert_eq!((rows.into_rows().count(), sent), (3072, 1024));
        } else {
            transfer_staged_filelist(&mut app, job);
            let latest = searches.try_recv().unwrap();
            assert_eq!(latest.query, "sample");
            assert_eq!(latest.entries.len(), 3072);
        }
        assert!(searches.try_recv().is_err());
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

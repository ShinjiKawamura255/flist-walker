use super::*;
use crate::search::SearchPrefixCache;

#[test]
fn preview_cache_is_bounded() {
    let root = test_root("preview-cache-bounded");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    let chunk = "x".repeat(1024 * 1024);
    let count = 40usize;
    for i in 0..count {
        let path = root.join(format!("file-{i}.txt"));
        app.cache_preview(path, chunk.clone());
    }

    assert!(app.shell.cache.preview.total_bytes() <= FlistWalkerApp::PREVIEW_CACHE_MAX_BYTES);
    assert!(app.shell.cache.preview.order_len() > 0);
    assert_eq!(
        app.shell.cache.preview.len(),
        app.shell.cache.preview.order_len()
    );
    let evicted = root.join("file-0.txt");
    assert!(!app.shell.cache.preview.contains(&evicted));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn result_sort_name_can_be_applied_and_score_can_be_restored() {
    let root = test_root("result-sort-name-score");
    fs::create_dir_all(&root).expect("create dir");
    let alpha = root.join("alpha.txt");
    let beta = root.join("beta.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "a".to_string());
    let base = vec![(beta.clone(), 10.0), (alpha.clone(), 9.0)];

    app.replace_results_snapshot(base.clone(), false);
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_result_sort_mode(ResultSortMode::NameAsc);

    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![alpha.clone(), beta.clone()]
    );

    app.set_result_sort_mode(ResultSortMode::Score);

    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::Score);
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert_eq!(app.shell.runtime.results, base);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn result_sort_path_orders_the_complete_path_in_both_directions() {
    let root = test_root("result-sort-path");
    let path_first = root.join("a").join("zeta.txt");
    let path_last = root.join("z").join("alpha.txt");
    let base = vec![(path_last.clone(), 10.0), (path_first.clone(), 9.0)];
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    app.replace_results_snapshot(base, false);
    app.set_result_sort_mode(ResultSortMode::PathAsc);
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![path_first.clone(), path_last.clone()]
    );

    app.set_result_sort_mode(ResultSortMode::PathDesc);
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![path_last, path_first]
    );
}

#[test]
fn all_matches_sort_scope_reissues_search_request_for_non_score_sort() {
    let root = test_root("result-sort-all-matches-research");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "module".to_string());
    let (search_tx, search_rx) = mpsc::channel::<SearchRequest>();
    app.shell.search.tx = search_tx;
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        file_entry(root.join("zeta").join("module.rs")),
        file_entry(root.join("alpha").join("module.rs")),
        file_entry(root.join("beta").join("module.rs")),
    ]);
    app.replace_results_snapshot(
        app.shell
            .runtime
            .entries
            .iter()
            .take(2)
            .map(|entry| (entry.path.to_path_buf(), 0.0))
            .collect(),
        false,
    );

    app.set_result_sort_scope(ResultSortScope::AllMatches);
    app.set_result_sort_mode(ResultSortMode::NameAsc);

    let request = search_rx.try_recv().expect("all-match sort search request");
    assert_eq!(request.query, "module");
    assert_eq!(request.limit, 2);
    assert_eq!(request.sort_scope, ResultSortScope::AllMatches);
    assert_eq!(request.sort_mode, ResultSortMode::NameAsc);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn search_result_refresh_clamps_cursor_row_instead_of_following_path_regression() {
    let root = test_root("search-refresh-clamp-row");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "abc".to_string());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().current_row = Some(100);
    app.shell.runtime.committed_for_test_mut().preview = "stale".to_string();

    let results = vec![
        (root.join("first.txt"), 1.0),
        (root.join("second.txt"), 1.0),
        (root.join("third.txt"), 1.0),
    ];

    app.replace_results_snapshot(results, false);

    assert_eq!(app.shell.runtime.current_row, Some(2));
    assert!(app.shell.runtime.preview.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn search_result_refresh_selects_first_row_when_previous_selection_is_missing_regression() {
    let root = test_root("search-refresh-keep-none");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "abc".to_string());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().current_row = None;
    app.shell.runtime.committed_for_test_mut().preview = "stale".to_string();

    let results = vec![
        (root.join("first.txt"), 1.0),
        (root.join("second.txt"), 1.0),
    ];

    app.replace_results_snapshot(results, false);

    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(app.shell.runtime.preview.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn clear_query_and_selection_restores_first_row_regression() {
    let root = test_root("clear-query-row-reset");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "abc".to_string());
    app.shell.ui.show_preview = false;
    app.shell.runtime.query_state.query = "abc".to_string();
    app.shell.runtime.committed_for_test_mut().current_row = Some(2);
    app.shell.runtime.committed_for_test_mut().preview = "stale".to_string();
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        unknown_entry(root.join("first.txt")),
        unknown_entry(root.join("second.txt")),
        unknown_entry(root.join("third.txt")),
    ]);
    app.shell.runtime.committed_for_test_mut().results = vec![
        (root.join("first.txt"), 1.0),
        (root.join("second.txt"), 1.0),
        (root.join("third.txt"), 1.0),
    ];

    app.clear_query_and_selection();

    assert!(app.shell.runtime.query_state.query.is_empty());
    assert_eq!(app.shell.runtime.current_row, Some(0));
    assert!(app.shell.runtime.preview.is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn query_edit_invalidates_result_sort_and_cancels_pending_request() {
    let root = test_root("result-sort-reset-on-query-edit");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "abc".to_string());

    app.shell.runtime.result_sort_mode = ResultSortMode::ModifiedDesc;
    app.shell.worker_bus.sort.in_progress = true;
    app.shell.worker_bus.sort.pending_request_id = Some(42);

    app.mark_query_edited();

    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::Score);
    assert!(!app.shell.worker_bus.sort.in_progress);
    assert!(app.shell.worker_bus.sort.pending_request_id.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn created_sort_places_missing_timestamps_last() {
    let root = test_root("result-sort-created-none-last");
    fs::create_dir_all(&root).expect("create dir");
    let has_created = root.join("has-created.txt");
    let missing_created = root.join("missing-created.txt");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "a".to_string());
    let base = vec![(missing_created.clone(), 10.0), (has_created.clone(), 9.0)];

    app.replace_results_snapshot(base, false);
    app.cache_sort_metadata(
        missing_created.clone(),
        SortMetadata {
            modified: None,
            created: None,
            size_bytes: None,
        },
    );
    app.cache_sort_metadata(
        has_created.clone(),
        SortMetadata {
            modified: None,
            created: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(5)),
            size_bytes: None,
        },
    );

    app.set_result_sort_mode(ResultSortMode::CreatedDesc);

    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![has_created, missing_created]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn size_sort_places_folders_and_unknown_sizes_last() {
    let root = test_root("result-sort-size-folders-last");
    fs::create_dir_all(&root).expect("create dir");
    let large = root.join("large.txt");
    let small = root.join("small.txt");
    let folder = root.join("folder");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "a".to_string());

    app.replace_results_snapshot(
        vec![
            (folder.clone(), 8.0),
            (small.clone(), 7.0),
            (large.clone(), 6.0),
        ],
        false,
    );
    app.cache_sort_metadata(
        folder.clone(),
        SortMetadata {
            modified: None,
            created: None,
            size_bytes: None,
        },
    );
    app.cache_sort_metadata(
        small.clone(),
        SortMetadata {
            modified: None,
            created: None,
            size_bytes: Some(10),
        },
    );
    app.cache_sort_metadata(
        large.clone(),
        SortMetadata {
            modified: None,
            created: None,
            size_bytes: Some(100),
        },
    );

    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![large.clone(), small.clone(), folder.clone()]
    );

    app.set_result_sort_mode(ResultSortMode::SizeAsc);
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![small, large, folder]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn sort_metadata_cache_is_bounded() {
    let root = test_root("result-sort-cache-bounded");
    fs::create_dir_all(&root).expect("create dir");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    for i in 0..(FlistWalkerApp::SORT_METADATA_CACHE_MAX + 8) {
        app.cache_sort_metadata(
            root.join(format!("entry-{i}.txt")),
            SortMetadata {
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(i as u64)),
                created: None,
                size_bytes: None,
            },
        );
    }

    assert!(app.shell.cache.sort_metadata.len() <= FlistWalkerApp::SORT_METADATA_CACHE_MAX);
    assert!(app.shell.cache.sort_metadata.order_len() <= FlistWalkerApp::SORT_METADATA_CACHE_MAX);
    assert!(!app
        .shell
        .cache
        .sort_metadata
        .contains_public(&root.join("entry-0.txt")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn search_prefix_cache_accepts_only_plain_single_token_queries() {
    assert!(!SearchPrefixCache::is_cacheable_query("ab"));
    assert!(SearchPrefixCache::is_cacheable_query("abc"));
    assert!(!SearchPrefixCache::is_cacheable_query("abc def"));
    assert!(!SearchPrefixCache::is_cacheable_query("abc|def"));
    assert!(!SearchPrefixCache::is_cacheable_query("'abc"));
    assert!(!SearchPrefixCache::is_cacheable_query("!abc"));
    assert!(!SearchPrefixCache::is_cacheable_query("^abc"));
    assert!(!SearchPrefixCache::is_cacheable_query("abc$"));
    assert!(!SearchPrefixCache::is_cacheable_query("name:abc"));
    assert!(SearchPrefixCache::is_safe_prefix_extension("abc", "abcd"));
    assert!(!SearchPrefixCache::is_safe_prefix_extension(
        "カ",
        "カ\u{3099}"
    ));
    assert!(!SearchPrefixCache::is_safe_prefix_extension("abc", "ab"));
}

#[test]
fn search_prefix_cache_prefers_longest_prefix_and_evicts_old_entries() {
    let root = PathBuf::from("/tmp/cache-root");
    let entries = Arc::new(
        (0..100)
            .map(|index| Entry::unknown(root.join(format!("file-{index}"))))
            .collect(),
    );
    let mut cache = SearchPrefixCache::default();
    cache.maybe_store(&entries, &root, true, true, "abc", vec![0, 1, 2, 3]);
    cache.maybe_store(&entries, &root, true, true, "abcd", vec![1, 3]);

    let candidates = cache
        .lookup_candidates(&entries, &root, true, true, "abcde")
        .expect("cached candidates");
    assert_eq!(candidates.as_ref(), &vec![1, 3]);

    for idx in 0..(SearchPrefixCache::MAX_ENTRIES + 4) {
        cache.maybe_store(
            &entries,
            &root,
            true,
            true,
            &format!("q{:03}", idx),
            vec![idx],
        );
    }
    assert!(cache.entries.len() <= SearchPrefixCache::MAX_ENTRIES);
    assert!(cache.total_bytes <= SearchPrefixCache::MAX_BYTES);
}

#[test]
fn search_prefix_cache_skips_oversized_match_sets() {
    let root = PathBuf::from("/tmp/cache-root");
    let entries = Arc::new(vec![Entry::unknown(root.join("one"))]);
    let mut cache = SearchPrefixCache::default();
    let oversized = (0..=SearchPrefixCache::MAX_MATCHED_INDICES).collect::<Vec<_>>();

    cache.maybe_store(&entries, &root, true, true, "oversized", oversized);

    assert!(cache
        .lookup_candidates(&entries, &root, true, true, "oversizedx")
        .is_none());
    assert_eq!(cache.total_bytes, 0);
}

#[test]
fn tc_155_search_prefix_cache_isolates_semantic_scope_and_snapshot_lifetime() {
    let root = PathBuf::from("/tmp/cache-root");
    let entries = Arc::new(vec![Entry::unknown(root.join("Alpha.txt"))]);
    let mut cache = SearchPrefixCache::default();
    cache.maybe_store(&entries, &root, true, true, "alp", vec![0]);

    assert!(cache
        .lookup_candidates(&entries, &root, false, true, "alph")
        .is_none());
    assert!(cache
        .lookup_candidates(&entries, &root, true, false, "alph")
        .is_none());
    assert!(cache
        .lookup_candidates(
            &entries,
            &PathBuf::from("/tmp/other-root"),
            true,
            true,
            "alph",
        )
        .is_none());

    let replacement = Arc::new(entries.as_ref().clone());
    assert!(cache
        .lookup_candidates(&replacement, &root, true, true, "alph")
        .is_none());
    assert!(cache
        .lookup_candidates(&entries, &root, true, true, "alph")
        .is_some());
}

#[test]
fn tc_155_ignore_matcher_cache_compiles_once_per_terms_and_case_scope() {
    crate::query::reset_compile_counts();
    let mut cache = IgnoreMatcherCacheState::default();
    let mut terms = Arc::new(vec!["target".to_string()].into());

    let first = cache.compiled(&terms, true);
    let second = cache.compiled(&terms, true);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(crate::query::ignore_compile_count(), 1);

    let case_sensitive = cache.compiled(&terms, false);
    assert!(!Arc::ptr_eq(&first, &case_sensitive));
    assert_eq!(crate::query::ignore_compile_count(), 2);
    assert_eq!(Arc::strong_count(&terms), 1);
    Arc::make_mut(&mut terms).legacy.push("extra".into());
    let changed = cache.compiled(&terms, false);
    assert!(!Arc::ptr_eq(&case_sensitive, &changed));
    assert_eq!(crate::query::ignore_compile_count(), 3);
}

#[test]
fn tc_155_gui_inline_case_preserves_regex_highlight() {
    let root = PathBuf::from("/tmp/inline-case");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "name:(?-i)ABC".into());
    app.shell.runtime.use_regex = true;
    app.shell.runtime.ignore_case = true;
    assert_eq!(
        app.highlight_positions_for_path_cached(&root.join("ABC.txt"), true)
            .len(),
        3
    );
    assert!(app
        .highlight_positions_for_path_cached(&root.join("abc.txt"), true)
        .is_empty());
}

#[test]
fn tc_155_regression_highlight_scope_compiles_once_for_multiple_rows() {
    let root = PathBuf::from("/tmp/highlight-scope");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    app.shell.runtime.query_state.query = "main".to_string();
    crate::query::reset_compile_counts();

    let first = app.highlight_positions_for_path_cached(&root.join("src/main.rs"), true);
    let second = app.highlight_positions_for_path_cached(&root.join("tests/main_test.rs"), true);

    assert!(!first.is_empty());
    assert!(!second.is_empty());
    assert_eq!(crate::query::query_compile_count(), 1);
}

#[test]
fn request_preview_is_skipped_when_preview_is_hidden() {
    let root = test_root("preview-hidden");
    fs::create_dir_all(&root).expect("create dir");
    let file = root.join("a.txt");
    fs::write(&file, "content").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().results = vec![(file.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.set_entry_kind(&file, EntryKind::file());
    app.shell.runtime.committed_for_test_mut().preview = "stale preview".to_string();
    app.shell.worker_bus.preview.pending_request_id = Some(99);
    app.shell.worker_bus.preview.in_progress = true;

    app.request_preview_for_current();

    assert!(app.shell.runtime.preview.is_empty());
    assert!(!app.shell.worker_bus.preview.in_progress);
    assert!(app.shell.worker_bus.preview.pending_request_id.is_none());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn request_preview_when_hidden_keeps_post_index_kind_resolution_queue() {
    let root = test_root("preview-hidden-keeps-kind-queue");
    fs::create_dir_all(&root).expect("create dir");
    let file = root.join("a.lnk");
    fs::write(&file, "shortcut").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().results = vec![(file.clone(), 0.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell
        .indexing
        .build
        .pending_kind_paths
        .push_back(file.clone());
    app.shell
        .indexing
        .build
        .pending_kind_paths_set
        .insert(file.clone());
    app.shell.indexing.kind_resolution_in_progress = true;

    app.request_preview_for_current();

    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths
        .iter()
        .any(|p| *p == file));
    assert!(app
        .shell
        .indexing
        .build
        .pending_kind_paths_set
        .contains(&file));
    assert!(app.shell.indexing.kind_resolution_in_progress);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn entry_kind_cache_survives_tab_state_roundtrip() {
    let root = test_root("entry-kind-cache-roundtrip");
    fs::create_dir_all(&root).expect("create dir");
    let path = root.join("shared.txt");
    fs::write(&path, "content").expect("write file");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());

    app.set_entry_kind(&path, EntryKind::link(false));

    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::link(false)));

    let tab_id = app.current_tab_id().expect("active tab id");
    let snapshot = app.capture_active_tab_state(tab_id);
    app.shell.indexing.build.entry_kind_cache.clear();
    app.apply_tab_state(&snapshot);

    assert_eq!(app.find_entry_kind(&path), Some(EntryKind::link(false)));
    let _ = fs::remove_dir_all(&root);
}

fn sort_transition_response(request: &SearchRequest) -> SearchResponse {
    let (result, error) = crate::search::rank_search_results(
        &Arc::new(
            request
                .entries
                .iter()
                .map(|e| crate::entry::Entry::new(e.path().to_path_buf(), e.kind))
                .collect(),
        ),
        &request.query,
        &request.root,
        request.limit,
        request.use_regex,
        request.ignore_case,
        request.prefer_relative,
        &mut SearchPrefixCache::default(),
        request.sort_mode,
        request.sort_scope,
    );
    SearchResponse {
        request_id: request.request_id,
        results: result.results,
        total_match_count: result.total_match_count,
        sort_mode: request.sort_mode,
        sort_scope: request.sort_scope,
        error,
    }
}

#[test]
fn gui_metadata_sort_selection_defaults_to_all_matches() {
    for mode in [
        ResultSortMode::ModifiedDesc,
        ResultSortMode::ModifiedAsc,
        ResultSortMode::CreatedDesc,
        ResultSortMode::CreatedAsc,
        ResultSortMode::SizeDesc,
        ResultSortMode::SizeAsc,
    ] {
        let mut app = FlistWalkerApp::new(test_root("gui-metadata-scope"), 2, "item".into());
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.select_result_sort_mode(mode);
        assert_eq!(
            app.shell.runtime.result_sort_scope,
            ResultSortScope::AllMatches
        );
        let request = rx.try_recv().expect("all-match metadata search");
        assert_eq!(request.sort_mode, mode);
        assert_eq!(request.sort_scope, ResultSortScope::AllMatches);
        assert!(rx.try_recv().is_err(), "one choice queues one request");
    }
}

#[test]
fn gui_metadata_sort_explicit_shown_scope_lasts_until_new_metadata_choice() {
    let mut app = FlistWalkerApp::new(test_root("gui-explicit-shown"), 2, "item".into());
    let (tx, _rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.select_result_sort_mode(ResultSortMode::SizeDesc);
    app.set_result_sort_scope(ResultSortScope::ShownResults);
    app.select_result_sort_mode(ResultSortMode::SizeDesc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::ShownResults
    );
    app.select_result_sort_mode(ResultSortMode::NameAsc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::ShownResults
    );
    app.select_result_sort_mode(ResultSortMode::SizeAsc);
    assert_eq!(
        app.shell.runtime.result_sort_scope,
        ResultSortScope::AllMatches
    );
}

#[test]
fn tc_155_gui_keeps_the_first_filelist_score_tie_at_limit_one() {
    let root = test_root("gui-score-tie");
    let settings = test_settings_scope("gui-score-tie");
    let mut app = settings.app(root.clone(), 1, "aaa".into());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    app.shell.indexing.build.index.source = IndexSource::FileList(root.join("FileList.txt"));
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(
        ["caaa", "aa-a", "baaa"]
            .map(|name| file_entry(root.join(name)))
            .to_vec(),
    );

    app.update_results();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.shell.search.in_progress() {
        assert!(Instant::now() < deadline);
        app.poll_search_response();
        thread::yield_now();
    }
    assert_eq!(app.shell.runtime.total_match_count, 3);
    assert_eq!(app.shell.runtime.results, [(root.join("caaa"), 205.0)]);
    assert_eq!(app.shell.runtime.current_row, Some(0));
}

#[test]
fn gui_metadata_sort_finds_largest_match_outside_the_display_limit() {
    let root = test_root("gui-metadata-before-limit");
    fs::create_dir_all(&root).unwrap();
    let small = root.join("item.txt");
    let large = root.join("item-long-name.txt");
    fs::write(&small, b"x").unwrap();
    fs::write(&large, b"much larger file").unwrap();
    let mut app = FlistWalkerApp::new(root.clone(), 1, "item".into());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(small.clone()), file_entry(large.clone())]);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.enqueue_search_request();
    let score = sort_transition_response(&rx.try_recv().unwrap());
    assert_eq!(
        score.results[0].0, small,
        "fixture starts with the smaller file"
    );
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app, score
    ));
    app.select_result_sort_mode(ResultSortMode::SizeDesc);
    let sorted = sort_transition_response(&rx.try_recv().expect("full-match size request"));
    assert_eq!(sorted.total_match_count, 2);
    assert_eq!(sorted.results.len(), 1);
    assert_eq!(sorted.results[0].0, large);
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app, sorted
    ));
    assert_eq!(app.shell.runtime.results[0].0, large);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn gui_metadata_sort_tab_restore_preserves_explicit_scope() {
    for scope in [ResultSortScope::ShownResults, ResultSortScope::AllMatches] {
        let mut app = FlistWalkerApp::new(test_root("gui-sort-restore"), 2, "item".into());
        app.shell.runtime.result_sort_mode = ResultSortMode::ModifiedDesc;
        app.shell.runtime.result_sort_scope = scope;
        let tab_id = app.current_tab_id().unwrap();
        let snapshot = app.capture_active_tab_state(tab_id);
        app.shell.runtime.result_sort_mode = ResultSortMode::Score;
        app.shell.runtime.result_sort_scope = ResultSortScope::ShownResults;
        app.apply_tab_state(&snapshot);
        assert_eq!(
            app.shell.runtime.result_sort_mode,
            ResultSortMode::ModifiedDesc
        );
        assert_eq!(app.shell.runtime.result_sort_scope, scope);
    }
}

#[test]
fn regression_gui_sort_all_matches_score_restores_full_candidate_ranking() {
    for via_shown in [false, true] {
        let root = test_root("sort-full-score-restore");
        let mut app = FlistWalkerApp::new(root.clone(), 2, "z".into());
        app.shell.ui.show_preview = false;
        app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
            file_entry(root.join("z.txt")),
            file_entry(root.join("zzz.txt")),
            file_entry(root.join("a-long-z.txt")),
        ]);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.enqueue_search_request();
        let score = sort_transition_response(&rx.try_recv().unwrap());
        let expected = score.results.clone();
        assert!(crate::app::result_reducer::apply_active_search_response(
            &mut app, score
        ));
        app.set_result_sort_scope(ResultSortScope::AllMatches);
        app.set_result_sort_mode(ResultSortMode::NameAsc);
        let named = sort_transition_response(&rx.try_recv().unwrap());
        assert_ne!(
            named.results, expected,
            "fixture must distinguish ranking and membership"
        );
        assert!(crate::app::result_reducer::apply_active_search_response(
            &mut app, named
        ));
        if via_shown {
            app.set_result_sort_scope(ResultSortScope::ShownResults);
        }
        app.set_result_sort_mode(ResultSortMode::Score);
        let request = rx
            .try_recv()
            .expect("Score must rebuild the full candidate ranking");
        assert_eq!(request.sort_mode, ResultSortMode::Score);
        let restored = sort_transition_response(&request);
        assert!(crate::app::result_reducer::apply_active_search_response(
            &mut app, restored
        ));
        assert_eq!(app.shell.runtime.results, expected);
        assert_eq!(app.shell.runtime.total_match_count, 3);
    }
}

#[test]
fn regression_gui_sort_transition_rejects_pending_all_matches_response() {
    for change_scope in [false, true] {
        let root = test_root("sort-pending-transition");
        let mut app = FlistWalkerApp::new(root.clone(), 2, "z".into());
        app.shell.ui.show_preview = false;
        app.shell.runtime.committed_for_test_mut().entries =
            Arc::new(vec![file_entry(root.join("z.txt"))]);
        app.replace_results_snapshot(vec![(root.join("z.txt"), 1.0)], false);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        app.set_result_sort_scope(ResultSortScope::AllMatches);
        app.set_result_sort_mode(ResultSortMode::NameAsc);
        let pending = rx.try_recv().unwrap();
        if change_scope {
            app.set_result_sort_scope(ResultSortScope::ShownResults);
        } else {
            app.set_result_sort_mode(ResultSortMode::Score);
        }
        assert!(pending.cancel.load(Ordering::Acquire));
        let mode = app.shell.runtime.result_sort_mode;
        let scope = app.shell.runtime.result_sort_scope;
        assert!(!crate::app::result_reducer::apply_active_search_response(
            &mut app,
            sort_transition_response(&pending)
        ));
        assert_eq!(app.shell.runtime.result_sort_mode, mode);
        assert_eq!(app.shell.runtime.result_sort_scope, scope);
    }
}

#[test]
fn regression_gui_sort_shown_score_restore_is_immediate_without_research() {
    let root = test_root("sort-shown-immediate");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "z".into());
    app.shell.ui.show_preview = false;
    let base = vec![(root.join("z.txt"), 9.0), (root.join("az.txt"), 1.0)];
    app.replace_results_snapshot(base.clone(), false);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.set_result_sort_mode(ResultSortMode::NameAsc);
    app.set_result_sort_mode(ResultSortMode::Score);
    assert_eq!(app.shell.runtime.results, base);
    assert!(!app.shell.search.in_progress());
    assert!(rx.try_recv().is_err());
}

#[test]
fn regression_gui_sort_pending_query_reissued_with_latest_shown_sort() {
    let root = test_root("sort-pending-query");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "new".into());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        file_entry(root.join("new.txt")),
        file_entry(root.join("a-new.txt")),
        file_entry(root.join("old.txt")),
    ]);
    app.replace_results_snapshot(vec![(root.join("old.txt"), 1.0)], false);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.enqueue_search_request();
    let old = rx.try_recv().unwrap();
    app.set_result_sort_mode(ResultSortMode::NameAsc);
    let fresh = rx
        .try_recv()
        .expect("pending query must continue with latest sort");
    assert_ne!(fresh.request_id, old.request_id);
    assert_eq!(fresh.query, "new");
    assert_eq!(fresh.sort_mode, ResultSortMode::NameAsc);
    assert!(old.cancel.load(Ordering::Acquire));
    assert!(!crate::app::result_reducer::apply_active_search_response(
        &mut app,
        sort_transition_response(&old)
    ));
    assert!(crate::app::result_reducer::apply_active_search_response(
        &mut app,
        sort_transition_response(&fresh)
    ));
    assert_eq!(
        app.shell
            .runtime
            .results
            .iter()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>(),
        vec![root.join("a-new.txt"), root.join("new.txt")]
    );
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
}

#[test]
fn metadata_sort_clears_stale_visible_results_when_refreshed_base_is_empty() {
    let root = test_root("empty-refreshed-sort-snapshot");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let stale = root.join("stale.txt");
    app.shell.runtime.committed_for_test_mut().results = vec![(stale, 1.0)];
    app.shell.runtime.committed_for_test_mut().current_row = Some(0);
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;

    app.apply_result_sort(false);

    assert!(app.shell.runtime.results.is_empty());
    assert_eq!(app.shell.runtime.current_row, None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn retained_result_reapplication_keeps_total_at_least_visible_count() {
    let root = test_root("retained-result-count-floor");
    let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
    let retained = root.join("retained.txt");
    app.shell.runtime.committed_for_test_mut().base_results = vec![(retained.clone(), 1.0)];
    app.shell.runtime.result_sort_mode = ResultSortMode::SizeDesc;

    app.invalidate_result_sort(false);

    assert_eq!(app.shell.runtime.results.len(), 1);
    assert_eq!(app.shell.runtime.total_match_count, 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn regression_gui_sort_background_metadata_completion_and_stale_response_are_tab_owned() {
    let root = test_root("sort-background-response");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "new".into());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        file_entry(root.join("new.txt")),
        file_entry(root.join("a-new.txt")),
    ]);
    let owner_id = app.current_tab_id().unwrap();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    let (sort_tx, sort_rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = sort_tx;
    app.enqueue_search_request();
    let _old_query = rx.try_recv().unwrap();
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    let fresh = rx.try_recv().unwrap();
    app.create_new_tab();
    let active_id = app.current_tab_id().unwrap();
    let active_mode = app.shell.runtime.result_sort_mode;
    app.apply_background_search_response(owner_id, sort_transition_response(&fresh));
    let metadata = sort_rx
        .try_recv()
        .expect("background shown sort needs metadata");
    assert_eq!(app.sort_request_tab(metadata.request_id), Some(owner_id));
    assert!(app.shell.worker_bus.sort.pending_request_id.is_none());
    let background = app.shell.tabs.get(0).unwrap();
    assert!(background.result_state.sort_in_progress);
    for (name, size) in [("new.txt", 100), ("a-new.txt", 1)] {
        app.cache_sort_metadata(
            root.join(name),
            SortMetadata {
                modified: None,
                created: None,
                size_bytes: Some(size),
            },
        );
    }
    app.apply_background_sort_response(SortMetadataResponse {
        request_id: metadata.request_id,
        mode: metadata.mode,
        entries: Vec::new(),
    });
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .unwrap()
            .result_state
            .committed
            .results[0]
            .0,
        root.join("new.txt")
    );
    assert!(!app.shell.tabs.get(0).unwrap().result_state.sort_in_progress);
    assert_eq!(app.current_tab_id(), Some(active_id));
    assert_eq!(app.shell.runtime.result_sort_mode, active_mode);
    // Replaying the consumed metadata request cannot modify the result snapshot.
    app.cache_sort_metadata(
        root.join("a-new.txt"),
        SortMetadata {
            modified: None,
            created: None,
            size_bytes: Some(1000),
        },
    );
    app.apply_background_sort_response(SortMetadataResponse {
        request_id: metadata.request_id,
        mode: metadata.mode,
        entries: Vec::new(),
    });
    assert_eq!(
        app.shell
            .tabs
            .get(0)
            .unwrap()
            .result_state
            .committed
            .results[0]
            .0,
        root.join("new.txt")
    );
}

#[test]
fn regression_gui_sort_snapshot_provenance_survives_inactive_and_closed_restore() {
    let root = test_root("sort-provenance-transitions");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "z".into());
    app.shell.ui.show_preview = false;
    app.shell.indexing.in_progress = false;
    app.shell.indexing.pending_request_id = None;
    app.shell
        .indexing
        .set_resource_state_for_test(crate::app::tab_state::TabResourceState::new(
            TabResourceLifecycle::Ready,
            true,
        ));
    app.shell.runtime.committed_for_test_mut().entries =
        Arc::new(vec![file_entry(root.join("z.txt"))]);
    app.shell.runtime.committed_for_test_mut().all_entries = Arc::clone(&app.shell.runtime.entries);
    app.replace_results_snapshot(vec![(root.join("z.txt"), 1.0)], false);
    app.shell.runtime.result_sort_mode = ResultSortMode::NameAsc;
    app.shell.runtime.result_sort_scope = ResultSortScope::AllMatches;
    app.shell
        .runtime
        .committed_for_test_mut()
        .base_results_are_score_ranked = false;
    app.create_new_tab();
    assert!(
        !app.shell
            .tabs
            .get(0)
            .unwrap()
            .result_state
            .committed
            .base_results_are_score_ranked
    );
    app.switch_to_tab_index(0);
    assert!(!app.shell.runtime.base_results_are_score_ranked);
    app.close_active_tab();
    app.restore_recently_closed_tab();
    assert!(!app.shell.runtime.base_results_are_score_ranked);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.set_result_sort_mode(ResultSortMode::Score);
    assert_eq!(
        rx.try_recv()
            .expect("restored AllMatches provenance must request Score")
            .sort_mode,
        ResultSortMode::Score
    );
}

#[test]
fn regression_gui_sort_mode_change_rejects_superseded_metadata() {
    let root = test_root("sort-stale-metadata");
    let mut app = FlistWalkerApp::new(root.clone(), 2, "z".into());
    app.shell.ui.show_preview = false;
    let base = vec![(root.join("z.txt"), 9.0), (root.join("az.txt"), 1.0)];
    app.replace_results_snapshot(base.clone(), false);
    let (tx, rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    let old = rx.try_recv().expect("metadata request");
    app.set_result_sort_mode(ResultSortMode::Score);
    assert!(!app.apply_active_sort_response(&SortMetadataResponse {
        request_id: old.request_id,
        mode: old.mode,
        entries: Vec::new(),
    }));
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::Score);
    assert_eq!(app.shell.runtime.results, base);
    assert!(!app.shell.worker_bus.sort.in_progress);
}

#[test]
fn regression_gui_sort_pending_empty_all_matches_to_shown_keeps_selected_sort() {
    let root = test_root("sort-pending-empty-shown");
    let mut app = FlistWalkerApp::new(root.clone(), 2, String::new());
    app.shell.ui.show_preview = false;
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        file_entry(root.join("z.txt")),
        file_entry(root.join("a.txt")),
    ]);
    app.update_results();
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    app.set_result_sort_scope(ResultSortScope::AllMatches);
    app.set_result_sort_mode(ResultSortMode::NameAsc);
    let old = rx.try_recv().expect("all-match request");
    app.set_result_sort_scope(ResultSortScope::ShownResults);
    assert!(old.cancel.load(Ordering::Acquire));
    assert_eq!(app.shell.runtime.result_sort_mode, ResultSortMode::NameAsc);
    assert_eq!(app.shell.runtime.results[0].0, root.join("a.txt"));
    assert!(!app.shell.search.in_progress());
}

fn run_sort_input_frame(ctx: &egui::Context, app: &mut FlistWalkerApp, keys: &[egui::Key]) {
    use egui::{Key, Modifiers};
    let events = keys
        .iter()
        .flat_map(|&key| {
            [true, false].map(move |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: if key == Key::I {
                    Modifiers::CTRL
                } else {
                    Modifiers::NONE
                },
            })
        })
        .collect();
    let _ = ctx.run_ui(
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            app.poll_search_response();
            app.run_ui_frame(ui);
        },
    );
}

fn queue_metadata_sort_replacement(
    app: &mut FlistWalkerApp,
    ctx: &egui::Context,
    small: &Path,
    large: &Path,
    change: bool,
    pinned: bool,
) -> crate::app::worker::channel::BoundedReceiver<ActionRequest> {
    fs::write(small, b"x").unwrap();
    fs::write(large, b"much larger file").unwrap();
    app.shell.ui.show_preview = false;
    app.shell.runtime.emacs_keybindings_enabled = true;
    app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
        file_entry(small.to_owned()),
        file_entry(large.to_owned()),
    ]);
    let (tx, rx) = mpsc::channel();
    app.shell.search.tx = tx;
    let (answers, answers_rx) = mpsc::channel();
    app.shell.search.rx = answers_rx;
    let (actions, recorded) = bounded_request_channel::<ActionRequest>(4);
    app.shell.worker_bus.action.tx = actions;
    app.enqueue_search_request();
    answers
        .send(sort_transition_response(&rx.try_recv().unwrap()))
        .unwrap();
    run_sort_input_frame(ctx, app, &[]);
    assert_eq!(app.shell.runtime.results[0].0, small);
    if pinned {
        app.toggle_pin_current();
    }
    app.select_result_sort_mode(if change {
        ResultSortMode::SizeDesc
    } else {
        ResultSortMode::SizeAsc
    });
    answers
        .send(sort_transition_response(&rx.try_recv().unwrap()))
        .unwrap();
    recorded
}

#[test]
fn gui_metadata_sort_enter_uses_only_the_last_painted_selection_or_pins() {
    use egui::Key;
    for (change, pinned, pin_key) in [
        (true, false, None),
        (false, false, None),
        (true, true, None),
        (true, false, Some(Key::Tab)),
        (true, true, Some(Key::Tab)),
        (true, false, Some(Key::I)),
    ] {
        let settings = test_settings_scope("sort-enter");
        let root = test_root("sort-enter");
        fs::create_dir_all(&root).unwrap();
        let small = root.join("item.txt");
        let large = root.join("item-long-name.txt");
        let mut app = settings.app(root.clone(), 1, "item".into());
        let ctx = egui::Context::default();
        let recorded =
            queue_metadata_sort_replacement(&mut app, &ctx, &small, &large, change, pinned);
        let mut keys = pin_key.into_iter().collect::<Vec<_>>();
        keys.push(Key::Enter);
        run_sort_input_frame(&ctx, &mut app, &keys);
        let expected = if change { &large } else { &small };
        assert_eq!(&app.shell.runtime.results[0].0, expected);
        if change {
            assert!(
                !app.shell.runtime.pinned_paths.contains(&large),
                "unseen replacement pinned by {pin_key:?}"
            );
            assert_eq!(app.shell.runtime.pinned_paths.contains(&small), pinned);
        }
        if change && !pinned {
            assert!(
                recorded.try_recv().is_err(),
                "unseen replacement dispatched"
            );
            run_sort_input_frame(&ctx, &mut app, &[Key::Enter]);
        }
        assert_eq!(
            recorded.try_recv().unwrap().paths,
            vec![if pinned { small } else { expected.clone() }]
        );
        assert!(recorded.try_recv().is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn gui_metadata_sort_move_pin_checks_the_last_painted_destination() {
    use egui::Key;
    for replace_second in [false, true] {
        let settings = test_settings_scope("sort-move-pin");
        let root = test_root("sort-move-pin");
        fs::create_dir_all(&root).unwrap();
        let a = root.join("item.txt");
        let b = root.join("item-b.txt");
        let c = root.join("item-c-long.txt");
        fs::write(&a, b"aaaa").unwrap();
        fs::write(&b, b"bb").unwrap();
        fs::write(&c, if replace_second { "ccc" } else { "c" }).unwrap();
        let mut app = settings.app(root.clone(), 2, "item".into());
        app.shell.ui.show_preview = false;
        app.shell.runtime.committed_for_test_mut().entries = Arc::new(vec![
            file_entry(a.clone()),
            file_entry(b.clone()),
            file_entry(c.clone()),
        ]);
        let (tx, rx) = mpsc::channel();
        app.shell.search.tx = tx;
        let (answers, answers_rx) = mpsc::channel();
        app.shell.search.rx = answers_rx;
        let (actions, recorded) = bounded_request_channel::<ActionRequest>(4);
        app.shell.worker_bus.action.tx = actions;
        let ctx = egui::Context::default();
        let frame = |app: &mut FlistWalkerApp, keys: &[Key]| {
            let answer = sort_transition_response(&rx.try_recv().unwrap());
            assert_eq!(answer.results[0].0, a);
            answers.send(answer).unwrap();
            run_sort_input_frame(&ctx, app, keys);
        };
        app.enqueue_search_request();
        frame(&mut app, &[]);
        assert_eq!(app.shell.runtime.current_row, Some(0));
        assert_eq!(app.shell.runtime.results[1].0, b);
        app.select_result_sort_mode(ResultSortMode::SizeDesc);
        frame(&mut app, &[Key::ArrowDown, Key::Tab, Key::Enter]);
        assert_eq!(app.shell.runtime.current_row, Some(1));
        if replace_second {
            assert_eq!(app.shell.runtime.results[1].0, c);
            assert!(
                app.shell.runtime.pinned_paths.is_empty(),
                "replacement pinned"
            );
        } else {
            assert_eq!(app.shell.runtime.results[1].0, b);
            assert!(app.shell.runtime.pinned_paths.contains(&b));
            assert_eq!(recorded.try_recv().unwrap().paths, vec![b]);
        }
        assert!(recorded.try_recv().is_err(), "unexpected action");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn input_ownership_metadata_sort_copy_requires_painted_selection_or_pins() {
    use super::support::copied;
    for (change, pinned) in [(true, false), (false, false), (true, true)] {
        let settings = test_settings_scope("sort-copy");
        let root = test_root("sort-copy");
        fs::create_dir_all(&root).unwrap();
        let small = root.join("item.txt");
        let large = root.join("item-long-name.txt");
        let mut app = settings.app(root.clone(), 1, "item".into());
        let ctx = egui::Context::default();
        let recorded =
            queue_metadata_sort_replacement(&mut app, &ctx, &small, &large, change, pinned);
        let copy = |app: &mut FlistWalkerApp| {
            copied(ctx.run_ui(
                egui::RawInput {
                    modifiers: gui_shortcut_modifiers(true),
                    events: vec![egui::Event::Copy],
                    ..Default::default()
                },
                |ui| {
                    app.poll_search_response();
                    app.run_ui_frame(ui);
                },
            ))
        };
        let first = copy(&mut app);
        if change && !pinned {
            assert!(first.is_empty());
            assert_eq!(copy(&mut app), vec![normalize_path_for_display(&large)]);
        } else {
            assert_eq!(first, vec![normalize_path_for_display(&small)]);
        }
        assert!(recorded.try_recv().is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn tc_155_highlight_cache_tracks_directory_resolution() {
    let root = PathBuf::from("/tmp/dot-folder");
    let mut app = FlistWalkerApp::new(root.clone(), 50, "ext:^(rs)?$".into());
    app.shell.runtime.use_regex = true;
    let path = root.join("foo.rs");
    app.set_entry_kind(&path, EntryKind::file());
    assert_eq!(
        app.highlight_positions_for_path_cached(&path, true).len(),
        2
    );
    app.set_entry_kind(&path, EntryKind::dir());
    assert!(app
        .highlight_positions_for_path_cached(&path, true)
        .is_empty());
}

#[test]
fn shown_sort_collision_completes_both_tabs_in_either_order() {
    use crate::app::worker::tasks::spawn_sort_metadata_worker_with;
    let root = test_root("shown-sort-collision");
    fs::create_dir_all(&root).unwrap();
    let small = root.join("small");
    let large = root.join("large");
    fs::write(&small, "a").unwrap();
    fs::write(&large, "longer").unwrap();
    for active_first in [true, false] {
        let mut app = FlistWalkerApp::new(root.clone(), 50, String::new());
        reset_index_request_state_for_test(&mut app);
        app.shell.ui.show_preview = false;
        let background = app.current_tab_id().unwrap();
        app.create_new_tab();
        let active = app.current_tab_id().unwrap();
        let base = vec![(small.clone(), 2.0), (large.clone(), 1.0)];
        app.replace_results_snapshot(base.clone(), false);
        let state = &mut app.shell.tabs.get_mut(0).unwrap().result_state;
        state.committed.base_results = base;
        state.result_sort_mode = ResultSortMode::SizeDesc;
        state.result_sort_scope = ResultSortScope::ShownResults;

        // Hold the actual worker until both tabs have queued their requests.
        let (start, gate) = mpsc::channel();
        let (tx, rx, worker) = spawn_sort_metadata_worker_with(
            Arc::new(AtomicBool::new(false)),
            Arc::downgrade(&app.shell.worker_bus.sort.repaint),
            move || {
                let _ = gate.recv();
            },
        );
        app.shell.worker_bus.sort.tx = tx;
        app.shell.worker_bus.sort.rx = rx;
        for foreground in [active_first, !active_first] {
            if foreground {
                app.set_result_sort_mode(ResultSortMode::SizeDesc);
            } else {
                assert!(
                    crate::app::result_reducer::request_background_sort_metadata(
                        &mut app,
                        background,
                        ResultSortMode::SizeDesc,
                        vec![small.clone(), large.clone()],
                        Some(91)
                    )
                );
            }
        }
        let a = app.shell.worker_bus.sort.pending_request_id.unwrap();
        let b = app
            .shell
            .tabs
            .get(0)
            .unwrap()
            .result_state
            .pending_sort_request_id
            .unwrap();
        start.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.shell.worker_bus.sort.in_progress
            || app.shell.tabs.get(0).unwrap().result_state.sort_in_progress
        {
            app.poll_sort_response();
            assert!(
                Instant::now() < deadline,
                "sort lost a tab, active_first={active_first}"
            );
            thread::yield_now();
        }
        assert_eq!(app.current_tab_id(), Some(active));
        assert_eq!(app.shell.runtime.results[0].0, large);
        let bg = &app.shell.tabs.get(0).unwrap().result_state;
        assert_eq!(bg.committed.results[0].0, large);
        assert_eq!(bg.committed.total_match_count, 91);
        assert_eq!(app.sort_request_tab(a), None);
        assert_eq!(app.sort_request_tab(b), None);
        drop(app);
        worker.join().unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shown_sort_collision_supersession_and_close_only_cancel_their_owner() {
    let root = test_root("shown-sort-replace");
    let mut app = FlistWalkerApp::new(root.clone(), 10, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    let bg = app.current_tab_id().unwrap();
    app.create_new_tab();
    let path = root.join("row");
    app.replace_results_snapshot(vec![(path.clone(), 1.0)], false);
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.shell.worker_bus.sort.rx = rx;
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    let old = requests.try_recv().unwrap();
    assert!(
        crate::app::result_reducer::request_background_sort_metadata(
            &mut app,
            bg,
            ResultSortMode::SizeAsc,
            vec![root.join("other")],
            None
        )
    );
    let other = requests.try_recv().unwrap();
    app.set_result_sort_mode(ResultSortMode::SizeAsc);
    let latest = requests.try_recv().unwrap();
    assert_eq!(old.route.strong_count(), 0);
    assert_eq!(app.sort_request_tab(old.request_id), None);
    assert_eq!(other.route.strong_count(), 1);
    app.close_tab_index(0);
    assert_eq!(other.route.strong_count(), 0);
    assert_eq!(latest.route.strong_count(), 1);

    for stale in [old, other] {
        responses
            .send(SortMetadataResponse {
                request_id: stale.request_id,
                mode: stale.mode,
                entries: vec![(path.clone(), SortMetadata::default())],
            })
            .unwrap();
    }
    app.poll_sort_response();
    assert!(!app.shell.cache.sort_metadata.contains(&path));
    assert_eq!(
        app.shell.worker_bus.sort.pending_request_id,
        Some(latest.request_id)
    );
    app.set_result_sort_mode(ResultSortMode::Score);
    assert_eq!(latest.route.strong_count(), 0);
    assert_eq!(app.sort_request_tab(latest.request_id), None);
}

#[test]
fn shown_sort_collision_root_replacement_revokes_old_metadata() {
    let root = test_root("shown-sort-root");
    let mut app = FlistWalkerApp::new(root.clone(), 10, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    app.replace_results_snapshot(vec![(root.join("row"), 1.0)], false);
    let (tx, requests) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.set_result_sort_mode(ResultSortMode::SizeAsc);
    let old = requests.try_recv().unwrap();
    assert!(app.try_retire_active_root_resources(root.join("next")));
    assert_eq!(app.sort_request_tab(old.request_id), None);
    assert_eq!(old.route.strong_count(), 0);
}

#[test]
fn shown_sort_collision_cache_clear_does_not_change_pending_order() {
    let root = test_root("shown-sort-cache-clear");
    let mut app = FlistWalkerApp::new(root.clone(), 10, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    let large = root.join("large");
    let small = root.join("small");
    app.replace_results_snapshot(vec![(small.clone(), 2.0), (large.clone(), 1.0)], false);
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.shell.worker_bus.sort.rx = rx;
    app.cache_sort_metadata(
        large.clone(),
        SortMetadata {
            size_bytes: Some(99),
            ..Default::default()
        },
    );
    app.set_result_sort_mode(ResultSortMode::SizeDesc);
    let req = requests.try_recv().unwrap();
    assert_eq!(req.paths, vec![small.clone()]);
    app.shell.worker_bus.sort.pending_total_match_count = Some(51);
    app.create_new_tab();
    app.clear_sort_metadata_cache();
    responses
        .send(SortMetadataResponse {
            request_id: req.request_id,
            mode: req.mode,
            entries: vec![(
                small,
                SortMetadata {
                    size_bytes: Some(1),
                    ..Default::default()
                },
            )],
        })
        .unwrap();
    app.poll_sort_response();
    let state = &app.shell.tabs.get(0).unwrap().result_state;
    assert!(!state.sort_in_progress);
    assert_eq!(state.committed.results[0].0, large);
    assert_eq!(state.committed.total_match_count, 51);
    assert!(!app.shell.cache.sort_metadata.contains(&large));
    app.switch_to_tab_index(0);
    assert_eq!(app.shell.runtime.results[0].0, large);
    assert_eq!(app.shell.runtime.total_match_count, 51);
}

#[test]
fn shown_sort_collision_yields_after_eight_stale_replies() {
    let root = test_root("shown-sort-batch");
    let mut app = FlistWalkerApp::new(root.clone(), 10, String::new());
    reset_index_request_state_for_test(&mut app);
    app.shell.ui.show_preview = false;
    let path = root.join("row");
    app.replace_results_snapshot(vec![(path.clone(), 1.0)], false);
    let (tx, requests) = mpsc::channel();
    let (responses, rx) = mpsc::channel();
    app.shell.worker_bus.sort.tx = tx;
    app.shell.worker_bus.sort.rx = rx;
    app.set_result_sort_mode(ResultSortMode::SizeAsc);
    let req = requests.try_recv().unwrap();
    for offset in (0..=8).rev() {
        responses
            .send(SortMetadataResponse {
                request_id: req.request_id + offset,
                mode: req.mode,
                entries: vec![(path.clone(), SortMetadata::default())],
            })
            .unwrap();
    }
    app.poll_sort_response();
    assert!(app.shell.worker_bus.sort.in_progress);
    assert!(!app.shell.cache.sort_metadata.contains(&path));
    for _ in 0..8 {
        app.poll_sort_response();
    }
    assert!(!app.shell.worker_bus.sort.in_progress);
    assert!(app.shell.cache.sort_metadata.contains(&path));
}

#[test]
fn shown_sort_collision_eviction_during_reply_finishes_without_retry() {
    for overlap in [false, true] {
        let root = test_root("shown-sort-too-many");
        let capacity = FlistWalkerApp::SORT_METADATA_CACHE_MAX;
        let n = if overlap { 2 } else { capacity + 1 };
        let mut app = FlistWalkerApp::new(root.clone(), n, String::new());
        reset_index_request_state_for_test(&mut app);
        app.shell.ui.show_preview = false;
        let rows = (0..n).map(|i| (root.join(i.to_string()), 1.0)).collect();
        app.replace_results_snapshot(rows, false);
        let (tx, requests) = mpsc::channel();
        let (responses, rx) = mpsc::channel();
        app.shell.worker_bus.sort.tx = tx;
        app.shell.worker_bus.sort.rx = rx;
        app.set_result_sort_mode(ResultSortMode::SizeDesc);
        let req = requests.try_recv().unwrap();
        if overlap {
            // Another tab fills the cache while the request is in flight. The
            // first returned path already exists and is now the oldest entry.
            for i in 0..capacity {
                let path = if i == 0 {
                    root.join("0")
                } else {
                    root.join(format!("other-{i}"))
                };
                app.cache_sort_metadata(path, SortMetadata::default());
            }
        }
        responses
            .send(SortMetadataResponse {
                request_id: req.request_id,
                mode: req.mode,
                entries: req
                    .paths
                    .into_iter()
                    .enumerate()
                    .map(|(i, path)| {
                        (
                            path,
                            SortMetadata {
                                size_bytes: Some((n - i) as u64),
                                ..Default::default()
                            },
                        )
                    })
                    .collect(),
            })
            .unwrap();
        app.poll_sort_response();
        assert!(!app.shell.worker_bus.sort.in_progress);
        assert!(requests.try_recv().is_err());
        assert_eq!(app.shell.runtime.results[0].0, root.join("0"));
        assert_eq!(app.shell.cache.sort_metadata.len(), capacity);
    }
}

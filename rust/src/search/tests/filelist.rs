use super::*;

fn repeated_letters(
    entries: &Arc<Vec<Entry>>,
    work: SearchWork<'_>,
    limit: usize,
) -> SearchResultSet {
    repeated_query(entries, work, limit, "aaa")
}

fn repeated_query(
    entries: &Arc<Vec<Entry>>,
    work: SearchWork<'_>,
    limit: usize,
    query: &str,
) -> SearchResultSet {
    let SearchRunOutcome::Completed(result, None) = rank_search_results_cancellable_with_cache(
        entries,
        query,
        Path::new("root"),
        limit,
        false,
        true,
        true,
        work,
        SearchSortMode::Score,
        SearchSortScope::ShownResults,
        &never_cancel,
        None,
    ) else {
        panic!("search failed")
    };
    result
}

#[test]
fn tc_155_filelist_completion_matches_one_pass_across_repeated_letters() {
    let root = Path::new("root");
    let cap = SearchPrefixCache::MAX_MATCHED_INDICES;
    fn search(entries: &Arc<Vec<Entry>>, work: SearchWork<'_>) -> SearchResultSet {
        repeated_letters(entries, work, 1)
    }
    // The bitmap can leave enough candidates for parallel scoring, or
    // narrow the same source to a serial search.
    for warm_bitmap in [None, Some(25_000), Some(cap + 2)] {
        let mut rows = vec![Entry::file(root.join("caaa"))];
        rows.extend((1..cap).map(|i| Entry::file(root.join(format!("a-a-a-{i}")))));
        if warm_bitmap.is_some() {
            // With eight threads aa-a and baaa straddle a chunk boundary.
            rows.resize(20 * 1024 - 1, Entry::file(root.join("miss")));
        }
        // The last row of the prefix leaves a word-break bonus in Skim's
        // compressed score matrix. The first row of the tail can observe it.
        rows.push(Entry::file(root.join("aa-a")));
        let entries = Arc::new(rows);
        let mut page = FileListScorePage::default();
        let mut cache = SearchPrefixCache::default();
        let first = search(&entries, SearchWork::Capture(&mut cache, &mut page));
        assert_eq!(first.total_match_count, cap + 1);
        assert_eq!(page.kinds.len(), 1);
        let prefix = page.prefix.as_ref().unwrap();
        let unchanged = search(&entries, SearchWork::Resume(&mut cache, prefix));
        assert_eq!(unchanged.results, first.results);
        assert_eq!(unchanged.total_match_count, first.total_match_count);
        assert_eq!(unchanged.evaluated_candidate_count, 0);
        let mut rows = Arc::try_unwrap(entries).unwrap();
        rows.push(Entry::file(root.join("baaa")));
        if let Some(count) = warm_bitmap {
            rows.resize(50_000, Entry::file(root.join("miss")));
            rows[50_000 - (count - cap - 2)..].fill(Entry::file(root.join("a-a-a")));
        }
        let entries = Arc::new(rows);
        if let Some(count) = warm_bitmap {
            // A bitmap collapses nonmatches across a chunk boundary.
            assert!(cache
                .bitmap_candidates(&entries, "aaa", &never_cancel)
                .is_none());
            let candidates = cache
                .bitmap_candidates(&entries, "aaa", &never_cancel)
                .unwrap();
            assert_eq!(candidates.len(), count);
        }
        let completed = search(&entries, SearchWork::Resume(&mut cache, prefix));
        let one_pass = search(&entries, SearchWork::Uncached);
        assert_eq!(completed.results, one_pass.results);
        if let Some(count) = warm_bitmap {
            let cached = search(&entries, SearchWork::Cached(&mut cache));
            assert_eq!(cached.evaluated_candidate_count, count);
            assert_eq!(cached.total_match_count, one_pass.total_match_count);
            assert_eq!(cached.results, one_pass.results);
        }
        let width = config::search_parallel_chunk_size(entries.len());
        let unchanged_chunks = config::search_threads() > 1
            && prefix.through >= config::search_parallel_threshold()
            && config::search_parallel_chunk_size(prefix.through) == width;
        let reusable = if unchanged_chunks {
            prefix.through / width * width
        } else {
            0
        };
        assert_eq!(
            completed.evaluated_candidate_count,
            entries.len() - reusable
        );
        assert_eq!(completed.total_match_count, warm_bitmap.unwrap_or(cap + 2));
    }
}

#[test]
fn tc_155_filelist_resume_replays_only_the_crossing_chunk() {
    // Use a child so the fixed pool and its threshold cannot race other tests.
    const CHILD: &str = "FLISTWALKER_TEST_RANK_BOUNDARY";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("tc_155_filelist_resume_replays_only_the_crossing_chunk")
            .env(CHILD, "1")
            .env("FLISTWALKER_SEARCH_THREADS", "8")
            .env("FLISTWALKER_SEARCH_PARALLEL_THRESHOLD", "25000")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
        return;
    }
    let root = Path::new("root");
    let row = |name: &str| Entry::file(root.join(name));
    let check_query = |query: &str, rows: Vec<Entry>, extra: Vec<Entry>, count, evaluated| {
        let through = rows.len();
        let entries = Arc::new(rows);
        let mut cache = SearchPrefixCache::default();
        let mut page = FileListScorePage::default();
        let partial = repeated_query(
            &entries,
            SearchWork::Capture(&mut cache, &mut page),
            4,
            query,
        );
        assert_eq!(
            partial.results,
            repeated_query(&entries, SearchWork::Uncached, 4, query).results
        );
        let prefix = page.prefix.as_ref().unwrap();
        let mut rows = Arc::try_unwrap(entries).unwrap();
        rows.extend(extra);
        let all = Arc::new(rows);
        // Cancellation during a parallel resume must leave the same
        // prefix usable for a retry, without publishing a partial result.
        if through == 33_791 {
            let calls = AtomicUsize::new(0);
            let canceled = rank_search_results_cancellable_with_cache(
                &all,
                query,
                root,
                4,
                false,
                true,
                true,
                SearchWork::Resume(&mut cache, prefix),
                SearchSortMode::Score,
                SearchSortScope::ShownResults,
                &|| calls.fetch_add(1, Ordering::Relaxed) >= 2,
                None,
            );
            assert_eq!(canceled, SearchRunOutcome::Canceled);
        }
        let completed = repeated_query(&all, SearchWork::Resume(&mut cache, prefix), 4, query);
        let expected = repeated_query(&all, SearchWork::Uncached, 4, query);
        assert_eq!(completed.results, expected.results, "through={through}");
        assert_eq!(completed.total_match_count, count);
        assert_eq!(completed.total_match_count, expected.total_match_count);
        assert_eq!(
            completed.evaluated_candidate_count, evaluated,
            "through={through}"
        );
        completed
    };
    // These keys have identical word boundaries but different matches.
    // Across the width change, all 64 rows in the partial chunk are needed:
    // the penultimate row leaves a bonus untouched by the last one.
    let mut fixed = vec![row("11-1000"); 65_536];
    fixed[65_534] = row("00-0111");
    let mut extra = vec![row("miss"); 2048];
    extra[0] = row("1000111");
    let completed = check_query("000", fixed, extra, 65_537, 2048 + 64);
    // The tail ties the earlier rows when scored in isolation, so it loses the cutoff.
    let query = compile_query("000", false, true).unwrap();
    let single_score = |name: &str| {
        let path = root.join(name);
        let candidate = query.prepare_candidate_with_kind(&path, Some(root), true, Some(false));
        query
            .evaluate(&candidate, crate::query::EvidenceLevel::WithSpans)
            .unwrap()
            .score
    };
    let score = single_score("11-1000");
    assert_eq!(single_score("1000111"), score);
    assert!(single_score("00-0111") < score);
    assert_eq!(completed.results, vec![(root.join("11-1000"), score); 4]);

    let check = |rows, extra, count, evaluated| check_query("aaa", rows, extra, count, evaluated);
    for (through, expected) in [
        (32_768, 2048),   // aligned, but the tail alone would be serial
        (32_769, 2049),   // one preceding row primes the matcher
        (33_791, 3071),   // all but one row in the crossing chunk
        (65_536, 67_584), // width changes from 1024 to 1056
    ] {
        let mut rows = vec![row("a-a-a"); through];
        rows[0] = row("caaa");
        rows[through - 1] = row("aa-a");
        let mut extra = vec![row("a-a-a"); 2048];
        extra[0] = row("baaa");
        // A second identical pair crosses a real one-pass chunk boundary.
        let width = config::search_parallel_chunk_size(through + extra.len());
        let boundary = ((through + 1) / width + 1) * width - through;
        extra[boundary - 1] = row("aa-a");
        extra[boundary] = row("baaa");
        check(rows, extra, through + 2048, expected);
    }
    // A uniform prefix may cross widths. One different chunk, even if it
    // looks uniform locally, invalidates that proof for the whole prefix.
    for mixed in [false, true] {
        let mut rows = (0..65_536)
            .map(|i| row(&format!("dir/{i:05}-aaa")))
            .collect::<Vec<_>>();
        if mixed {
            rows[1024..2048].fill(row("aa-a"));
            rows[2048..3072].fill(row("baaa"));
        }
        let mut extra = vec![row("a-a-a"); 2048];
        extra[0] = row("baaa");
        check(rows, extra, 67_584, if mixed { 67_584 } else { 2049 });
    }

    // Keys can differ without any candidate containing adjacent "aa".
    // The prefix scores are independent but the tail still needs history.
    let separated = (0..65_536).map(|i| row(&format!("a-{i}-a-a"))).collect();
    let mut extra = vec![row("miss"); 2048];
    extra[0] = row("baaa");
    check(separated, extra, 65_537, 2048 + 64);

    // Misses do not touch Skim. The last matching row may be anywhere
    // in the partial chunk, so the 64 prior positions must still be visited.
    let mut sparse = vec![row("aa-a"); 65_536];
    sparse[65_535] = row("miss");
    let mut extra = vec![row("miss"); 2048];
    extra[0] = row("baaa");
    check(sparse, extra, 65_536, 2048 + 64);

    // Omitting the last aa-a changes the score of baaa. Cover both a
    // serial run and a change of width with an otherwise nonmatching tail.
    for through in [20_001, 65_536] {
        let mut extra = vec![row("miss"); 2048];
        extra[0] = row("baaa");
        check(vec![row("aa-a"); through], extra, through + 1, 2049);
    }

    // Extending a cached prefix must reset at the original boundary but
    // carry across misses inside a run. Only the composed ガガガ needs
    // the boundary in the first case; the raw input would allow a split.
    for (prefix, query, bonus, fresh, carried) in [
        (
            "カ\u{3099}",
            "カ\u{3099}ガガ",
            "ガガ-ガ",
            "bガガガ",
            "cガガガ",
        ),
        ("aaa", "aaax", "aa-ax", "baaax", "caaax"),
    ] {
        let mut rows = vec![row("miss"); 50_000];
        let width = config::search_parallel_chunk_size(rows.len());
        rows[0] = row(prefix);
        rows[width - 1] = row(bonus);
        rows[width] = row(fresh);
        rows[2 * width] = row(bonus);
        rows[3 * width - 1] = row(carried);
        let entries = Arc::new(rows);
        let mut cache = SearchPrefixCache::default();
        let seed = repeated_query(&entries, SearchWork::Cached(&mut cache), 4, prefix);
        assert_eq!(seed.total_match_count, 5);
        let extended = repeated_query(&entries, SearchWork::Cached(&mut cache), 4, query);
        let expected = repeated_query(&entries, SearchWork::Uncached, 4, query);
        assert_eq!(extended.evaluated_candidate_count, seed.total_match_count);
        assert_eq!(extended.total_match_count, expected.total_match_count);
        assert_eq!(extended.results, expected.results, "{query}");
    }
}

#[test]
fn tc_155_filelist_dense_merge_avoids_allocating_the_combined_scores() {
    let root = Path::new("root");
    let width = 16_384;
    let limit = 1_024;
    let compiled = compile_query("aaa", false, true).unwrap();
    let ctx = SearchContext {
        root: Some(root),
        prefer_relative: true,
    };
    for count in [SearchPrefixCache::MAX_MATCHED_INDICES, 2 * width] {
        let mut rows = vec![Entry::file(root.join("a-a-a")); count];
        // The right chunk wins, then the left chunk wins all remaining ties.
        rows[count - 1] = Entry::file(root.join("aaa"));
        let layout = super::super::filelist::Layout {
            width: Some(width),
            leading: 0,
            skip: 0,
            runs: Default::default(),
        };
        let matches = execute::collect_filelist_runs(
            &rows,
            &compiled,
            ctx,
            &layout,
            Some(limit),
            &never_cancel,
        )
        .unwrap();
        assert_eq!(matches.total(), count);
        if count <= SearchPrefixCache::MAX_MATCHED_INDICES {
            assert_eq!(matches.scored.len(), count);
        } else {
            // Truncating after the append still owns space for both chunks.
            assert!(matches.scored.capacity() < count);
        }
        let ranked = top_ranked_scores(matches.scored, limit);
        assert_eq!(ranked.len(), limit);
        assert_eq!(ranked[0].index, count - 1);
        assert!(ranked[1..]
            .iter()
            .enumerate()
            .all(|(i, row)| row.index == i));
    }
}

#[test]
fn tc_155_filelist_continuation_keeps_only_dense_plain_score_pages() {
    let root = Path::new("root");
    let cap = SearchPrefixCache::MAX_MATCHED_INDICES;
    let entries = Arc::new(vec![Entry::file(root.join("old.txt")); cap + 1]);
    let capture = |term, regex, limit, sort| {
        let mut page = FileListScorePage::default();
        let mut cache = SearchPrefixCache::default();
        let result = rank_search_results_cancellable_with_cache(
            &entries,
            term,
            root,
            limit,
            regex,
            true,
            true,
            SearchWork::Capture(&mut cache, &mut page),
            sort,
            SearchSortScope::AllMatches,
            &never_cancel,
            None,
        );
        let SearchRunOutcome::Completed(matches, None) = result else {
            panic!("search failed")
        };
        assert_eq!(page.kinds.len(), matches.results.len());
        page.prefix
    };
    let score = SearchSortMode::Score;
    assert!(capture("txt", false, 1024, score).is_some());
    assert!(capture("txt", false, 1025, score).is_none());
    assert!(capture("txt", false, 17, SearchSortMode::NameAsc).is_none());
    assert!(capture("txt", true, 17, score).is_none());
    assert!(capture("ext:txt", false, 17, score).is_none());
    assert!(capture("missing", false, 17, score).is_none());
    let prefix = capture("txt", false, 17, score).unwrap();
    assert_eq!(prefix.through, cap + 1);
    assert_eq!(prefix.total, cap + 1);
    assert_eq!(prefix.best.len(), 17);
    let mut rows = Arc::try_unwrap(entries).unwrap();
    rows.push(Entry::file(root.join("txt")));
    rows.push(Entry::file(root.join("old.txt")));
    let entries = Arc::new(rows);
    let mut cache = SearchPrefixCache::default();
    let SearchRunOutcome::Completed(result, None) = rank_search_results_cancellable_with_cache(
        &entries,
        "txt",
        root,
        17,
        false,
        true,
        true,
        SearchWork::Resume(&mut cache, &prefix),
        score,
        SearchSortScope::AllMatches,
        &never_cancel,
        None,
    ) else {
        panic!("resume failed")
    };
    assert_eq!(result.total_match_count, cap + 3);
    assert_eq!(result.evaluated_candidate_count, 2);
    assert_eq!(result.results[0].0, root.join("txt"));
    assert!(cache
        .lookup_candidates(&entries, root, true, true, "txtX")
        .is_none());
}

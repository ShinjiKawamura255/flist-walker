use super::*;
use crate::query::EvidenceLevel;

fn paths() -> [PathBuf; 3] {
    ["caaa", "aa-a", "baaa"].map(|name| Path::new("root").join(name))
}

// Evaluate each file in isolation, as for highlighting, then keep input order on ties.
fn standalone_scores(paths: &[PathBuf]) -> Vec<(PathBuf, f64)> {
    let query = compile_query("aaa", false, true).unwrap();
    let mut expected = Vec::new();
    for path in paths {
        let candidate =
            query.prepare_candidate_with_kind(path, Some(Path::new("root")), true, Some(false));
        let score = query
            .evaluate(&candidate, EvidenceLevel::WithSpans)
            .unwrap()
            .score;
        expected.push((path.clone(), score));
    }
    expected.sort_by(|a, b| b.1.total_cmp(&a.1));
    expected
}

#[test]
fn tc_155_repeated_letters_score_each_candidate_independently() {
    let root = Path::new("root");
    let paths = paths();
    let expected = standalone_scores(&paths);
    assert_eq!(expected[0].0, paths[0]);
    assert_eq!(expected[1].0, paths[2]);
    assert_eq!(expected[0].1, expected[1].1);
    let actual = search_entries_with_scope("aaa", &paths, 3, false, true, Some(root), true);
    assert_eq!(actual, expected);
}

#[test]
fn tc_155_long_gap_does_not_inherit_the_previous_candidates_word_bonus() {
    // The gap penalty can exceed Skim's unreachable score even for "aba".
    // Keep the paths synthetic and unprefixed so the two suffixes line up.
    let prefix = format!("ab{}", "x".repeat(33_000));
    let query = compile_query("aba", false, true).unwrap();
    let mut ranker = query.ranker();
    for text in [format!("{prefix}x/a"), format!("{prefix}xaa")] {
        let path = Path::new(&text);
        let candidate = query.prepare_candidate_with_kind(path, None, false, Some(false));
        let single = query.evaluate(&candidate, EvidenceLevel::RankOnly).unwrap();
        let consecutive = ranker.rank_path(path, None, false, Some(false), || unreachable!());
        assert_eq!(consecutive, Some(single.score));
    }
}

fn search(entries: &Arc<Vec<Entry>>, work: SearchWork<'_>, limit: usize) -> SearchResultSet {
    let SearchRunOutcome::Completed(result, None) = rank_search_results_cancellable_with_cache(
        entries,
        "aaa",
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
fn tc_155_repeated_letters_keep_ties_across_search_threads() {
    // The search pool is process-wide. Do not change other tests' environment.
    const CHILD: &str = "FLISTWALKER_TEST_INDEPENDENT_SCORES";
    if std::env::var_os(CHILD).is_none() {
        for threads in [1, 2, 4, 8, 16, 32] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("search::tests::independent::tc_155_repeated_letters_keep_ties_across_search_threads")
                .env(CHILD, "1")
                .env("FLISTWALKER_SEARCH_THREADS", threads.to_string())
                .env("FLISTWALKER_SEARCH_PARALLEL_THRESHOLD", "25000")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "threads={threads}: {stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    }

    let paths = paths();
    let expected = standalone_scores(&paths);
    // At eight threads the last two hits straddle a chunk boundary, then share a chunk.
    for (last, limit) in [(20_480, 1), (20_481, 2)] {
        let mut rows = vec![Entry::file(Path::new("root").join("miss")); 50_000];
        for (index, path) in [0, last - 1, last].into_iter().zip(&paths) {
            rows[index] = Entry::file(path.clone());
        }
        let entries = Arc::new(rows);
        let mut cache = SearchPrefixCache::default();
        assert!(cache
            .bitmap_candidates(&entries, "aaa", &never_cancel)
            .is_none());
        let ordinary = search(&entries, SearchWork::Uncached, limit);
        let background = search(&entries, SearchWork::Background, limit);
        let cached = search(&entries, SearchWork::Cached(&mut cache), limit);
        assert_eq!(cached.evaluated_candidate_count, paths.len());
        for result in [ordinary, background, cached] {
            assert_eq!(result.total_match_count, paths.len());
            assert_eq!(result.results, expected[..limit], "last={last}");
        }
    }
}

#[test]
fn tc_155_repeated_letters_keep_the_first_tie_when_filelist_resumes() {
    let paths = paths();
    let expected = standalone_scores(&paths);
    let mut rows = vec![Entry::file(paths[1].clone()); SearchPrefixCache::MAX_MATCHED_INDICES + 1];
    rows[0] = Entry::file(paths[0].clone());
    let entries = Arc::new(rows);
    let mut cache = SearchPrefixCache::default();
    let mut page = FileListScorePage::default();
    let partial = search(&entries, SearchWork::Capture(&mut cache, &mut page), 1);
    assert_eq!(partial.results, expected[..1]);
    let mut rows = Arc::try_unwrap(entries).unwrap();
    rows.push(Entry::file(paths[2].clone()));
    let prefix = page.prefix.as_ref().unwrap();
    let completed = search(&Arc::new(rows), SearchWork::Resume(&mut cache, prefix), 1);
    assert_eq!(completed.total_match_count, partial.total_match_count + 1);
    assert_eq!(completed.results, expected[..1]);
}

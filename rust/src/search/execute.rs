use super::{
    config::{search_parallel_chunk_size, with_search_thread_pool},
    filelist::Layout,
    match_eval::{evaluate_candidate, evaluate_entry_candidate, SearchContext},
    SearchCandidateScore, SearchPrefixCache, SearchScoredMatches,
};
use crate::entry::EntryView;
use crate::query::{CompiledQuery, Ranker};
use rayon::prelude::*;
use std::path::Path;

pub(super) const CANCELLATION_CHECK_INTERVAL: usize = 256;

fn should_cancel(check: &(dyn Fn() -> bool + Sync), ordinal: usize) -> bool {
    ordinal.is_multiple_of(CANCELLATION_CHECK_INTERVAL) && check()
}

pub(super) fn collect_sequential(
    entries: &[&Path],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    candidate_indices: Option<&[usize]>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    let mut ranker = compiled.ranker();
    let mut scored = Vec::new();
    match candidate_indices {
        Some(indices) => {
            for (ordinal, index) in indices.iter().copied().enumerate() {
                if should_cancel(cancellation, ordinal) {
                    return None;
                }
                if let Some(item) = entries
                    .get(index)
                    .and_then(|path| evaluate_candidate(path, index, ordinal, ctx, &mut ranker))
                {
                    scored.push(item);
                }
            }
        }
        None => {
            for (index, path) in entries.iter().enumerate() {
                if should_cancel(cancellation, index) {
                    return None;
                }
                if let Some(item) = evaluate_candidate(path, index, index, ctx, &mut ranker) {
                    scored.push(item);
                }
            }
        }
    }
    Some(SearchScoredMatches { scored, omitted: 0 })
}

pub(super) fn collect_entries_sequential(
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    candidate_indices: Option<&[usize]>,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    let mut matches = SearchScoredMatches::default();
    if let Some(indices) = candidate_indices {
        return append_indices(
            matches,
            indices,
            entries,
            compiled,
            ctx,
            score_limit,
            cancellation,
        );
    }
    let mut ranker = compiled.ranker();
    for (index, entry) in entries.iter().enumerate() {
        if should_cancel(cancellation, index) {
            return None;
        }
        if let Some(item) = evaluate_entry_candidate(entry, index, index, ctx, &mut ranker) {
            matches.scored.push(item);
            matches.trim(score_limit);
        }
    }
    Some(matches)
}

fn append_indices(
    mut matches: SearchScoredMatches,
    indices: &[usize],
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    let mut ranker = compiled.ranker();
    for (ordinal, index) in indices.iter().copied().enumerate() {
        if should_cancel(cancellation, ordinal) {
            return None;
        }
        if let Some(item) = entries
            .get(index)
            .and_then(|entry| evaluate_entry_candidate(entry, index, index, ctx, &mut ranker))
        {
            matches.scored.push(item);
            matches.trim(score_limit);
        }
    }
    Some(matches)
}

// Bitmap and prefix membership are in source order. Filtered-out misses
// never reach Skim, so group by source chunk, not by contiguous positions.
pub(super) fn collect_cached_runs(
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    indices: &[usize],
    parallel: bool,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    debug_assert!(indices.is_sorted());
    let width = search_parallel_chunk_size(entries.len());
    let same_run = |a: &usize, b: &usize| a / width == b / width;
    let append = |matches, run: &[usize]| {
        append_indices(
            matches,
            run,
            entries,
            compiled,
            ctx,
            score_limit,
            cancellation,
        )
    };
    if !parallel {
        return indices
            .chunk_by(same_run)
            .try_fold(SearchScoredMatches::default(), append);
    }
    with_search_thread_pool(|| {
        indices
            .par_chunk_by(same_run)
            .try_fold(SearchScoredMatches::default, append)
            .try_reduce(SearchScoredMatches::default, |left, right| {
                merge_chunks(left, right, score_limit, cancellation)
            })
    })
}

// Keep the matcher and the output vector local to a chunk. Moving this
// state through a fallible fold per row dominates cheap misses on large
// FileLists. A worker can steal a nonadjacent chunk, so check cancellation
// from its first row and keep global ordinals for tie breaking only.
fn collect_chunks<T: Sync>(
    rows: &[T],
    compiled: &CompiledQuery,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
    evaluate: impl Fn(&T, usize, &mut Ranker<'_>) -> Option<SearchCandidateScore> + Sync,
) -> Option<SearchScoredMatches> {
    collect_runs(rows, None, compiled, score_limit, cancellation, evaluate)
}

fn collect_runs<T: Sync>(
    rows: &[T],
    layout: Option<&Layout>,
    compiled: &CompiledQuery,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
    evaluate: impl Fn(&T, usize, &mut Ranker<'_>) -> Option<SearchCandidateScore> + Sync,
) -> Option<SearchScoredMatches> {
    let width = layout.map_or_else(|| Some(search_parallel_chunk_size(rows.len())), |l| l.width);
    let collect = |base: usize, chunk: &[T]| {
        let mut ranker = compiled.ranker_with_runs(layout.map(|l| &l.runs));
        let skip = if base == 0 {
            layout.map_or(0, |l| l.skip)
        } else {
            0
        };
        let mut matches = SearchScoredMatches::default();
        for (offset, row) in chunk[skip..].iter().enumerate() {
            if should_cancel(cancellation, offset) {
                return None;
            }
            if let Some(item) = evaluate(row, base + skip + offset, &mut ranker) {
                matches.scored.push(item);
                // Parallel chunks already have a bounded size.
                if width.is_none() {
                    matches.trim(score_limit);
                }
            }
        }
        Some(matches)
    };
    let Some(width) = width else {
        return collect(0, rows);
    };
    with_search_thread_pool(|| {
        rows.par_chunks(width)
            .enumerate()
            .map(|(i, chunk)| collect(i * width, chunk))
            .try_reduce(SearchScoredMatches::default, |left, right| {
                merge_chunks(left, right, score_limit, cancellation)
            })
    })
}

fn merge_chunks(
    mut left: SearchScoredMatches,
    mut right: SearchScoredMatches,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    // A dense merge can append and partition many thousands
    // of scored rows after the last periodic cancellation check.
    if !right.scored.is_empty() && cancellation() {
        return None;
    }
    // Once membership cannot be cached, keep small pages before
    // growing the receiving Vec. Larger limits amortize selection
    // in append, where two full pages can already be expensive.
    if let Some(limit) = score_limit.filter(|limit| {
        super::SMALL_SCORE_LIMITS.contains(limit)
            && left.total() + right.total() > SearchPrefixCache::MAX_MATCHED_INDICES
    }) {
        left.keep_best(limit);
        right.keep_best(limit);
    }
    left.append(right, score_limit);
    Some(left)
}

// Use the complete snapshot's chunk boundaries, even when the new tail
// alone would be serial. Replay the start of a split chunk only to prime
// the matcher. Exclude those rows before counting or retaining top scores.
pub(super) fn collect_filelist_runs(
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    layout: &Layout,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    collect_runs(
        entries,
        Some(layout),
        compiled,
        score_limit,
        cancellation,
        |entry, i, ranker| {
            let index = i.saturating_sub(layout.leading);
            let hit = evaluate_entry_candidate(entry, index, index, ctx, ranker);
            if i < layout.leading {
                None
            } else {
                hit
            }
        },
    )
}

// Release the pool between batches so a background snapshot cannot
// occupy it until completion. Reuse the same compiled query throughout.
pub(super) const BACKGROUND_BATCH: usize = 32_768;

pub(super) fn collect_background(
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    let mut matches = SearchScoredMatches::default();
    for (i, chunk) in entries.chunks(BACKGROUND_BATCH).enumerate() {
        if cancellation() {
            return None;
        }
        let mut partial =
            collect_entries_parallel(chunk, compiled, ctx, None, score_limit, cancellation)?;
        let base = i * BACKGROUND_BATCH;
        for item in &mut partial.scored {
            item.index += base;
            item.ordinal += base;
        }
        matches.append(partial, score_limit);
    }
    Some(matches)
}

pub(super) fn collect_parallel(
    entries: &[&Path],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    candidate_indices: Option<&[usize]>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    match candidate_indices {
        Some(indices) => collect_chunks(
            indices,
            compiled,
            None,
            cancellation,
            |&index, ordinal, ranker| {
                evaluate_candidate(entries.get(index)?, index, ordinal, ctx, ranker)
            },
        ),
        None => collect_chunks(
            entries,
            compiled,
            None,
            cancellation,
            |path, index, ranker| evaluate_candidate(path, index, index, ctx, ranker),
        ),
    }
}

pub(super) fn collect_entries_parallel(
    entries: &[impl EntryView + Sync],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    candidate_indices: Option<&[usize]>,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    match candidate_indices {
        // A prefix cache narrows membership only. Ties use the source index.
        Some(indices) => collect_chunks(
            indices,
            compiled,
            score_limit,
            cancellation,
            |&index, _, ranker| {
                evaluate_entry_candidate(entries.get(index)?, index, index, ctx, ranker)
            },
        ),
        None => collect_chunks(
            entries,
            compiled,
            score_limit,
            cancellation,
            |entry, index, ranker| evaluate_entry_candidate(entry, index, index, ctx, ranker),
        ),
    }
}

#[test]
fn tc_155_ordinary_parallel_merge_limits_growth_only_for_small_score_pages() {
    let compiled = super::match_eval::compile_query("bulk-", false, true).unwrap();
    let collect = |rows: &[()], hits: usize, limit| {
        let matches = collect_chunks(rows, &compiled, limit, &|| false, |_, index, _| {
            (index < hits).then_some(SearchCandidateScore {
                index,
                ordinal: index,
                score: if index + 1 == hits { 1.0 } else { 0.0 },
            })
        })
        .unwrap();
        assert_eq!(matches.total(), hits);
        matches.scored
    };

    // Force two full, adjacent scoring chunks without allocating input rows.
    let width = 16_384;
    let rows = vec![(); width * 8 * super::config::search_threads()];
    assert_eq!(search_parallel_chunk_size(rows.len()), width);
    let hits = 2 * width;
    let scored = collect(&rows, hits, Some(1_024));
    assert!(scored.capacity() < hits);
    let ranked = super::top_ranked_scores(scored, 1_024);
    assert_eq!(ranked.len(), 1_024);
    assert_eq!(ranked[0].index, hits - 1);
    assert!(ranked[1..]
        .iter()
        .enumerate()
        .all(|(i, row)| row.index == i));

    // Cacheable sets and all-match sorts need every row. Larger limits keep
    // the existing post-merge selection threshold of max(cap, 2 * limit).
    let cap = SearchPrefixCache::MAX_MATCHED_INDICES;
    assert_eq!(collect(&rows[..cap], cap, Some(100)).len(), cap);
    let count = cap + 1;
    for (limit, kept) in [
        (None, count),
        (Some(0), 0),
        (Some(1_025), 1_025),
        (Some(cap / 2), cap / 2),
        (Some(cap / 2 + 1), count),
        (Some(usize::MAX), count),
    ] {
        assert_eq!(
            collect(&rows[..count], count, limit).len(),
            kept,
            "{limit:?}"
        );
    }
}

#[test]
fn tc_155_parallel_chunks_check_cancellation_from_each_start() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Exercise a chunk length between two cancellation checkpoints.
    let rows = vec![(); 20_000 * super::config::search_threads() + 1];
    let checks = AtomicUsize::new(0);
    let cancel = || {
        checks.fetch_add(1, Ordering::Relaxed);
        false
    };
    let compiled = super::match_eval::compile_query("file", false, true).unwrap();
    assert!(collect_chunks(&rows, &compiled, None, &cancel, |_, _, _| None).is_some());
    let expected: usize = rows
        .chunks(search_parallel_chunk_size(rows.len()))
        .map(|chunk| chunk.len().div_ceil(CANCELLATION_CHECK_INTERVAL))
        .sum();
    assert_eq!(checks.load(Ordering::Relaxed), expected);
}

#[test]
fn tc_155_stop_before_reducing_scored_chunks_after_an_edit() {
    use std::sync::atomic::{AtomicBool, Ordering};

    // A cancel can arrive after the last periodic check, just as the
    // reducer is about to join and select the scored candidates.
    let rows = [(); CANCELLATION_CHECK_INTERVAL - 1];
    let canceled = AtomicBool::new(false);
    let compiled = super::match_eval::compile_query("file", false, true).unwrap();
    let result = collect_chunks(
        &rows,
        &compiled,
        Some(10),
        &|| canceled.load(Ordering::Acquire),
        |_, index, _| {
            if index + 1 == rows.len() {
                canceled.store(true, Ordering::Release);
            }
            Some(SearchCandidateScore {
                index,
                ordinal: index,
                score: 1.0,
            })
        },
    );
    assert!(result.is_none());
}

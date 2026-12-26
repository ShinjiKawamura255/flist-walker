use super::{
    config::{search_parallel_chunk_size, with_search_thread_pool},
    match_eval::{evaluate_candidate, evaluate_entry_candidate, SearchContext},
    SearchCandidateScore, SearchScoredMatches,
};
use crate::entry::EntryView;
use crate::query::CompiledQuery;
use fuzzy_matcher::skim::SkimMatcherV2;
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
    let matcher = SkimMatcherV2::default();
    let mut scored = Vec::new();
    match candidate_indices {
        Some(indices) => {
            for (ordinal, index) in indices.iter().copied().enumerate() {
                if should_cancel(cancellation, ordinal) {
                    return None;
                }
                if let Some(item) = entries.get(index).and_then(|path| {
                    evaluate_candidate(path, index, ordinal, compiled, ctx, &matcher)
                }) {
                    scored.push(item);
                }
            }
        }
        None => {
            for (index, path) in entries.iter().enumerate() {
                if should_cancel(cancellation, index) {
                    return None;
                }
                if let Some(item) = evaluate_candidate(path, index, index, compiled, ctx, &matcher)
                {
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
    let matcher = SkimMatcherV2::default();
    let mut matches = SearchScoredMatches::default();
    match candidate_indices {
        Some(indices) => {
            for (ordinal, index) in indices.iter().copied().enumerate() {
                if should_cancel(cancellation, ordinal) {
                    return None;
                }
                if let Some(item) = entries.get(index).and_then(|entry| {
                    evaluate_entry_candidate(entry, index, index, compiled, ctx, &matcher)
                }) {
                    matches.scored.push(item);
                    matches.trim(score_limit);
                }
            }
        }
        None => {
            for (index, entry) in entries.iter().enumerate() {
                if should_cancel(cancellation, index) {
                    return None;
                }
                if let Some(item) =
                    evaluate_entry_candidate(entry, index, index, compiled, ctx, &matcher)
                {
                    matches.scored.push(item);
                    matches.trim(score_limit);
                }
            }
        }
    }
    Some(matches)
}

// Keep the matcher and the output vector local to a chunk. Moving this
// state through a fallible fold per row dominates cheap misses on large
// FileLists. A worker can steal a nonadjacent chunk, so check cancellation
// from its first row and keep global ordinals for tie breaking only.
fn collect_chunks<T: Sync>(
    rows: &[T],
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
    evaluate: impl Fn(&T, usize, &SkimMatcherV2) -> Option<SearchCandidateScore> + Sync,
) -> Option<SearchScoredMatches> {
    let chunk_size = search_parallel_chunk_size(rows.len());
    with_search_thread_pool(|| {
        rows.par_chunks(chunk_size)
            .enumerate()
            .map(|(chunk_index, chunk)| {
                let matcher = SkimMatcherV2::default();
                let base = chunk_index * chunk_size;
                let mut scored = Vec::new();
                for (offset, row) in chunk.iter().enumerate() {
                    if should_cancel(cancellation, offset) {
                        return None;
                    }
                    if let Some(item) = evaluate(row, base + offset, &matcher) {
                        scored.push(item);
                    }
                }
                Some(SearchScoredMatches { scored, omitted: 0 })
            })
            .try_reduce(SearchScoredMatches::default, |mut left, right| {
                left.append(right, score_limit);
                Some(left)
            })
    })
}

pub(super) fn collect_parallel(
    entries: &[&Path],
    compiled: &CompiledQuery,
    ctx: SearchContext<'_>,
    candidate_indices: Option<&[usize]>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<SearchScoredMatches> {
    match candidate_indices {
        Some(indices) => collect_chunks(indices, None, cancellation, |&index, ordinal, matcher| {
            evaluate_candidate(entries.get(index)?, index, ordinal, compiled, ctx, matcher)
        }),
        None => collect_chunks(entries, None, cancellation, |path, index, matcher| {
            evaluate_candidate(path, index, index, compiled, ctx, matcher)
        }),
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
        Some(indices) => {
            collect_chunks(indices, score_limit, cancellation, |&index, _, matcher| {
                evaluate_entry_candidate(entries.get(index)?, index, index, compiled, ctx, matcher)
            })
        }
        None => collect_chunks(
            entries,
            score_limit,
            cancellation,
            |entry, index, matcher| {
                evaluate_entry_candidate(entry, index, index, compiled, ctx, matcher)
            },
        ),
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
    assert!(collect_chunks(&rows, None, &cancel, |_, _, _| None).is_some());
    let expected: usize = rows
        .chunks(search_parallel_chunk_size(rows.len()))
        .map(|chunk| chunk.len().div_ceil(CANCELLATION_CHECK_INTERVAL))
        .sum();
    assert_eq!(checks.load(Ordering::Relaxed), expected);
}

use super::{IndexedScore, SearchCandidateScore};
use crate::entry::EntryView;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

fn compare_scored_candidates(a: &SearchCandidateScore, b: &SearchCandidateScore) -> Ordering {
    b.score
        .partial_cmp(&a.score)
        .unwrap_or(Ordering::Equal)
        .then_with(|| a.ordinal.cmp(&b.ordinal))
}

pub(crate) fn sort_scored_matches(scored: &mut [SearchCandidateScore]) {
    scored.sort_unstable_by(compare_scored_candidates);
}

pub(super) fn retain_top_scores(scored: &mut Vec<SearchCandidateScore>, limit: usize) {
    if limit == 0 {
        scored.clear();
    } else if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, compare_scored_candidates);
        scored.truncate(limit);
    }
}

pub(crate) fn top_ranked_scores(
    mut scored: Vec<SearchCandidateScore>,
    limit: usize,
) -> Vec<IndexedScore> {
    retain_top_scores(&mut scored, limit);
    sort_scored_matches(&mut scored);
    scored
        .into_iter()
        .map(|item| IndexedScore {
            index: item.index,
            score: item.score,
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn filter_search_results(
    results: Vec<(PathBuf, f64)>,
    root: &Path,
    query: &str,
    prefer_relative: bool,
    use_regex: bool,
    ignore_case: bool,
) -> Vec<(PathBuf, f64)> {
    if use_regex {
        return results;
    }

    results
        .into_iter()
        .filter(|(path, _)| {
            crate::query::has_visible_match(path, root, query, prefer_relative, ignore_case)
        })
        .collect()
}

pub(super) fn scored_indices_to_paths(
    entries: &[impl EntryView + Sync],
    scored: &[IndexedScore],
    limit: usize,
    mut row_directories: Option<&mut Vec<Option<bool>>>,
) -> Vec<(PathBuf, f64)> {
    scored
        .iter()
        .take(limit)
        .filter_map(|item| {
            let entry = entries.get(item.index)?;
            if let Some(directories) = row_directories.as_mut() {
                directories.push(entry.kind().and_then(|k| k.is_dir));
            }
            Some((entry.path().to_path_buf(), item.score))
        })
        .collect()
}

pub(super) fn materialize_scored_entries(
    entries: &[&Path],
    scored: Vec<IndexedScore>,
) -> Vec<(PathBuf, f64)> {
    scored
        .into_iter()
        .filter_map(|item| {
            entries
                .get(item.index)
                .map(|path| (path.to_path_buf(), item.score))
        })
        .collect()
}

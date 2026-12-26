mod cache;
mod config;
mod execute;
mod filelist;
mod match_eval;
mod rank;

use crate::entry::{Entry, EntryView};
use std::panic::RefUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, warn};

pub use cache::SearchPrefixCache;
#[cfg(windows)]
#[doc(hidden)]
pub use config::prepare_windows_gui_search_pool;
use config::{resolve_execution_mode, SearchExecutionMode};
use execute::{
    collect_entries_parallel, collect_entries_sequential, collect_parallel, collect_sequential,
    CANCELLATION_CHECK_INTERVAL,
};
pub(crate) use filelist::{FileListScorePage, RankedPrefix};
use match_eval::{compile_query, SearchContext};
#[cfg(test)]
pub(crate) use rank::filter_search_results;
use rank::{
    materialize_scored_entries, scored_indices_to_paths, sort_scored_matches, top_ranked_scores,
};

const SMALL_SCORE_LIMITS: std::ops::RangeInclusive<usize> = 1..=1_024;

#[derive(Debug, Clone, PartialEq)]
pub struct IndexedScore {
    pub index: usize,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SearchCandidateScore {
    pub(crate) index: usize,
    pub(crate) score: f64,
    ordinal: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct SearchScoredMatches {
    pub(crate) scored: Vec<SearchCandidateScore>,
    omitted: usize,
}

impl SearchScoredMatches {
    fn total(&self) -> usize {
        self.omitted + self.scored.len()
    }

    fn keep_best(&mut self, limit: usize) {
        if self.scored.len() > limit {
            self.omitted += self.scored.len() - limit;
            rank::retain_top_scores(&mut self.scored, limit);
        }
    }

    fn trim(&mut self, score_limit: Option<usize>) {
        let Some(limit) = score_limit else { return };
        // Every omitted row already has at least limit better rows in its
        // subset under the final score / source order.
        // Smaller sets must retain their complete membership for a later
        // prefix lookup. For larger limits, amortize selection over a page.
        let threshold = SearchPrefixCache::MAX_MATCHED_INDICES.max(limit.saturating_mul(2));
        if self.scored.len() > threshold {
            self.keep_best(limit);
        }
    }

    fn append(&mut self, mut other: Self, score_limit: Option<usize>) {
        self.omitted += other.omitted;
        // An empty Rayon identity can take ownership of the first chunk.
        if self.scored.is_empty() {
            self.scored = other.scored;
        } else {
            self.scored.append(&mut other.scored);
        }
        self.trim(score_limit);
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchResultSet {
    pub results: Vec<(PathBuf, f64)>,
    pub total_match_count: usize,
    pub evaluated_candidate_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSortMode {
    #[default]
    Score,
    NameAsc,
    NameDesc,
    PathAsc,
    PathDesc,
    ModifiedDesc,
    ModifiedAsc,
    CreatedDesc,
    CreatedAsc,
    SizeDesc,
    SizeAsc,
}

impl SearchSortMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Score => "Score",
            Self::NameAsc => "Name (A-Z)",
            Self::NameDesc => "Name (Z-A)",
            Self::PathAsc => "Path (A-Z)",
            Self::PathDesc => "Path (Z-A)",
            Self::ModifiedDesc => "Modified (New)",
            Self::ModifiedAsc => "Modified (Old)",
            Self::CreatedDesc => "Created (New)",
            Self::CreatedAsc => "Created (Old)",
            Self::SizeDesc => "Size (Large)",
            Self::SizeAsc => "Size (Small)",
        }
    }

    pub fn uses_metadata(self) -> bool {
        matches!(
            self,
            Self::ModifiedDesc
                | Self::ModifiedAsc
                | Self::CreatedDesc
                | Self::CreatedAsc
                | Self::SizeDesc
                | Self::SizeAsc
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchSortScope {
    #[default]
    ShownResults,
    AllMatches,
}

impl SearchSortScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShownResults => "Shown results",
            Self::AllMatches => "All matches",
        }
    }

    pub fn sorts_all_matches_before_limit(self, mode: SearchSortMode) -> bool {
        self == Self::AllMatches && mode != SearchSortMode::Score
    }
}

pub type SearchResultSortMode = SearchSortMode;
pub type SearchResultSortScope = SearchSortScope;

#[derive(Debug, PartialEq)]
pub(crate) enum SearchRunOutcome {
    Completed(SearchResultSet, Option<String>),
    Canceled,
}

fn never_cancel() -> bool {
    false
}

#[allow(clippy::too_many_arguments)]
pub fn rank_search_results(
    entries: &Arc<Vec<Entry>>,
    query: &str,
    root: &Path,
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    prefer_relative: bool,
    prefix_cache: &mut SearchPrefixCache,
    sort_mode: SearchSortMode,
    sort_scope: SearchSortScope,
) -> (SearchResultSet, Option<String>) {
    match rank_search_results_cancellable_with_cache(
        entries,
        query,
        root,
        limit,
        use_regex,
        ignore_case,
        prefer_relative,
        SearchWork::Cached(prefix_cache),
        sort_mode,
        sort_scope,
        &never_cancel,
        None,
    ) {
        SearchRunOutcome::Completed(result_set, error) => (result_set, error),
        SearchRunOutcome::Canceled => unreachable!("non-cancellable search was canceled"),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn rank_search_results_uncached(
    entries: &Arc<Vec<Entry>>,
    query: &str,
    root: &Path,
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    prefer_relative: bool,
    sort_mode: SearchSortMode,
    sort_scope: SearchSortScope,
) -> (SearchResultSet, Option<String>) {
    match rank_search_results_cancellable_with_cache(
        entries,
        query,
        root,
        limit,
        use_regex,
        ignore_case,
        prefer_relative,
        SearchWork::Uncached,
        sort_mode,
        sort_scope,
        &never_cancel,
        None,
    ) {
        SearchRunOutcome::Completed(result_set, error) => (result_set, error),
        SearchRunOutcome::Canceled => unreachable!("non-cancellable search was canceled"),
    }
}

pub(crate) enum SearchWork<'a> {
    Cached(&'a mut SearchPrefixCache),
    Capture(&'a mut SearchPrefixCache, &'a mut FileListScorePage),
    // The caller has verified the request, query, policy and append-only
    // membership of the exact FileList that supplied the score page.
    Resume(&'a mut SearchPrefixCache, &'a RankedPrefix),
    Uncached,
    Background,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rank_search_results_cancellable_with_cache(
    entries: &Arc<Vec<impl EntryView + Send + Sync + RefUnwindSafe + 'static>>,
    query: &str,
    root: &Path,
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    prefer_relative: bool,
    work: SearchWork<'_>,
    sort_mode: SearchSortMode,
    sort_scope: SearchSortScope,
    cancellation: &(dyn Fn() -> bool + Sync),
    row_directories: Option<&mut Vec<Option<bool>>>,
) -> SearchRunOutcome {
    if cancellation() {
        return SearchRunOutcome::Canceled;
    }
    let query = query.trim();
    let background = matches!(work, SearchWork::Background);
    let (mut prefix_cache, page, prefix) = match work {
        SearchWork::Cached(cache) => (Some(cache), None, None),
        SearchWork::Capture(cache, page) => (Some(cache), Some(page), None),
        SearchWork::Resume(cache, prefix) => (Some(cache), None, Some(prefix)),
        SearchWork::Uncached | SearchWork::Background => (None, None, None),
    };
    let resuming = prefix.is_some();
    let resumable = (page.is_some() || resuming)
        && filelist::Scoring::supports(query, use_regex, sort_mode, limit);
    let scoring = if resumable {
        filelist::Scoring::new(query, entries.len(), limit, prefix)
    } else {
        filelist::Scoring::default()
    };
    // Even a correct membership bitmap can shift matcher boundaries.
    let cached_candidates = if use_regex || resuming || scoring.layout.is_some() {
        None
    } else {
        prefix_cache.as_deref_mut().and_then(|cache| {
            cache
                .lookup_candidates(entries, root, ignore_case, prefer_relative, query)
                .or_else(|| cache.bitmap_candidates(entries, query, cancellation))
        })
    };
    let evaluated_candidate_count = if query.is_empty() {
        0
    } else {
        cached_candidates
            .as_ref()
            .map_or(scoring.evaluated(entries.len()), |candidates| {
                candidates.len()
            })
    };
    let (mut scored_matches, extension_matches_empty) = if query.is_empty() {
        let mut scored = Vec::with_capacity(entries.len());
        for (index, _) in entries.iter().enumerate() {
            if index.is_multiple_of(CANCELLATION_CHECK_INTERVAL) && cancellation() {
                return SearchRunOutcome::Canceled;
            }
            scored.push(SearchCandidateScore {
                index,
                score: 0.0,
                ordinal: index,
            });
        }
        (SearchScoredMatches { scored, omitted: 0 }, false)
    } else {
        match try_collect_entry_matches_cancellable(
            query,
            &entries[scoring.start()..],
            SearchCollectOptions {
                use_regex,
                ignore_case,
                root: Some(root),
                prefer_relative,
                candidate_indices: cached_candidates.as_ref().map(|items| items.as_slice()),
                mode: SearchExecutionMode::Auto,
            },
            background,
            scoring.layout.as_ref(),
            (!sort_scope.sorts_all_matches_before_limit(sort_mode)).then_some(limit),
            cancellation,
        ) {
            Ok(Some(scored_matches)) => scored_matches,
            Ok(None) => return SearchRunOutcome::Canceled,
            Err(err) => {
                return SearchRunOutcome::Completed(SearchResultSet::default(), Some(err));
            }
        }
    };
    if cancellation() {
        return SearchRunOutcome::Canceled;
    }
    if let Some(prefix) = scoring.prefix {
        prefix.merge(&mut scored_matches);
    }
    let total_match_count = scored_matches.total();
    if let Some(prefix_cache) = prefix_cache {
        // Regression guard: regex matches are not a safe candidate superset for a
        // later plain prefix extension. Keep both cache lookup and storage plain-only.
        if !use_regex
            && SearchPrefixCache::is_cacheable_query(query)
            && total_match_count <= SearchPrefixCache::MAX_MATCHED_INDICES
        {
            // A prefix supplies membership only. Its scores cannot break ties
            // for a later query and need not be cloned or sorted.
            let matched_indices = scored_matches
                .scored
                .iter()
                .map(|item| item.index)
                .collect();
            prefix_cache.maybe_store(
                entries,
                root,
                ignore_case,
                prefer_relative,
                query,
                matched_indices,
            );
        }
    }
    let ranked = match sort_mode {
        SearchSortMode::NameAsc | SearchSortMode::NameDesc
            if sort_scope.sorts_all_matches_before_limit(sort_mode) =>
        {
            top_name_sorted_scores(entries, scored_matches.scored, limit, sort_mode)
        }
        SearchSortMode::PathAsc | SearchSortMode::PathDesc
            if sort_scope.sorts_all_matches_before_limit(sort_mode) =>
        {
            top_path_sorted_scores(entries, scored_matches.scored, limit, sort_mode)
        }
        _ if sort_scope.sorts_all_matches_before_limit(sort_mode) => {
            let Some(ranked) = top_metadata_sorted_scores(
                entries,
                scored_matches.scored,
                limit,
                sort_mode,
                cancellation,
            ) else {
                return SearchRunOutcome::Canceled;
            };
            ranked
        }
        _ => top_ranked_scores(scored_matches.scored, limit),
    };
    let results = scored_indices_to_paths(
        entries,
        &ranked,
        limit,
        row_directories.filter(|_| extension_matches_empty),
    );
    if let Some(page) = page {
        page.kinds.extend(
            ranked
                .iter()
                .take(limit)
                .filter_map(|score| entries.get(score.index).map(EntryView::kind)),
        );
        if resumable {
            page.prefix = scoring.capture(entries.len(), total_match_count, ranked);
        }
    }
    if cancellation() {
        return SearchRunOutcome::Canceled;
    }
    SearchRunOutcome::Completed(
        SearchResultSet {
            results,
            total_match_count,
            evaluated_candidate_count,
        },
        None,
    )
}

fn entry_name_key(entry: &impl EntryView) -> String {
    entry
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn entry_path_key(entry: &impl EntryView) -> String {
    crate::path_utils::path_key(entry.path()).replace('\\', "/")
}

fn top_name_sorted_scores(
    entries: &[impl EntryView + Sync],
    scored: Vec<SearchCandidateScore>,
    limit: usize,
    mode: SearchSortMode,
) -> Vec<IndexedScore> {
    let desc = mode == SearchSortMode::NameDesc;
    let mut items = scored
        .into_iter()
        .filter_map(|item| {
            let entry = entries.get(item.index)?;
            Some((item, entry_name_key(entry), entry_path_key(entry)))
        })
        .collect::<Vec<_>>();
    items.sort_unstable_by(|a, b| {
        let cmp =
            a.1.cmp(&b.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.ordinal.cmp(&b.0.ordinal));
        if desc {
            cmp.reverse()
        } else {
            cmp
        }
    });
    items
        .into_iter()
        .take(limit)
        .map(|(item, _, _)| IndexedScore {
            index: item.index,
            score: item.score,
        })
        .collect()
}

fn top_path_sorted_scores(
    entries: &[impl EntryView + Sync],
    scored: Vec<SearchCandidateScore>,
    limit: usize,
    mode: SearchSortMode,
) -> Vec<IndexedScore> {
    if limit == 0 {
        return Vec::new();
    }
    let desc = mode == SearchSortMode::PathDesc;
    let mut items = scored
        .into_iter()
        .filter_map(|item| {
            let entry = entries.get(item.index)?;
            Some((item, entry_path_key(entry)))
        })
        .collect::<Vec<_>>();
    let compare = |a: &(SearchCandidateScore, String), b: &(SearchCandidateScore, String)| {
        let cmp = a.1.cmp(&b.1).then_with(|| a.0.ordinal.cmp(&b.0.ordinal));
        if desc {
            cmp.reverse()
        } else {
            cmp
        }
    };
    if items.len() > limit {
        // A FileList can already be in the requested path order.
        if !items.is_sorted_by(|a, b| compare(a, b).is_le()) {
            items.select_nth_unstable_by(limit - 1, compare);
            items[..limit].sort_unstable_by(compare);
        }
        items.truncate(limit);
    } else {
        items.sort_unstable_by(compare);
    }
    items
        .into_iter()
        .map(|(item, _)| IndexedScore {
            index: item.index,
            score: item.score,
        })
        .collect()
}

fn top_metadata_sorted_scores(
    entries: &[impl EntryView + Sync],
    scored: Vec<SearchCandidateScore>,
    limit: usize,
    mode: SearchSortMode,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<IndexedScore>> {
    let desc = matches!(
        mode,
        SearchSortMode::ModifiedDesc | SearchSortMode::CreatedDesc | SearchSortMode::SizeDesc
    );
    let mut items = Vec::with_capacity(scored.len());
    for (ordinal, item) in scored.into_iter().enumerate() {
        if ordinal.is_multiple_of(CANCELLATION_CHECK_INTERVAL) && cancellation() {
            return None;
        }
        if let Some(entry) = entries.get(item.index) {
            let metadata = std::fs::metadata(entry.path()).ok();
            let timestamp = match mode {
                SearchSortMode::ModifiedDesc | SearchSortMode::ModifiedAsc => {
                    metadata.as_ref().and_then(|meta| meta.modified().ok())
                }
                SearchSortMode::CreatedDesc | SearchSortMode::CreatedAsc => {
                    metadata.as_ref().and_then(|meta| meta.created().ok())
                }
                _ => None,
            };
            let size_bytes = match mode {
                SearchSortMode::SizeDesc | SearchSortMode::SizeAsc => metadata
                    .as_ref()
                    .filter(|meta| meta.is_file())
                    .map(|meta| meta.len()),
                _ => None,
            };
            items.push((
                item,
                entry_name_key(entry),
                entry_path_key(entry),
                timestamp,
                size_bytes,
            ));
        }
    }
    items.sort_unstable_by(|a, b| {
        let value_cmp = if matches!(mode, SearchSortMode::SizeDesc | SearchSortMode::SizeAsc) {
            compare_optional_sort_value(a.4, b.4, desc)
        } else {
            compare_optional_sort_value(a.3, b.3, desc)
        };
        value_cmp
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.0.ordinal.cmp(&b.0.ordinal))
    });
    Some(
        items
            .into_iter()
            .take(limit)
            .map(|(item, _, _, _, _)| IndexedScore {
                index: item.index,
                score: item.score,
            })
            .collect(),
    )
}

fn compare_optional_sort_value<T: Ord>(
    a: Option<T>,
    b: Option<T>,
    desc: bool,
) -> std::cmp::Ordering {
    match (a, b) {
        (Some(a), Some(b)) => {
            if desc {
                b.cmp(&a)
            } else {
                a.cmp(&b)
            }
        }
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

pub(crate) fn try_collect_search_matches(
    query: &str,
    entries: &[&Path],
    use_regex: bool,
    ignore_case: bool,
    root: Option<&Path>,
    prefer_relative: bool,
    candidate_indices: Option<&[usize]>,
) -> Result<SearchScoredMatches, String> {
    try_collect_search_matches_with_mode(
        query,
        entries,
        SearchCollectOptions {
            use_regex,
            ignore_case,
            root,
            prefer_relative,
            candidate_indices,
            mode: SearchExecutionMode::Auto,
        },
    )
}

fn try_collect_entry_matches_cancellable(
    query: &str,
    entries: &[impl EntryView + Sync],
    options: SearchCollectOptions<'_>,
    background: bool,
    layout: Option<&filelist::Layout>,
    score_limit: Option<usize>,
    cancellation: &(dyn Fn() -> bool + Sync),
) -> Result<Option<(SearchScoredMatches, bool)>, String> {
    debug_assert!(!query.is_empty());
    let compiled = compile_query(query, options.use_regex, options.ignore_case)?;
    let ctx = SearchContext {
        root: options.root,
        prefer_relative: options.prefer_relative,
    };
    let scores = if let Some(layout) = layout {
        debug_assert!(options.candidate_indices.is_none() && !background && !options.use_regex);
        execute::collect_filelist_runs(entries, &compiled, ctx, layout, score_limit, cancellation)
    } else if let Some(indices) = options.candidate_indices.filter(|_| {
        !compiled.can_split_skim_run()
            && resolve_execution_mode(options.mode, entries.len()) == SearchExecutionMode::Parallel
    }) {
        // Preserve the full scan's matcher boundaries even when the reduced
        // set is small enough to score on the calling worker.
        let parallel =
            resolve_execution_mode(options.mode, indices.len()) == SearchExecutionMode::Parallel;
        execute::collect_cached_runs(
            entries,
            &compiled,
            ctx,
            indices,
            parallel,
            score_limit,
            cancellation,
        )
    } else {
        let candidate_count = options
            .candidate_indices
            .map_or(entries.len(), |items| items.len());
        match resolve_execution_mode(options.mode, candidate_count) {
            SearchExecutionMode::Parallel
                if background && entries.len() > execute::BACKGROUND_BATCH =>
            {
                debug_assert!(options.candidate_indices.is_none());
                execute::collect_background(entries, &compiled, ctx, score_limit, cancellation)
            }
            SearchExecutionMode::Parallel => collect_entries_parallel(
                entries,
                &compiled,
                ctx,
                options.candidate_indices,
                score_limit,
                cancellation,
            ),
            SearchExecutionMode::Sequential => collect_entries_sequential(
                entries,
                &compiled,
                ctx,
                options.candidate_indices,
                score_limit,
                cancellation,
            ),
            SearchExecutionMode::Auto => unreachable!(),
        }
    };
    Ok(scores.map(|scores| {
        (
            scores,
            options.use_regex && compiled.extension_can_match_empty(),
        )
    }))
}

#[derive(Clone, Copy)]
struct SearchCollectOptions<'a> {
    use_regex: bool,
    ignore_case: bool,
    root: Option<&'a Path>,
    prefer_relative: bool,
    candidate_indices: Option<&'a [usize]>,
    mode: SearchExecutionMode,
}

fn try_collect_search_matches_with_mode(
    query: &str,
    entries: &[&Path],
    options: SearchCollectOptions<'_>,
) -> Result<SearchScoredMatches, String> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(SearchScoredMatches::default());
    }

    let compiled = compile_query(query, options.use_regex, options.ignore_case)?;
    let ctx = SearchContext {
        root: options.root,
        prefer_relative: options.prefer_relative,
    };
    let candidate_count = options
        .candidate_indices
        .map_or(entries.len(), |items| items.len());
    let execution = resolve_execution_mode(options.mode, candidate_count);
    Ok(match execution {
        SearchExecutionMode::Sequential => collect_sequential(
            entries,
            &compiled,
            ctx,
            options.candidate_indices,
            &never_cancel,
        )
        .expect("non-cancellable path collection was canceled"),
        SearchExecutionMode::Parallel => collect_parallel(
            entries,
            &compiled,
            ctx,
            options.candidate_indices,
            &never_cancel,
        )
        .expect("non-cancellable path collection was canceled"),
        SearchExecutionMode::Auto => unreachable!(),
    })
}

pub fn search_entries(
    query: &str,
    entries: &[PathBuf],
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
) -> Vec<(PathBuf, f64)> {
    search_entries_with_scope(query, entries, limit, use_regex, ignore_case, None, false)
}

pub fn try_search_entries_with_scope(
    query: &str,
    entries: &[PathBuf],
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    root: Option<&Path>,
    prefer_relative: bool,
) -> Result<Vec<(PathBuf, f64)>, String> {
    Ok(try_search_entries_with_scope_and_count(
        query,
        entries,
        limit,
        use_regex,
        ignore_case,
        root,
        prefer_relative,
    )?
    .results)
}

pub(crate) fn try_search_entries_with_scope_and_count(
    query: &str,
    entries: &[PathBuf],
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    root: Option<&Path>,
    prefer_relative: bool,
) -> Result<SearchResultSet, String> {
    let started_at = Instant::now();
    let path_refs = entries.iter().map(PathBuf::as_path).collect::<Vec<_>>();
    let scored = try_collect_search_matches(
        query,
        &path_refs,
        use_regex,
        ignore_case,
        root,
        prefer_relative,
        None,
    )?;
    let total_match_count = scored.scored.len();
    let results = materialize_scored_entries(&path_refs, top_ranked_scores(scored.scored, limit));
    let elapsed_ms = started_at.elapsed().as_millis();
    debug!(
        query,
        entry_count = entries.len(),
        limit,
        use_regex,
        ignore_case,
        prefer_relative,
        elapsed_ms,
        "search completed"
    );
    if elapsed_ms >= 100 {
        warn!(
            query,
            entry_count = entries.len(),
            limit,
            elapsed_ms,
            "search latency exceeded 100ms target"
        );
    }
    Ok(SearchResultSet {
        results,
        total_match_count,
        evaluated_candidate_count: entries.len(),
    })
}

pub fn try_search_entries_indexed_with_scope(
    query: &str,
    entries: &[PathBuf],
    use_regex: bool,
    ignore_case: bool,
    root: Option<&Path>,
    prefer_relative: bool,
    candidate_indices: Option<&[usize]>,
) -> Result<Vec<IndexedScore>, String> {
    let path_refs = entries.iter().map(PathBuf::as_path).collect::<Vec<_>>();
    let mut scored = try_collect_search_matches(
        query,
        &path_refs,
        use_regex,
        ignore_case,
        root,
        prefer_relative,
        candidate_indices,
    )?
    .scored;
    sort_scored_matches(&mut scored);
    Ok(scored
        .into_iter()
        .map(|item| IndexedScore {
            index: item.index,
            score: item.score,
        })
        .collect())
}

pub fn search_entries_with_scope(
    query: &str,
    entries: &[PathBuf],
    limit: usize,
    use_regex: bool,
    ignore_case: bool,
    root: Option<&Path>,
    prefer_relative: bool,
) -> Vec<(PathBuf, f64)> {
    try_search_entries_with_scope(
        query,
        entries,
        limit,
        use_regex,
        ignore_case,
        root,
        prefer_relative,
    )
    .unwrap_or_default()
}

#[cfg(test)]
mod tests;

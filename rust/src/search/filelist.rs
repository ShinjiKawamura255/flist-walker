//! Completing an append-only FileList search with the same scores as one pass.
use super::{
    IndexedScore, SearchCandidateScore, SearchPrefixCache, SearchScoredMatches, SearchSortMode,
};
use std::sync::Arc;

#[derive(Debug, Default)]
pub(crate) struct FileListScorePage {
    pub(crate) kinds: Vec<Option<crate::entry::EntryKind>>,
    pub(crate) prefix: Option<Arc<RankedPrefix>>,
}

// Keep only the total and the best source positions and scores after the loan.
#[derive(Debug)]
pub(crate) struct RankedPrefix {
    pub(super) through: usize,
    pub(super) total: usize,
    pub(super) best: Box<[IndexedScore]>,
}

impl RankedPrefix {
    pub(super) fn supports(
        query: &str,
        use_regex: bool,
        sort_mode: SearchSortMode,
        limit: usize,
    ) -> bool {
        // Kind-dependent queries can resolve differently on the next pass.
        sort_mode == SearchSortMode::Score
            && super::SMALL_SCORE_LIMITS.contains(&limit)
            && !use_regex
            && !query.is_empty()
            && query.chars().all(char::is_alphanumeric)
    }

    pub(super) fn capture(
        through: usize,
        total: usize,
        ranked: Vec<IndexedScore>,
    ) -> Option<Arc<Self>> {
        // Smaller sets still need complete membership for the prefix cache.
        (total > SearchPrefixCache::MAX_MATCHED_INDICES).then(|| {
            Arc::new(Self {
                through,
                total,
                best: ranked.into_boxed_slice(),
            })
        })
    }

    pub(super) fn merge(&self, tail: &mut SearchScoredMatches) {
        for row in &mut tail.scored {
            row.index += self.through;
            row.ordinal += self.through;
        }
        tail.omitted += self.total - self.best.len();
        tail.scored
            .extend(self.best.iter().map(|row| SearchCandidateScore {
                index: row.index,
                ordinal: row.index,
                score: row.score,
            }));
    }
}

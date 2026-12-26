//! Completing an append-only FileList search with the same scores as one pass.
use super::{
    config::{resolve_execution_mode, search_parallel_chunk_size, SearchExecutionMode},
    IndexedScore, SearchCandidateScore, SearchPrefixCache, SearchScoredMatches, SearchSortMode,
};
use crate::query::{can_split_skim_run, SkimRuns};
use std::sync::Arc;

#[derive(Debug, Default)]
pub(crate) struct FileListScorePage {
    pub(crate) kinds: Vec<Option<crate::entry::EntryKind>>,
    pub(crate) prefix: Option<Arc<RankedPrefix>>,
}

// Only positions, scores and a matcher boundary survive the loan.
#[derive(Debug)]
pub(crate) struct RankedPrefix {
    pub(super) through: usize,
    pub(super) total: usize,
    pub(super) best: Box<[IndexedScore]>,
    boundary: Boundary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Independent,
    Serial,
    Chunks(usize),
    // Every Skim call supplied the same key. Misses never reached Skim.
    Uniform,
}

// Reproduce the complete snapshot's matcher runs, including a partial first
// chunk. Rows before 'skip' can be ignored. Rows from 'skip' to 'leading'
// restore matcher state only and must never count twice.
pub(super) struct Layout {
    pub width: Option<usize>,
    pub leading: usize,
    pub skip: usize,
    pub runs: SkimRuns,
}

#[derive(Default)]
pub(super) struct Scoring<'a> {
    pub prefix: Option<&'a RankedPrefix>,
    pub layout: Option<Layout>,
}

impl<'a> Scoring<'a> {
    pub fn supports(query: &str, use_regex: bool, sort_mode: SearchSortMode, limit: usize) -> bool {
        // Kind-dependent queries can resolve differently on the next pass.
        sort_mode == SearchSortMode::Score
            && super::SMALL_SCORE_LIMITS.contains(&limit)
            && !use_regex
            && !query.is_empty()
            && query.chars().all(char::is_alphanumeric)
    }

    pub fn new(query: &str, len: usize, limit: usize, previous: Option<&'a RankedPrefix>) -> Self {
        let prefix = previous.filter(|p| p.best.len() == limit && p.through <= len);
        if can_split_skim_run(query) {
            return Self {
                prefix,
                layout: None,
            };
        }

        // Fix the actual layout before any candidate cache or tail slice
        // can change the number of rows used to select the chunk width.
        let parallel =
            resolve_execution_mode(SearchExecutionMode::Auto, len) == SearchExecutionMode::Parallel;
        let width = parallel.then(|| search_parallel_chunk_size(len));
        let prefix = prefix.filter(|p| match p.boundary {
            Boundary::Uniform | Boundary::Independent => true,
            Boundary::Serial => !parallel && p.through == len,
            Boundary::Chunks(old) => width == Some(old),
        });
        let through = prefix.map_or(0, |p| p.through);
        let leading = if through == len {
            0
        } else {
            width.map_or(through, |w| through % w)
        };
        // With no misses, one row recreates a uniform run's state.
        // Otherwise even its last hit may be outside this chunk.
        let skip = if prefix.is_some_and(|p| p.boundary == Boundary::Uniform && p.total == through)
        {
            leading.saturating_sub(1)
        } else {
            0
        };
        Self {
            prefix,
            layout: Some(Layout {
                width,
                leading,
                skip,
                runs: SkimRuns::default(),
            }),
        }
    }

    pub fn start(&self) -> usize {
        self.prefix.map_or(0, |p| p.through) - self.layout.as_ref().map_or(0, |l| l.leading)
    }

    pub fn evaluated(&self, len: usize) -> usize {
        len - self.start() - self.layout.as_ref().map_or(0, |l| l.skip)
    }

    pub fn capture(
        &self,
        through: usize,
        total: usize,
        ranked: Vec<IndexedScore>,
    ) -> Option<Arc<RankedPrefix>> {
        // Smaller sets still need complete membership for the prefix cache.
        if total <= SearchPrefixCache::MAX_MATCHED_INDICES {
            return None;
        }
        let boundary = match &self.layout {
            None => Boundary::Independent,
            Some(layout) if layout.runs.uniform() => Boundary::Uniform,
            Some(layout) if layout.runs.independent() => Boundary::Independent,
            Some(layout) => layout.width.map_or(Boundary::Serial, Boundary::Chunks),
        };
        Some(Arc::new(RankedPrefix {
            through,
            total,
            best: ranked.into_boxed_slice(),
            boundary,
        }))
    }
}

impl RankedPrefix {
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

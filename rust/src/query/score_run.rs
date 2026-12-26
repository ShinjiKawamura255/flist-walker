//! Local Skim score reuse for a single chunk and a single score query.
//! This never skips the query filters, field bonuses or span calculation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

const MAX_INPUT: usize = 128;
const MISS_LIMIT: u8 = 32;
const RETRY_PERIOD: u8 = 4 * MISS_LIMIT;

/// Can a fresh matcher start at an arbitrary candidate boundary?
///
/// Skim 0.3.7 clears row 0 of its two-row matrix between calls. An old
/// bonus in row 1 can affect pattern character 3, 5, ... only if the
/// preceding two pattern characters both matched the same column. A miss
/// on the first clears the bonus, a miss on the second rules out that
/// consecutive match. The final pair has no following character to score.
pub(crate) fn can_split_skim_run(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let (Some(a), Some(b)) = (chars.next(), chars.next()) {
        if a.eq_ignore_ascii_case(&b) && !chars.as_str().is_empty() {
            return false;
        }
    }
    true
}

fn shape(byte: u8) -> u8 {
    match byte {
        b'a'..=b'z' => 128,
        b'A'..=b'Z' => 129,
        b'0'..=b'9' => 130,
        b => b,
    }
}

// Per FileList search. Each matcher registers its initial key and stops
// reporting when both proofs fail. All flags are monotonic;
// only the owner reads the final verdict after all chunks have joined.
#[derive(Default)]
pub(crate) struct SkimRuns {
    first: OnceLock<Box<[u8]>>,
    mixed: AtomicBool,
    adjacent: AtomicBool,
    different_shape: AtomicBool,
}

impl SkimRuns {
    pub(crate) fn uniform(&self) -> bool {
        self.first.get().is_some() && !self.mixed.load(Ordering::Relaxed)
    }

    pub(crate) fn independent(&self) -> bool {
        self.first.get().is_some()
            && (!self.adjacent.load(Ordering::Relaxed)
                || !self.different_shape.load(Ordering::Relaxed))
    }

    // A carried bonus needs a consecutive match: for "00t" the text
    // must actually contain "0t". Skim's smart case can also use "0T".
    // Check each possible pair until the first counterexample.
    fn observe(&self, pattern: &[u8], text: &str) -> bool {
        // With fixed columns and character classes, each Skim bonus cell
        // can only hold zero or the same minimum the next match applies.
        // This preserves scores, not the history needed by a different tail.
        let invalid = text.is_empty() || text.len() > MAX_INPUT || !text.is_ascii();
        let mut fixed = !self.different_shape.load(Ordering::Relaxed);
        if fixed
            && (invalid
                || !self.first.get().is_some_and(|first| {
                    first.len() == text.len()
                        && first.iter().copied().map(shape).eq(text.bytes().map(shape))
                }))
        {
            self.different_shape.store(true, Ordering::Relaxed);
            fixed = false;
        }
        if self.adjacent.load(Ordering::Relaxed) {
            return fixed;
        }
        let possible = invalid
            || pattern.windows(3).step_by(2).any(|triple| {
                triple[0].eq_ignore_ascii_case(&triple[1])
                    && text
                        .as_bytes()
                        .windows(2)
                        .any(|pair| pair.eq_ignore_ascii_case(&triple[1..]))
            });
        if possible {
            self.adjacent.store(true, Ordering::Relaxed);
        }
        fixed || !possible
    }

    fn register(&self, key: &[u8]) {
        if self.first.get_or_init(|| key.into()).as_ref() != key {
            self.mixed.store(true, Ordering::Relaxed);
        }
    }
}

enum Reuse<'a> {
    Consecutive,
    Initial(&'a SkimRuns, &'a [u8]),
    Pair(&'a SkimRuns, &'a [u8], Box<ScorePair>),
    Observe(&'a SkimRuns, &'a [u8]),
    Disabled,
}

// In Skim 0.3.7 each physical bonus cell is reset (including truncation)
// or raised to a fixed minimum. In A X A the last A therefore makes the
// first A redundant for the final state. Once both keys have occurred,
// only their last order matters. Cache the four transitions lazily.
struct ScorePair {
    raw: [[u8; MAX_INPUT]; 2],
    lengths: [usize; 2],
    scores: [[Option<Option<i64>>; 2]; 2],
    logical: usize,
    actual: usize,
}

impl ScorePair {
    fn new(second: &str) -> Self {
        let mut raw = [[0; MAX_INPUT]; 2];
        raw[1][..second.len()].copy_from_slice(second.as_bytes());
        Self {
            raw,
            lengths: [0, second.len()],
            scores: [[None; 2]; 2],
            logical: 1,
            actual: 1,
        }
    }

    fn score(
        &mut self,
        text: &str,
        first: bool,
        classes: &[u8; 128],
        evaluate: &mut impl FnMut(&str) -> Option<i64>,
    ) -> Result<Option<i64>, ()> {
        let next = if first {
            Some(0)
        } else if text.len() == self.lengths[1]
            && text.is_ascii()
            && text
                .bytes()
                .zip(&self.raw[1])
                .all(|(a, &b)| classes[a as usize] == classes[b as usize])
        {
            Some(1)
        } else {
            None
        };
        if let Some(i) = next {
            if let Some(score) = self.scores[self.logical][i] {
                self.logical = i;
                return Ok(score);
            }
        }
        // Before an unseen transition or a third key, one real input
        // restores the exact state the last skipped row would have left.
        if self.actual != self.logical {
            let raw = &self.raw[self.logical][..self.lengths[self.logical]];
            evaluate(std::str::from_utf8(raw).expect("ASCII key"));
        }
        let i = next.ok_or(())?;
        if self.lengths[i] == 0 {
            self.lengths[i] = text.len();
            self.raw[i][..text.len()].copy_from_slice(text.as_bytes());
        }
        let score = evaluate(text);
        self.scores[self.logical][i] = Some(score);
        self.logical = i;
        self.actual = i;
        Ok(score)
    }
}

pub(super) struct ScoreRun<'a> {
    reuse: Reuse<'a>,
    classes: [u8; 128],
    previous: [u8; MAX_INPUT],
    len: usize,
    misses: u8,
    score: Option<i64>,
}

impl<'a> ScoreRun<'a> {
    pub(super) fn new(pattern: &str) -> Option<Self> {
        Self::start(pattern, Reuse::Consecutive)
    }

    pub(super) fn for_prefix(pattern: &'a str, runs: &'a SkimRuns) -> Option<Self> {
        Self::start(pattern, Reuse::Initial(runs, pattern.as_bytes()))
    }

    fn start(pattern: &str, reuse: Reuse<'a>) -> Option<Self> {
        if pattern.is_empty() || pattern.len() > MAX_INPUT || !pattern.is_ascii() {
            return None;
        }
        // Repeating a key leaves its bonus cells unchanged. Its first
        // score must also be independent of the key that preceded it.
        if matches!(reuse, Reuse::Consecutive) && !can_split_skim_run(pattern) {
            return None;
        }
        // SkimMatcherV2 scores depend on match positions, case and word
        // boundaries. Only merge non-matching characters in the same Skim
        // class. The three markers are outside the input alphabet.
        let mut classes = std::array::from_fn(|i| shape(i as u8));
        for byte in pattern.bytes() {
            for exact in [byte.to_ascii_lowercase(), byte.to_ascii_uppercase()] {
                classes[exact as usize] = exact;
            }
        }
        Some(Self {
            reuse,
            classes,
            previous: [0; MAX_INPUT],
            len: 0,
            misses: 0,
            score: None,
        })
    }

    pub(super) fn score(
        &mut self,
        text: &str,
        mut evaluate: impl FnMut(&str) -> Option<i64>,
    ) -> Option<i64> {
        match self.reuse {
            Reuse::Disabled => return evaluate(text),
            Reuse::Observe(runs, pattern) => {
                if !runs.observe(pattern, text) {
                    self.reuse = Reuse::Disabled;
                }
                return evaluate(text);
            }
            _ => {}
        }
        // On unrelated names, build keys for only one quarter of a long
        // run. Retry periodically so a later sequence still benefits.
        if self.misses >= MISS_LIMIT {
            self.misses = (self.misses + 1) % RETRY_PERIOD;
            self.len = 0;
            return evaluate(text);
        }
        let n = text.len();
        let valid = n != 0 && n <= MAX_INPUT && text.is_ascii();
        let first = valid
            && self.len == n
            && text
                .bytes()
                .zip(&self.previous[..n])
                .all(|(b, &key)| self.classes[b as usize] == key);
        if let Reuse::Pair(runs, pattern, ref mut pair) = self.reuse {
            if let Ok(score) = pair.score(text, first, &self.classes, &mut evaluate) {
                return score;
            }
            self.reuse = if runs.observe(pattern, text) {
                Reuse::Observe(runs, pattern)
            } else {
                Reuse::Disabled
            };
            return evaluate(text);
        }
        if first {
            self.misses = 0;
            return self.score;
        }
        // Even repeated letters are safe for one identical run starting
        // with an empty matcher. Each column can only reset its bonus or
        // raise it to that column's fixed word bonus. The next identical
        // row therefore scores and leaves the same state.
        if let Reuse::Initial(runs, pattern) = self.reuse {
            if !valid || self.len != 0 {
                let independent = runs.observe(pattern, text);
                runs.mixed.store(true, Ordering::Relaxed);
                self.reuse = if valid {
                    Reuse::Pair(runs, pattern, Box::new(ScorePair::new(text)))
                } else if independent {
                    Reuse::Observe(runs, pattern)
                } else {
                    Reuse::Disabled
                };
                return evaluate(text);
            }
        }
        if !valid {
            self.len = 0;
            return evaluate(text);
        }
        self.misses += 1;
        self.len = n;
        for (key, b) in self.previous.iter_mut().zip(text.bytes()) {
            *key = self.classes[b as usize];
        }
        if let Reuse::Initial(runs, pattern) = self.reuse {
            runs.register(&self.previous[..n]);
            runs.observe(pattern, text);
        }
        self.score = evaluate(text);
        self.score
    }
}

#[cfg(test)]
mod tests {
    use super::{can_split_skim_run, ScoreRun, SkimRuns};
    use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

    #[test]
    fn tc_155_skim_split_rejects_pairs_that_can_carry_a_bonus() {
        for query in ["aaa", "aAb", "abaaa", "ああい", "01001"] {
            assert!(!can_split_skim_run(query), "{query}");
        }
        for query in ["a", "aa", "foo", "keep", "txt", "azbb", "東京", "日本語"] {
            assert!(can_split_skim_run(query), "{query}");
        }
    }

    #[test]
    fn tc_155_skim_mixed_keys_check_every_sensitive_pair_including_smart_case() {
        for (query, separated, adjacent) in [
            ("00t", "000.txt", "00Tt"),
            ("00bbt", "0-0-b-b-t", "0-0-b-bt"),
            ("00bbt", "0-0-b-b-t", "0-0b-b-t"),
        ] {
            let runs = SkimRuns::default();
            let mut run = ScoreRun::for_prefix(query, &runs).unwrap();
            for text in [
                separated.to_owned(),
                format!("x{separated}"),
                format!("y-{separated}"),
            ] {
                run.score(&text, |_| Some(1));
                assert!(runs.independent());
            }
            assert!(!runs.uniform());
            run.score(adjacent, |_| Some(1));
            assert!(!runs.independent());
        }
    }

    #[test]
    fn tc_155_skim_fixed_columns_check_every_chunk_and_every_new_key() {
        let runs = SkimRuns::default();
        for text in ["000-100", "100-000", "010-000"] {
            let mut chunk = ScoreRun::for_prefix("000", &runs).unwrap();
            chunk.score(text, |_| Some(1));
            assert!(runs.independent());
        }
        assert!(!runs.uniform());
        let mut other = ScoreRun::for_prefix("000", &runs).unwrap();
        other.score("000-X00", |_| Some(1));
        assert!(!runs.independent());

        let long = "0".repeat(129);
        for exit in [
            "", "000-10", "000-あ", &long, "000a100", "000/100", "000-a00",
        ] {
            let runs = SkimRuns::default();
            let mut chunk = ScoreRun::for_prefix("000", &runs).unwrap();
            for text in ["000-100", "100-000", "000-100", "100-000", "010-000"] {
                chunk.score(text, |_| Some(1));
                assert!(runs.independent());
            }
            chunk.score(exit, |_| Some(1));
            assert!(!runs.independent(), "{exit:?}");
        }
    }

    #[test]
    fn tc_155_skim_fixed_columns_still_need_history_for_a_different_tail() {
        let runs = SkimRuns::default();
        let mut chunk = ScoreRun::for_prefix("aaa", &runs).unwrap();
        let actual = SkimMatcherV2::default();
        let last_only = SkimMatcherV2::default();
        let original = SkimMatcherV2::default();
        for text in ["aa-axxx", "xx-xaaa"] {
            let score = chunk.score(text, |row| actual.fuzzy_match(row, "aaa"));
            assert_eq!(score, original.fuzzy_match(text, "aaa"));
            assert!(runs.independent());
        }
        assert!(!runs.uniform());
        last_only.fuzzy_match("xx-xaaa", "aaa");
        let tail = "baaaxxx";
        let score = chunk.score(tail, |row| actual.fuzzy_match(row, "aaa"));
        assert_eq!(score, original.fuzzy_match(tail, "aaa"));
        assert_ne!(score, last_only.fuzzy_match(tail, "aaa"));
        assert!(!runs.independent());
    }

    #[test]
    fn tc_155_skim_initial_run_stops_permanently_on_the_first_different_key() {
        for different in ["ab-a", "AA-A", "あああ", "aaa", "aa_a", ""] {
            let prefix = SkimRuns::default();
            let mut run = ScoreRun::for_prefix("aaa", &prefix).unwrap();
            let matcher = SkimMatcherV2::default();
            let original = SkimMatcherV2::default();
            let mut calls = 0;
            for (i, text) in ["aa-a", "aa-a", different, "aa-a", "aa-a", "baaa"]
                .into_iter()
                .enumerate()
            {
                let score = run.score(text, |text| {
                    calls += 1;
                    matcher.fuzzy_match(text, "aaa")
                });
                assert_eq!(score, original.fuzzy_match(text, "aaa"));
                assert_eq!(prefix.uniform(), i < 2);
            }
            assert_eq!(calls, 5);
        }
    }

    #[test]
    fn tc_155_skim_prefix_pair_replays_the_last_key_before_a_miss_or_exit() {
        fn check(rows: &[&str]) -> usize {
            let runs = SkimRuns::default();
            let mut run = ScoreRun::for_prefix("llt", &runs).unwrap();
            let matcher = SkimMatcherV2::default();
            let original = SkimMatcherV2::default();
            let mut calls = 0;
            for &text in rows {
                let score = run.score(text, |text| {
                    calls += 1;
                    matcher.fuzzy_match(text, "llt")
                });
                assert_eq!(score, original.fuzzy_match(text, "llt"), "{rows:?}");
            }
            assert!(!runs.uniform());
            calls
        }

        // Only A leaves the word-boundary bonus that bllt can see.
        let (a, b, c) = ("ll-t", "llt-", "bllt");
        assert_eq!(check(&[a, b].repeat(20)), 4);
        assert_eq!(check(&[a, a, b, b].repeat(20)), 6);
        assert_eq!(check(&[a, "miss"].repeat(20)), 4);
        assert_eq!(check(&[a, b, a, b, a, a]), 6);
        assert_eq!(check(&[a, b, a, b, a, a, b, b]), 8);
        let long = format!("{}llt", "v".repeat(126));
        for exit in [c, &long, "あllt", "Llt-", ""] {
            assert_eq!(check(&[a, b, a, b, a, exit, c]), 7);
            assert_eq!(check(&[b, a, b, a, b, exit, c]), 7);
        }
        for order in 0..256 {
            let mut rows = vec![a, b];
            rows.extend((0..8).map(|i| if order & (1 << i) == 0 { a } else { b }));
            rows.extend([c, "ll-t", c]);
            assert!(check(&rows) <= 12);
        }
    }

    #[test]
    fn tc_155_skim_uniformity_requires_the_same_key_in_every_chunk() {
        let prefix = SkimRuns::default();
        assert!(!prefix.uniform());
        for text in ["ab12-aaa", "az37-aaa", "aZ37-aaa"] {
            let mut run = ScoreRun::for_prefix("aaa", &prefix).unwrap();
            run.score(text, |_| Some(1));
            assert_eq!(prefix.uniform(), text != "aZ37-aaa");
        }
        assert!(ScoreRun::for_prefix("ああい", &prefix).is_none());
    }

    #[test]
    fn tc_155_skim_consecutive_keys_reuse_safe_repeated_letters_after_other_inputs() {
        // A final pair has no next character to score. The doubled letters
        // in abcDD, keep and foo straddle two pairs in the two-row matrix.
        for pattern in ["aa", "00", "abcDD", "keep", "foo"] {
            let mut run = ScoreRun::new(pattern).expect(pattern);
            let actual = SkimMatcherV2::default();
            let original = SkimMatcherV2::default();
            let first = format!("x1/{pattern}");
            let same = format!("y2/{pattern}");
            let changed = pattern.to_ascii_uppercase().replace('0', "1");
            for prior in [
                format!("X1/{pattern}"),
                format!("xx/{pattern}"),
                format!("x1-{pattern}"),
                format!("x1/{changed}"),
                format!("{pattern}-{pattern}"),
                format!("あ/{pattern}"),
                format!("{pattern:>129}"),
            ] {
                let mut calls = 0;
                for (text, expected) in [(&prior, 1), (&first, 2), (&same, 2)] {
                    let score = run.score(text, |row| {
                        calls += 1;
                        actual.fuzzy_match(row, pattern)
                    });
                    assert_eq!(
                        score,
                        original.fuzzy_match(text, pattern),
                        "{prior} / {text}"
                    );
                    assert_eq!(calls, expected, "{prior} / {text}");
                }
            }
        }
    }

    #[test]
    fn tc_155_skim_run_excludes_ambiguous_inputs_and_resets_at_boundaries() {
        for pattern in ["", "aaa", "aAB", "00t", "aaab", "abaaa", "かな"] {
            assert!(ScoreRun::new(pattern).is_none(), "{pattern:?}");
        }
        assert!(ScoreRun::new(&"xy".repeat(65)).is_none());
        let mut run = ScoreRun::new("a1").unwrap();
        let mut calls = 0;
        let mut apply = |text: &str| {
            run.score(text, |_| {
                calls += 1;
                None
            });
            calls
        };
        assert_eq!(apply("b2"), 1);
        assert_eq!(apply("c3"), 1);
        assert_eq!(apply("C3"), 2);
        assert_eq!(apply("C1"), 3);
        assert_eq!(apply("A1"), 4);
        assert_eq!(apply("a1"), 5);
        assert_eq!(apply("a1."), 6);
        assert_eq!(apply("a1-"), 7);
        assert_eq!(apply(&"z".repeat(128)), 8);
        assert_eq!(apply(&"b".repeat(128)), 8);
        assert_eq!(apply(&"z".repeat(129)), 9);
        assert_eq!(apply(&"b".repeat(128)), 10);
        assert_eq!(apply("a1"), 11);
        assert_eq!(apply("資料1"), 12);
        assert_eq!(apply("a1"), 13);
        assert_eq!(apply(""), 14);
        assert_eq!(apply("a1"), 15);
    }

    #[test]
    fn tc_155_skim_run_pauses_after_repeated_misses_and_resumes_on_a_new_pair() {
        let mut run = ScoreRun::new("x").unwrap();
        // Unique keys, then a run that would match the last stored key.
        for size in 1..=32 {
            assert_eq!(run.score(&"x".repeat(size), |_| Some(10)), Some(10));
        }
        let text = "x".repeat(32);
        let mut calls = 0;
        for _ in 0..96 {
            run.score(&text, |_| {
                calls += 1;
                Some(10)
            });
        }
        assert_eq!(calls, 96);
        // The first score after the pause must be obtained afresh.
        assert_eq!(run.score(&text, |_| Some(20)), Some(20));
        assert_eq!(run.score(&text, |_| panic!("same key")), Some(20));
    }

    #[test]
    fn tc_155_skim_run_preserves_case_word_boundaries_and_following_scores() {
        // Compare against the exact sequence of calls on a separate matcher,
        // including overlapping matches, repeated nonadjacent letters and
        // strings outside the reusable range.
        for query in [
            "a", "A", "a1", "1a", "aba", "abA", "ab1a", "b.a", "x y", "txt",
        ] {
            let mut run = ScoreRun::new(query).unwrap();
            let matcher = SkimMatcherV2::default();
            let original = SkimMatcherV2::default();
            for head in ["", "a", "1", "aB", "aba", "ab/", "a.", "a_b-a", "資料"] {
                for end in ["abA", "1a", "aba", "aaab", "b.a", "x y", "aBa1", ".txt"] {
                    for mid in [
                        "02", "93", "16", "19", "fT", "uW", "aa", "aA", "あ", "", " /",
                    ] {
                        let path = format!("{head}{mid}{end}");
                        assert_eq!(
                            run.score(&path, |text| matcher.fuzzy_match(text, query)),
                            original.fuzzy_match(&path, query),
                            "{query:?} in {path:?}"
                        );
                    }
                }
            }
        }
    }
}

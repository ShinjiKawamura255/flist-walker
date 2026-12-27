//! Local Skim score reuse for a single chunk and a single score query.
//! This never skips the query filters, field bonuses or span calculation.

mod compact;

use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};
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

// Single-candidate evaluation uses a fresh Skim. During a scan only
// patterns sensitive to stale bonuses need an isolated scoring buffer.
#[derive(Default)]
pub(super) struct ScoreMatcher {
    matcher: SkimMatcherV2,
    isolated: Option<compact::Compact>,
}

impl ScoreMatcher {
    pub(super) fn new(pattern: &str) -> Self {
        Self {
            matcher: SkimMatcherV2::default(),
            isolated: (!can_split_skim_run(pattern)).then(compact::Compact::default),
        }
    }

    pub(super) fn fuzzy_match(&mut self, text: &str, pattern: &str) -> Option<i64> {
        match &mut self.isolated {
            Some(buffer) => buffer.score(text, pattern),
            None => self.matcher.fuzzy_match(text, pattern),
        }
    }
}

fn cacheable(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_INPUT && text.is_ascii()
}

struct ScoreKey {
    bytes: [u8; MAX_INPUT],
    len: usize,
    score: Option<i64>,
}

impl ScoreKey {
    fn matches(&self, text: &str, classes: &[u8; 128]) -> bool {
        self.len == text.len()
            && text
                .bytes()
                .zip(&self.bytes)
                .all(|(b, &key)| classes[b as usize] == key)
    }
}

pub(super) struct ScoreRun<'a> {
    prefix: Option<(&'a SkimRuns, &'a [u8])>,
    classes: [u8; 128],
    keys: [ScoreKey; 2],
    paired: bool,
    next: usize,
    misses: u8,
}

impl<'a> ScoreRun<'a> {
    pub(super) fn new(pattern: &str) -> Option<Self> {
        if !cacheable(pattern) {
            return None;
        }
        // Only non-matching characters of the same class are equivalent.
        let mut classes = std::array::from_fn(|i| shape(i as u8));
        for byte in pattern.bytes() {
            for exact in [byte.to_ascii_lowercase(), byte.to_ascii_uppercase()] {
                classes[exact as usize] = exact;
            }
        }
        Some(Self {
            prefix: None,
            classes,
            keys: std::array::from_fn(|_| ScoreKey {
                bytes: [0; MAX_INPUT],
                len: 0,
                score: None,
            }),
            paired: !can_split_skim_run(pattern),
            next: 0,
            misses: 0,
        })
    }

    pub(super) fn for_prefix(pattern: &'a str, runs: &'a SkimRuns) -> Option<Self> {
        let mut run = Self::new(pattern)?;
        run.prefix = Some((runs, pattern.as_bytes()));
        Some(run)
    }

    pub(super) fn score(
        &mut self,
        text: &str,
        mut evaluate: impl FnMut(&str) -> Option<i64>,
    ) -> Option<i64> {
        // On unrelated names, build keys for only one quarter of a long
        // run. Retry periodically so a later sequence still benefits.
        if self.misses >= MISS_LIMIT || !cacheable(text) {
            if self.misses >= MISS_LIMIT {
                self.misses = (self.misses + 1) % RETRY_PERIOD;
            }
            self.keys[0].len = 0;
            self.keys[1].len = 0;
            if let Some((runs, pattern)) = self.prefix {
                runs.mixed.store(true, Ordering::Relaxed);
                if !runs.observe(pattern, text) {
                    self.prefix = None;
                }
            }
            return evaluate(text);
        }

        // Most queries only reuse consecutive keys. For isolated scores
        // retain both keys of an alternating run, evicting the older one.
        if self.keys[0].matches(text, &self.classes) {
            self.next = usize::from(self.paired);
            self.misses = 0;
            return self.keys[0].score;
        }
        if self.paired && self.keys[1].matches(text, &self.classes) {
            self.next = 0;
            self.misses = 0;
            return self.keys[1].score;
        }
        self.misses += 1;
        let key = &mut self.keys[self.next];
        self.next ^= usize::from(self.paired);
        key.len = text.len();
        for (slot, b) in key.bytes.iter_mut().zip(text.bytes()) {
            *slot = self.classes[b as usize];
        }
        if let Some((runs, pattern)) = self.prefix {
            runs.register(&key.bytes[..key.len]);
            if !runs.observe(pattern, text) {
                self.prefix = None;
            }
        }
        key.score = evaluate(text);
        key.score
    }
}

#[cfg(test)]
mod tests {
    use super::{can_split_skim_run, ScoreMatcher, ScoreRun, SkimRuns};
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
    fn tc_155_skim_isolates_a_different_tail_from_earlier_bonuses() {
        let runs = SkimRuns::default();
        let mut chunk = ScoreRun::for_prefix("aaa", &runs).unwrap();
        let mut actual = ScoreMatcher::new("aaa");
        let last_only = SkimMatcherV2::default();
        let shared = SkimMatcherV2::default();
        for text in ["aa-axxx", "xx-xaaa"] {
            let score = chunk.score(text, |row| actual.fuzzy_match(row, "aaa"));
            assert_eq!(score, SkimMatcherV2::default().fuzzy_match(text, "aaa"));
            assert_eq!(score, shared.fuzzy_match(text, "aaa"));
            assert!(runs.independent());
        }
        assert!(!runs.uniform());
        last_only.fuzzy_match("xx-xaaa", "aaa");
        let tail = "baaaxxx";
        let score = chunk.score(tail, |row| actual.fuzzy_match(row, "aaa"));
        assert_eq!(score, SkimMatcherV2::default().fuzzy_match(tail, "aaa"));
        assert_eq!(score, last_only.fuzzy_match(tail, "aaa"));
        // Skim 0.3.7 can carry a bonus across more than one earlier row.
        assert_ne!(score, shared.fuzzy_match(tail, "aaa"));
        assert!(!runs.independent());
    }

    #[test]
    fn tc_155_skim_pair_reuses_a_previous_key_until_an_uncacheable_input() {
        for different in ["ab-a", "AA-A", "あああ", "aaa", "aa_a", ""] {
            let prefix = SkimRuns::default();
            let mut run = ScoreRun::for_prefix("aaa", &prefix).unwrap();
            let mut matcher = ScoreMatcher::new("aaa");
            let mut calls = 0;
            for (i, text) in ["aa-a", "aa-a", different, "aa-a", "aa-a", "baaa"]
                .into_iter()
                .enumerate()
            {
                let score = run.score(text, |text| {
                    calls += 1;
                    matcher.fuzzy_match(text, "aaa")
                });
                assert_eq!(score, SkimMatcherV2::default().fuzzy_match(text, "aaa"));
                assert_eq!(prefix.uniform(), i < 2);
            }
            assert_eq!(
                calls,
                if matches!(different, "あああ" | "") {
                    4
                } else {
                    3
                }
            );
        }
    }

    #[test]
    fn tc_155_skim_pair_preserves_independent_scores_across_misses_and_exits() {
        fn check(rows: &[&str]) -> usize {
            let runs = SkimRuns::default();
            let mut run = ScoreRun::for_prefix("llt", &runs).unwrap();
            let mut matcher = ScoreMatcher::new("llt");
            let mut calls = 0;
            for &text in rows {
                let score = run.score(text, |text| {
                    calls += 1;
                    matcher.fuzzy_match(text, "llt")
                });
                assert_eq!(
                    score,
                    SkimMatcherV2::default().fuzzy_match(text, "llt"),
                    "{rows:?}"
                );
            }
            assert!(!runs.uniform());
            calls
        }

        // Each key needs just one score, regardless of transition order.
        let (a, b, c) = ("ll-t", "llt-", "bllt");
        assert_eq!(check(&[a, b].repeat(20)), 2);
        assert_eq!(check(&[a, a, b, b].repeat(20)), 2);
        assert_eq!(check(&[a, "miss"].repeat(20)), 2);
        assert_eq!(check(&[a, b, a, b, a, a]), 2);
        assert_eq!(check(&[a, b, a, b, a, a, b, b]), 2);
        let long = format!("{}llt", "v".repeat(126));
        for exit in [c, &long, "あllt", "Llt-", ""] {
            let calls = if exit == c { 3 } else { 4 };
            assert_eq!(check(&[a, b, a, b, a, exit, c]), calls);
            assert_eq!(check(&[b, a, b, a, b, exit, c]), calls);
        }
        for order in 0..256 {
            let mut rows = vec![a, b];
            rows.extend((0..8).map(|i| if order & (1 << i) == 0 { a } else { b }));
            rows.extend([c, "ll-t", c]);
            assert!(check(&rows) <= 4);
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
    fn tc_155_skim_run_isolates_ambiguous_inputs_and_resets_at_boundaries() {
        for pattern in ["aaa", "aAB", "00t", "aaab", "abaaa"] {
            assert!(!can_split_skim_run(pattern));
            let mut run = ScoreRun::new(pattern).unwrap();
            let mut matcher = ScoreMatcher::new(pattern);
            let mut calls = 0;
            let first = format!("p1/{pattern}");
            let second = format!("p-/{pattern}");
            for text in [&first, &second, &first, &second] {
                let score = run.score(text, |row| {
                    calls += 1;
                    matcher.fuzzy_match(row, pattern)
                });
                assert_eq!(score, SkimMatcherV2::default().fuzzy_match(text, pattern));
            }
            assert_eq!(calls, 2, "{pattern}");
        }
        for pattern in ["", "かな"] {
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

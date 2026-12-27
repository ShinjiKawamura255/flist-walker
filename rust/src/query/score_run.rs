//! Local Skim score reuse for a single chunk and a single score query.
//! This never skips the query filters, field bonuses or span calculation.

mod compact;

use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

const MAX_INPUT: usize = 128;
const MISS_LIMIT: u8 = 32;
const RETRY_PERIOD: u8 = 4 * MISS_LIMIT;

/// Which patterns can inherit a bonus even on short candidates?
///
/// Skim 0.3.7 clears row 0 of its two-row matrix between calls. An old
/// bonus in row 1 can affect pattern character 3, 5, ... only if the
/// preceding two pattern characters both matched the same column. A miss
/// on the first clears the bonus, a miss on the second rules out that
/// consecutive match. The final pair has no following character to score.
fn needs_isolated_scores(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let (Some(a), Some(b)) = (chars.next(), chars.next()) {
        if a.eq_ignore_ascii_case(&b) && !chars.as_str().is_empty() {
            return true;
        }
    }
    false
}

fn shape(byte: u8) -> u8 {
    match byte {
        b'a'..=b'z' => 128,
        b'A'..=b'Z' => 129,
        b'0'..=b'9' => 130,
        b => b,
    }
}

// Single-candidate evaluation uses a fresh Skim. During a scan, patterns
// sensitive to stale bonuses use an isolated scoring buffer.
#[derive(Default)]
pub(super) struct ScoreMatcher {
    matcher: SkimMatcherV2,
    isolated: Option<compact::Compact>,
}

impl ScoreMatcher {
    pub(super) fn new(pattern: &str) -> Self {
        Self {
            matcher: SkimMatcherV2::default(),
            isolated: needs_isolated_scores(pattern).then(compact::Compact::default),
        }
    }

    pub(super) fn fuzzy_match(&mut self, text: &str, pattern: &str) -> Option<i64> {
        match &mut self.isolated {
            Some(buffer) => buffer.score(text, pattern),
            // On row 3 or later a real gap after k >= 2 hits in n characters
            // scores at least -1 + (14 - 3) * k - n. Up to i16::MAX this
            // beats Skim's unreachable score plus any bonus (i16::MIN + 16).
            // Beyond that, even a miss can carry a bonus. Bytes bound n.
            None if text.len() > i16::MAX as usize => score_long_text(text, pattern),
            None => self.matcher.fuzzy_match(text, pattern),
        }
    }
}

#[cold]
#[inline(never)]
fn score_long_text(text: &str, pattern: &str) -> Option<i64> {
    SkimMatcherV2::default().fuzzy_match(text, pattern)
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

pub(super) struct ScoreRun {
    classes: [u8; 128],
    keys: [ScoreKey; 2],
    paired: bool,
    next: usize,
    misses: u8,
}

impl ScoreRun {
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
            classes,
            keys: std::array::from_fn(|_| ScoreKey {
                bytes: [0; MAX_INPUT],
                len: 0,
                score: None,
            }),
            paired: needs_isolated_scores(pattern),
            next: 0,
            misses: 0,
        })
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
        key.score = evaluate(text);
        key.score
    }
}

#[cfg(test)]
mod tests {
    use super::{needs_isolated_scores, ScoreMatcher, ScoreRun};
    use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

    fn check_scores(query: &str, rows: &[&str]) -> usize {
        let mut run = ScoreRun::new(query).unwrap();
        let mut matcher = ScoreMatcher::new(query);
        let mut calls = 0;
        for &text in rows {
            let score = run.score(text, |text| {
                calls += 1;
                matcher.fuzzy_match(text, query)
            });
            assert_eq!(
                score,
                SkimMatcherV2::default().fuzzy_match(text, query),
                "{query} in {rows:?}"
            );
        }
        calls
    }

    #[test]
    fn tc_155_skim_isolates_pairs_that_can_carry_a_bonus() {
        for query in ["aaa", "aAb", "abaaa", "ああい", "01001"] {
            assert!(needs_isolated_scores(query), "{query}");
        }
        for query in ["a", "aa", "foo", "keep", "txt", "azbb", "東京", "日本語"] {
            assert!(!needs_isolated_scores(query), "{query}");
        }
    }

    #[test]
    fn tc_155_skim_reuse_limits_long_gaps_even_without_repeated_pairs() {
        let mut matcher = ScoreMatcher::new("aba");
        // Cross both the conservative byte limit and the point where
        // this pair of inputs exposes Skim 0.3.7's finite sentinel.
        for len in [32_767, 32_768, 32_812, 32_813] {
            let prefix = format!("ab{}", "x".repeat(len - 4));
            for text in [format!("{prefix}/a"), format!("{prefix}aa")] {
                let expected = SkimMatcherV2::default().fuzzy_match(&text, "aba");
                assert_eq!(matcher.fuzzy_match(&text, "aba"), expected, "{len} bytes");
            }
        }
        assert_eq!(
            matcher.fuzzy_match("aba", "aba"),
            SkimMatcherV2::default().fuzzy_match("aba", "aba")
        );
    }

    #[test]
    fn tc_155_skim_mixed_keys_check_every_sensitive_pair_including_smart_case() {
        for (query, separated, adjacent) in [
            ("00t", "000.txt", "00Tt"),
            ("00bbt", "0-0-b-b-t", "0-0-b-bt"),
            ("00bbt", "0-0-b-b-t", "0-0b-b-t"),
        ] {
            let rows = [
                separated,
                &format!("x{separated}"),
                &format!("y-{separated}"),
                adjacent,
            ];
            assert_eq!(check_scores(query, &rows), 4);
        }
    }

    #[test]
    fn tc_155_skim_keys_respect_positions_case_and_changed_shapes() {
        assert_eq!(
            check_scores("aaa", &["ab12-aaa", "az37-aaa", "aZ37-aaa"]),
            2
        );
        assert!(ScoreRun::new("ああい").is_none());

        let long = "0".repeat(129);
        for exit in [
            "", "000-X00", "000-10", "000-あ", &long, "000a100", "000/100", "000-a00",
        ] {
            let rows = ["000-100", "100-000", "000-100", "100-000", "010-000", exit];
            assert_eq!(check_scores("000", &rows), 4, "{exit:?}");
        }
    }

    #[test]
    fn tc_155_skim_isolates_a_different_tail_from_earlier_bonuses() {
        let mut chunk = ScoreRun::new("aaa").unwrap();
        let mut actual = ScoreMatcher::new("aaa");
        let last_only = SkimMatcherV2::default();
        let shared = SkimMatcherV2::default();
        for text in ["aa-axxx", "xx-xaaa"] {
            let score = chunk.score(text, |row| actual.fuzzy_match(row, "aaa"));
            assert_eq!(score, SkimMatcherV2::default().fuzzy_match(text, "aaa"));
            assert_eq!(score, shared.fuzzy_match(text, "aaa"));
        }
        last_only.fuzzy_match("xx-xaaa", "aaa");
        let tail = "baaaxxx";
        let score = chunk.score(tail, |row| actual.fuzzy_match(row, "aaa"));
        assert_eq!(score, SkimMatcherV2::default().fuzzy_match(tail, "aaa"));
        assert_eq!(score, last_only.fuzzy_match(tail, "aaa"));
        // Skim 0.3.7 can carry a bonus across more than one earlier row.
        assert_ne!(score, shared.fuzzy_match(tail, "aaa"));
    }

    #[test]
    fn tc_155_skim_pair_reuses_a_previous_key_until_an_uncacheable_input() {
        for different in ["ab-a", "AA-A", "あああ", "aaa", "aa_a", ""] {
            let rows = ["aa-a", "aa-a", different, "aa-a", "aa-a", "baaa"];
            let calls = if matches!(different, "あああ" | "") {
                4
            } else {
                3
            };
            assert_eq!(check_scores("aaa", &rows), calls, "{different:?}");
        }
    }

    #[test]
    fn tc_155_skim_pair_preserves_independent_scores_across_misses_and_exits() {
        let check = |rows: &[&str]| check_scores("llt", rows);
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
            assert!(needs_isolated_scores(pattern));
            let first = format!("p1/{pattern}");
            let second = format!("p-/{pattern}");
            assert_eq!(
                check_scores(pattern, &[&first, &second, &first, &second]),
                2
            );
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

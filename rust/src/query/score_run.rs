//! One previous Skim score for a single chunk and a single score query.
//! This never skips the query filters, field bonuses or span calculation.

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

pub(super) struct ScoreRun {
    classes: [u8; 128],
    previous: [u8; MAX_INPUT],
    len: usize,
    misses: u8,
    score: Option<i64>,
}

impl ScoreRun {
    pub(super) fn new(pattern: &str) -> Option<Self> {
        // The compressed matrix in fuzzy-matcher 0.3.7 can carry a
        // consecutive bonus across calls with repeated adjacent letters.
        // Keep the exact call sequence for these patterns.
        if pattern.is_empty()
            || pattern.len() > MAX_INPUT
            || !pattern.is_ascii()
            || pattern
                .as_bytes()
                .windows(2)
                .any(|s| s[0].eq_ignore_ascii_case(&s[1]))
        {
            return None;
        }
        // SkimMatcherV2 scores depend on match positions, case and word
        // boundaries. Only merge non-matching characters in the same Skim
        // class. The three markers are outside the input alphabet.
        let mut classes = std::array::from_fn(|i| match i as u8 {
            b'a'..=b'z' => 128,
            b'A'..=b'Z' => 129,
            b'0'..=b'9' => 130,
            b => b,
        });
        for byte in pattern.bytes() {
            for exact in [byte.to_ascii_lowercase(), byte.to_ascii_uppercase()] {
                classes[exact as usize] = exact;
            }
        }
        Some(Self {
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
        evaluate: impl FnOnce() -> Option<i64>,
    ) -> Option<i64> {
        // On unrelated names, build keys for only one quarter of a long
        // run. Retry periodically so a later sequence still benefits.
        if self.misses >= MISS_LIMIT {
            self.misses = (self.misses + 1) % RETRY_PERIOD;
            self.len = 0;
            return evaluate();
        }
        let n = text.len();
        if n == 0 || n > MAX_INPUT || !text.is_ascii() {
            self.len = 0;
            return evaluate();
        }
        if self.len == n
            && text
                .bytes()
                .zip(&self.previous[..n])
                .all(|(b, &key)| self.classes[b as usize] == key)
        {
            self.misses = 0;
            return self.score;
        }
        self.misses += 1;
        self.len = n;
        for (key, b) in self.previous.iter_mut().zip(text.bytes()) {
            *key = self.classes[b as usize];
        }
        self.score = evaluate();
        self.score
    }
}

#[cfg(test)]
mod tests {
    use super::{can_split_skim_run, ScoreRun};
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
    fn tc_155_skim_run_excludes_ambiguous_inputs_and_resets_at_boundaries() {
        for pattern in ["", "aa", "aAB", "00", "aaab", "abcDD", "かな"] {
            assert!(ScoreRun::new(pattern).is_none(), "{pattern:?}");
        }
        assert!(ScoreRun::new(&"xy".repeat(65)).is_none());
        let mut run = ScoreRun::new("a1").unwrap();
        let mut calls = 0;
        let mut apply = |text: &str| {
            run.score(text, || {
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
            assert_eq!(run.score(&"x".repeat(size), || Some(10)), Some(10));
        }
        let text = "x".repeat(32);
        let mut calls = 0;
        for _ in 0..96 {
            run.score(&text, || {
                calls += 1;
                Some(10)
            });
        }
        assert_eq!(calls, 96);
        // The first score after the pause must be obtained afresh.
        assert_eq!(run.score(&text, || Some(20)), Some(20));
        assert_eq!(run.score(&text, || panic!("same key")), Some(20));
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
                            run.score(&path, || matcher.fuzzy_match(&path, query)),
                            original.fuzzy_match(&path, query),
                            "{query:?} in {path:?}"
                        );
                    }
                }
            }
        }
    }
}

//! Score-only compatibility with a fresh fuzzy-matcher 0.3.7 SkimMatcherV2
//! (Jinzhou Zhang, MIT). Recheck against that public API on upgrades.

use fuzzy_matcher::skim::SkimScoreConfig;

const UNREACHABLE: i32 = i16::MIN as i32;

#[derive(Clone, Copy)]
struct Score {
    hit: i32,
    gap: i32,
}

struct Column {
    ch: char,
    bonus: i32,
    rows: [Score; 2],
}

#[derive(Default)]
pub(super) struct Compact {
    columns: Vec<Column>,
    starts: Vec<usize>,
}

impl Compact {
    pub(super) fn score(&mut self, text: &str, pattern: &str) -> Option<i64> {
        if pattern.is_empty() {
            return Some(0);
        }
        let config = SkimScoreConfig::default();
        let smart_case = pattern.bytes().any(|b| b.is_ascii_uppercase());
        let matches = |a: char, b: char| a == b || (!smart_case && a.eq_ignore_ascii_case(&b));
        let blank = [
            Score {
                hit: UNREACHABLE,
                gap: config.gap_extension,
            },
            Score {
                hit: UNREACHABLE,
                gap: UNREACHABLE,
            },
        ];

        // Reuse capacity only. Find the earliest subsequence as we fill
        // the columns so a failed match never enters the scoring loop.
        self.columns.clear();
        self.starts.clear();
        let mut needed = pattern.chars().peekable();
        let mut previous = '\0';
        for (index, ch) in text.chars().enumerate() {
            if needed.peek().is_some_and(|&needle| matches(ch, needle)) {
                self.starts.push(index);
                needed.next();
            }
            let bonus = if index == 0 {
                config.bonus_head * config.bonus_first_char_multiplier
            } else if matches!(
                previous,
                '\0' | ' ' | '/' | '\\' | '|' | '(' | ')' | '[' | ']' | '{' | '}'
            ) {
                config.bonus_head
            } else if previous.is_ascii_punctuation() {
                config.bonus_break
            } else if ch.is_ascii_uppercase() && !previous.is_ascii_uppercase() {
                config.bonus_camel
            } else {
                0
            };
            self.columns.push(Column {
                ch,
                bonus,
                rows: blank,
            });
            previous = ch;
        }
        if needed.next().is_some() {
            return None;
        }

        let mut best = UNREACHABLE;
        for (i, (needle, &start)) in pattern.chars().zip(&self.starts).enumerate() {
            let row = (i + 1) % 2;
            // The compressed scorer includes the cell just before the
            // earliest hit in its final maximum. It may be two rows old.
            let mut left = if start == 0 {
                blank
            } else {
                self.columns[start - 1].rows
            };
            best = left[row].hit;
            for column in &mut self.columns[start..] {
                let hit = if matches(column.ch, needle) {
                    let diagonal = left[1 - row];
                    // In a fresh matrix, earlier writes in this column
                    // cannot exceed its own fixed consecutive bonus.
                    let consecutive = column.bonus.max(config.bonus_consecutive);
                    let penalty = if column.ch == needle {
                        0
                    } else {
                        config.penalty_case_mismatch
                    };
                    config.score_match
                        + penalty
                        + (diagonal.hit + consecutive).max(diagonal.gap + column.bonus)
                } else {
                    UNREACHABLE
                };
                let gap =
                    (left[row].hit + config.gap_start).max(left[row].gap) + config.gap_extension;
                column.rows[row] = Score { hit, gap };
                left = column.rows;
                best = best.max(hit);
            }
        }
        Some(i64::from(best))
    }
}

#[cfg(test)]
#[test]
fn tc_155_compact_scores_match_a_fresh_skim_for_every_candidate() {
    use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

    let mut buffer = Compact::default();
    let mut check = |pattern: &str, text: &str| {
        let expected = SkimMatcherV2::default().fuzzy_match(text, pattern);
        assert_eq!(
            buffer.score(text, pattern),
            expected,
            "{pattern:?} in {text:?}"
        );
    };
    // Reuse one buffer across successes, misses, and changes in width.
    for (pattern, cases) in [
        ("aaa", ["aa-a", "baaa", "aa-axxx", "xx-xaaa", "baaaxxx"]),
        ("aaax", ["aa-ax", "baaax", "caaax", "", "AaaX"]),
        ("aAb", ["aAb", "aab", "AAAb", "a-aAb", "aAB"]),
        ("00t", ["000.txt", "0-0-t", "b00Tt", "00", "0/0.T"]),
        ("abaaa", ["abaaa", "aB-AA-a", "ABcaaa", "aaba", "ababaaba"]),
        (
            "ガガガ",
            ["ガガ-ガ", "bガガガ", "カ\u{3099}ガガ", "字ガガガ", "ガガ"],
        ),
        (
            "ああい",
            ["ああい", "あ😀あ/い", "あい", "あアい", "あああい"],
        ),
    ] {
        for text in cases {
            check(pattern, text);
        }
    }
    for byte in 0..=127u8 {
        let prev = char::from(byte);
        check("aaa", &format!("x{prev}aAa"));
        check("AAb", &format!("x{prev}AAb"));
        check("000", &format!("0{prev}000"));
    }
    // The maximum in a compressed row includes the position just
    // before its earliest hit. A long gap can make that cell win.
    for gap in [0, 1, 100, 124, 125, 126, 1024] {
        let padding = "x".repeat(gap);
        check("aaa", &format!("a{padding}aa"));
        check("aaa", &format!("aa{padding}a"));
        check("aaa", &format!("a{padding}a"));
    }
    for length in [127, 128, 129] {
        let pattern = "a".repeat(length);
        check(&pattern, &format!("z{pattern}"));
        check(&pattern, &pattern[1..]);
    }
    check("", "");
    check("llt", "ll-t");
    check("llt", "bllt");
}

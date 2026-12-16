// 36 ASCII characters × four ordered byte ranges. The search engine still
// decides membership and score. Reusing a quarter is deliberately allowed.
pub(super) struct Bitmap(pub Vec<u64>);

fn index(c: u8) -> usize {
    match c.to_ascii_lowercase() {
        b @ b'a'..=b'z' => usize::from(b - b'a'),
        b @ b'0'..=b'9' => 26 + usize::from(b - b'0'),
        _ => unreachable!(),
    }
}

impl Bitmap {
    pub fn new(n: usize) -> Self {
        Self(vec![0; 144 * n.div_ceil(64)])
    }

    pub fn add(&mut self, i: usize, path: &str) {
        let width = self.0.len() / 144;
        for (pos, c) in path.bytes().enumerate() {
            if c.is_ascii_alphanumeric() {
                let row = index(c) * 4 + pos * 4 / path.len();
                self.0[row * width + i / 64] |= 1 << (i % 64);
            }
        }
    }

    pub fn filter(&self, q: &str) -> Vec<u64> {
        let width = self.0.len() / 144;
        if q.is_empty() || !q.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return vec![u64::MAX; width];
        }
        (0..width)
            .map(|word| {
                let mut state = [u64::MAX; 4];
                for c in q.bytes() {
                    let mut earlier = 0;
                    for (part, mask) in state.iter_mut().enumerate() {
                        earlier |= *mask;
                        *mask = earlier & self.0[(index(c) * 4 + part) * width + word];
                    }
                }
                state.into_iter().fold(0, |a, b| a | b)
            })
            .collect()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coarse_order_allows_gaps_repeats_and_same_quarter() {
        let paths = ["aB/ccccccccccccc", "b---a---c---d", "資料/abc", "aabbcc"];
        let mut map = Bitmap::new(paths.len());
        for (i, p) in paths.iter().enumerate() {
            map.add(i, p);
        }
        assert_eq!(map.filter("AbC"), vec![0b1101]);
        assert_ne!(map.filter("aabbcc")[0] & 8, 0);
        for q in ["日本語", "a|b", "!abc", "a b", "name:x", "'abc", "^a", ""] {
            assert_eq!(map.filter(q), vec![u64::MAX]);
        }
    }
}

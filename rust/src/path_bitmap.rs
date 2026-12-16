//! Conservative subsequence filter. A later character can be in the same
//! quarter (including a repeated character) or in any subsequent quarter.
const PARTS: usize = 4;
const ROWS: usize = 36 * PARTS;
pub(crate) const BLOCK: usize = 1024;

pub(crate) fn supported(query: &str) -> bool {
    (1..=64).contains(&query.len()) && query.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn index(byte: u8) -> usize {
    match byte.to_ascii_lowercase() {
        b @ b'a'..=b'z' => usize::from(b - b'a'),
        b @ b'0'..=b'9' => 26 + usize::from(b - b'0'),
        _ => unreachable!(),
    }
}

#[derive(Debug)]
pub(crate) struct Bitmap {
    width: usize,
    bits: Vec<u64>,
}

impl Bitmap {
    pub(crate) fn new(rows: usize) -> Self {
        let width = rows.div_ceil(64);
        Self {
            width,
            bits: vec![0; ROWS * width],
        }
    }

    pub(crate) fn add(&mut self, i: usize, path: &[u8]) {
        for (pos, &b) in path.iter().enumerate() {
            if b.is_ascii_alphanumeric() {
                let row = index(b) * PARTS + pos * PARTS / path.len();
                self.bits[row * self.width + i / 64] |= 1 << (i % 64);
            }
        }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        self.bits.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    pub(crate) fn decode(data: &[u8], rows: usize) -> Option<Self> {
        let mut map = Self::new(rows);
        if data.len() != map.bits.len() * 8 {
            return None;
        }
        for (word, b) in map.bits.iter_mut().zip(data.chunks_exact(8)) {
            *word = u64::from_le_bytes(b.try_into().ok()?);
        }
        Some(map)
    }

    pub(crate) fn masks(&self, q: &str) -> impl Iterator<Item = u64> + '_ {
        debug_assert!(supported(q));
        let mut chars = [0; 64];
        for (dst, b) in chars.iter_mut().zip(q.bytes()) {
            *dst = index(b) * PARTS;
        }
        let n = q.len();
        (0..self.width).map(move |word| {
            let mut state = [u64::MAX; PARTS];
            for &row in &chars[..n] {
                let mut earlier = 0;
                for (part, mask) in state.iter_mut().enumerate() {
                    earlier |= *mask;
                    *mask = earlier & self.bits[(row + part) * self.width + word];
                }
            }
            state.into_iter().fold(0, |a, b| a | b)
        })
    }
}

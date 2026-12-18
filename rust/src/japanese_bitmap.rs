//! Conservative Japanese subsequence prefilter shared by disk and live snapshots.
//! Hash collisions can only add candidates. Order, multiplicity and mixed ASCII
//! terms are resolved by the normal matcher.
const PLANES: usize = 64;
pub(crate) const SUMMARY_BYTES: usize = 64;

fn japanese(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ー' | '々' | '\u{3400}'..='\u{4dbf}' | '一'..='\u{9fff}')
}

fn row_bits(c: char) -> u64 {
    let hash = (c as u32).wrapping_mul(0x9e3779b9);
    (1 << (hash >> 26)) | (1 << ((hash >> 14) & 63))
}

fn block_bit(c: char) -> (usize, u8) {
    let hash = (c as u32).wrapping_mul(0x85ebca6b) >> 23;
    (hash as usize / 8, 1 << (hash % 8))
}

// Disk and live indexes contain raw scalars. A composed query character
// may be stored as two scalars, so only require unambiguous characters.
fn required(c: char) -> bool {
    japanese(c) && !crate::query::has_kana_decomposition(c)
}

pub(crate) struct JapaneseQuery<'a> {
    text: &'a str,
    bits: u64,
}

impl<'a> JapaneseQuery<'a> {
    pub(crate) fn new(text: &'a str) -> Option<Self> {
        if text.len() > 64 || text.is_ascii() {
            return None;
        }
        let mut bits = 0;
        for c in text.chars() {
            if japanese(c) {
                if required(c) {
                    bits |= row_bits(c);
                }
            } else if !c.is_ascii_alphanumeric() {
                return None;
            }
        }
        (bits != 0).then_some(Self { text, bits })
    }

    pub(crate) fn possible(&self, summary: &[u8; SUMMARY_BYTES]) -> bool {
        self.text.chars().filter(|&c| required(c)).all(|c| {
            let (byte, bit) = block_bit(c);
            summary[byte] & bit != 0
        })
    }

    // Store little-endian columns so a query only fetches the requested planes.
    pub(crate) fn masks(&self, planes: &[u8], width: usize) -> Option<Vec<u64>> {
        if planes.len() != PLANES * width * 8 {
            return None;
        }
        let mut mask = vec![u64::MAX; width];
        let mut bits = self.bits;
        while bits != 0 {
            let start = bits.trailing_zeros() as usize * width * 8;
            for (dst, bytes) in mask.iter_mut().zip(planes[start..].chunks_exact(8)) {
                *dst &= u64::from_le_bytes(bytes.try_into().ok()?);
            }
            bits &= bits - 1;
        }
        Some(mask)
    }
}

pub(crate) struct JapaneseBitmap {
    pub(crate) summary: [u8; SUMMARY_BYTES],
    pub(crate) planes: Vec<u8>,
    width: usize,
}

impl JapaneseBitmap {
    pub(crate) fn new(rows: usize) -> Self {
        let width = rows.div_ceil(64);
        Self {
            summary: [0; SUMMARY_BYTES],
            planes: vec![0; PLANES * width * 8],
            width,
        }
    }

    pub(crate) fn add(&mut self, i: usize, path: &str) {
        let mut bits = 0;
        for c in path.chars().filter(|&c| japanese(c)) {
            let (byte, bit) = block_bit(c);
            self.summary[byte] |= bit;
            bits |= row_bits(c);
        }
        while bits != 0 {
            let start = bits.trailing_zeros() as usize * self.width * 8;
            self.planes[start + i / 8] |= 1 << (i % 8);
            bits &= bits - 1;
        }
    }

    pub(crate) fn masks(&self, query: &JapaneseQuery<'_>) -> Option<Vec<u64>> {
        if !query.possible(&self.summary) {
            return Some(vec![0; self.width]);
        }
        query.masks(&self.planes, self.width)
    }
}

#[test]
fn tc_240_voiced_kana_cannot_exclude_decomposed_rows() {
    let mut bitmap = JapaneseBitmap::new(1);
    bitmap.add(0, "カ\u{3099}イト\u{3099}資料");
    for q in ["ガイド", "ガイド資料", "カ\u{3099}イト\u{3099}"] {
        if let Some(query) = JapaneseQuery::new(q) {
            assert_ne!(bitmap.masks(&query).unwrap()[0] & 1, 0, "{q}");
        }
    }
}

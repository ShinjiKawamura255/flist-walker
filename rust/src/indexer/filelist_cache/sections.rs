//! FWLIST08/09. The optional ASCII and Japanese heatmaps follow the path
//! frames, so a sequential full load never crosses into either region.
use super::*;

pub(super) struct Sections {
    pub ascii: Section,
    pub japanese: Section,
}

pub(super) struct Section {
    offset: usize,
    pub len: usize,
    pub(super) digest: [u8; 32],
    available: bool,
}

impl Sections {
    pub fn external(src: &mut &[u8]) -> Option<Self> {
        let ascii = Section::parse(src, 12, MAX_ASCII, usize::MAX)?;
        let japanese = Section::parse(src, 12 + ascii.len, MAX_JAPANESE, usize::MAX)?;
        Some(Self { ascii, japanese })
    }

    pub fn parse(src: &mut &[u8], start: usize, file_len: usize) -> Option<Self> {
        let ascii = Section::parse(src, start, MAX_ASCII, file_len)?;
        let japanese = Section::parse(src, start + ascii.len, MAX_JAPANESE, file_len)?;
        if file_len > japanese.offset + japanese.len {
            return None;
        }
        Some(Self { ascii, japanese })
    }
}

impl Section {
    fn parse(src: &mut &[u8], offset: usize, limit: usize, file_len: usize) -> Option<Self> {
        let len = number(src)?;
        if len > limit {
            return None;
        }
        Some(Self {
            offset,
            len,
            digest: take(src, 32)?.try_into().ok()?,
            available: offset + len <= file_len,
        })
    }

    pub fn block(&self, cursor: &mut usize, len: usize) -> Option<Range<usize>> {
        let start = *cursor;
        *cursor = start.checked_add(len)?;
        (*cursor <= self.len).then_some(start..*cursor)
    }

    pub fn load(&self, file: &mut fs::File, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
        if !self.available || cancel() {
            return None;
        }
        let mut bytes = vec![0; self.len];
        if !bytes.is_empty() {
            file.seek(SeekFrom::Start(self.offset as u64)).ok()?;
            read(file, &mut bytes, cancel)?;
        }
        (checksum(&bytes, cancel)? == self.digest).then_some(bytes)
    }
}

pub(super) fn masks(
    mut src: &[u8],
    count: usize,
    ascii: Option<&str>,
    japanese: Option<&JapaneseQuery<'_>>,
) -> Option<Vec<u64>> {
    let width = count.div_ceil(64);
    let result = if let Some(q) = ascii {
        Bitmap::decode(&unpack(&mut src)?, count)?
            .masks(q)
            .collect()
    } else if src.is_empty() {
        vec![0; width]
    } else {
        let q = japanese?;
        let summary = take(&mut src, SUMMARY_BYTES)?.try_into().ok()?;
        if q.possible(summary) {
            q.masks(&unpack(&mut src)?, width)?
        } else {
            codec::skip(&mut src)?;
            vec![0; width]
        }
    };
    src.is_empty().then_some(result)
}

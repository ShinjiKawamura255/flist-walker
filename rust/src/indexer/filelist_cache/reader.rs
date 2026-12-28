//! FWLIST04/05 contain interleaved frames and a whole-file checksum.
//! FWLIST06 through FWLIST09 check the directory first, then verify every selected
//! path frame before exposing any candidate to the caller.
use super::codec::{number, take, unpack};
use super::*;
use crate::japanese_bitmap::{JapaneseQuery, SUMMARY_BYTES};
use crate::path_bitmap::Bitmap;
use std::{
    io::{Seek, SeekFrom},
    ops::Range,
};

#[path = "peer.rs"]
mod peer;
#[path = "sections.rs"]
mod sections;
use sections::Sections;

pub(super) struct Cache {
    file: fs::File,
    logical_size: usize,
    bytes: Vec<u8>,
    prefix: Range<usize>,
    payload: Option<usize>,
    stamp: Stamp,
    sections: Option<Sections>,
    external: Option<PathBuf>,
}

fn read(file: &mut fs::File, dest: &mut [u8], cancel: &dyn Fn() -> bool) -> Option<()> {
    for chunk in dest.chunks_mut(CHUNK) {
        if cancel() {
            return None;
        }
        file.read_exact(chunk).ok()?;
        #[cfg(test)]
        CACHE_BYTES.set(CACHE_BYTES.get() + chunk.len());
    }
    Some(())
}

fn verify_generation<T>(
    list: &Path,
    size: usize,
    expected: [u8; 32],
    restore: impl FnOnce() -> Option<T>,
) -> Option<T> {
    if expected != version::observe(list, size)? {
        return None;
    }
    let result = restore()?;
    (expected == version::observe(list, size)?).then_some(result)
}

impl Cache {
    // Integrity and path binding alone cannot establish freshness.
    pub(super) fn read_index(list: &Path, size: usize, cancel: &impl Fn() -> bool) -> Option<Self> {
        if !(MIN..=MAX).contains(&size) || cancel() {
            return None;
        }
        let (path, key) = slot(list)?;
        if !private(path.parent()?) || !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        Self::read_directory(fs::File::open(path).ok()?, key, Some(size), None, cancel)
    }

    pub(super) fn portable(list: &Path, size: usize, cancel: &impl Fn() -> bool) -> Option<Self> {
        Self::portable_unless_same(list, size, None, cancel)
    }

    pub(super) fn portable_unless_same(
        list: &Path,
        size: usize,
        local_digest: Option<&[u8]>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Self> {
        let file = shared::open_paths(list, local_digest)?;
        Self::read_directory(
            file,
            shared::key(),
            Some(size),
            Some(list.with_file_name(shared::HEATMAP)),
            cancel,
        )
    }

    fn read_directory(
        mut file: fs::File,
        key: [u8; 32],
        expected_size: Option<usize>,
        external: Option<PathBuf>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Self> {
        let meta = file.metadata().ok()?;
        let len = usize::try_from(meta.len()).ok()?;
        if !meta.is_file() || len > MAX_IMAGE {
            return None;
        }
        let mut start = [0u8; 12];
        read(&mut file, &mut start, cancel)?;
        let magic = &start[..8];
        let portable = magic == shared::PATHS;
        if portable != external.is_some() {
            return None;
        }
        let split = portable || magic == INDEXED || magic == CONTENT;
        // Legacy writers never emitted larger images. Keep their allocation bound.
        const LEGACY_MAX: usize = 128 * 1024 * 1024;
        if !split && (len > LEGACY_MAX || expected_size? > LEGACY_MAX) {
            return None;
        }
        let (head, mut payload) = if split || magic == INLINE_INDEXED || magic == INLINE_CONTENT {
            let head = number(&mut &start[8..])?.checked_add(32)?;
            (head, Some(len.checked_sub(head)?))
        } else if magic == MAGIC || magic == MANAGED {
            (len, None)
        } else {
            return None;
        };
        let header_limit = if split { MAX_DIRECTORY } else { LEGACY_MAX };
        if !(start.len() + 32..=header_limit).contains(&head) {
            return None;
        }
        let mut bytes = vec![0; head];
        bytes[..12].copy_from_slice(&start);
        read(&mut file, &mut bytes[12..], cancel)?;
        let (body, tag) = bytes.split_at(head - 32);
        let mut src = &body[if payload.is_some() { 12 } else { 8 }..];
        let size = number(&mut src)?;
        if size > MAX
            || expected_size.is_some_and(|expected| expected != size)
            || take(&mut src, 32)? != key
            || checksum(body, cancel)? != tag
        {
            return None;
        }
        let expected: [u8; 32] = take(&mut src, 32)?.try_into().ok()?;
        let sections = if split {
            let paths = number(&mut src)?;
            if paths > MAX_PATHS || paths > payload? {
                return None;
            }
            payload = Some(paths);
            if portable {
                if head + paths != len {
                    return None;
                }
                Some(Sections::external(&mut src)?)
            } else {
                Some(Sections::parse(&mut src, head + paths, len)?)
            }
        } else {
            None
        };
        let prefix_len = if magic == MAGIC { 0 } else { number(&mut src)? };
        if prefix_len > 4096 || prefix_len > size {
            return None;
        }
        let pos = body.len() - src.len();
        let prefix = take(&mut src, prefix_len)?;
        if src.is_empty() || (portable && !shared::valid_prefix(prefix)) {
            return None;
        }
        Some(Self {
            file,
            logical_size: size,
            bytes,
            prefix: pos..pos + prefix_len,
            payload,
            sections,
            external,
            stamp: if portable || magic == CONTENT || magic == INLINE_CONTENT {
                Stamp::Content(expected)
            } else {
                Stamp::Generation(expected)
            },
        })
    }

    pub(super) fn policy_hint(self, list: &Path, size: usize) -> Option<PolicyHint> {
        match self.stamp {
            Stamp::Content(digest) => Some(PolicyHint::ContentDigest(digest)),
            Stamp::Generation(expected) => verify_generation(list, size, expected, || {
                Some(PolicyHint::VerifiedHeader(self.bytes[self.prefix].to_vec()))
            }),
        }
    }

    pub(super) fn kind_digest(&self) -> Option<&[u8]> {
        let end = self.bytes.len().checked_sub(32)?;
        (self.sections.is_some() && self.bytes[self.prefix.end] & KINDS != 0)
            .then(|| self.bytes.get(end.checked_sub(32)?..end))
            .flatten()
    }

    pub(super) fn matches_source(&self, list: &Path, size: usize, digest: [u8; 32]) -> bool {
        match self.stamp {
            Stamp::Generation(expected) => version::observe(list, size) == Some(expected),
            Stamp::Content(expected) => expected == digest,
        }
    }

    pub(super) fn needs_digest(&self) -> bool {
        matches!(self.stamp, Stamp::Content(_))
    }

    pub(super) fn lookup(
        self,
        list: &Path,
        size: usize,
        mode: ReadMode<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Lookup> {
        let expected = match self.stamp {
            Stamp::Generation(value) => {
                return verify_generation(list, size, value, || {
                    self.decode_for(size, mode, cancel)
                })
                .map(Lookup::Cached);
            }
            Stamp::Content(value) => value,
        };
        let (mut file, before) = version::open(list, size)?;
        let mut hash = Sha256::new();
        scan(&mut file, size, cancel, |chunk| {
            hash.update(chunk);
            Some(())
        })?;
        let digest: [u8; 32] = hash.finalize().into();
        let hit = (digest == expected)
            .then(|| self.decode_for(size, mode, cancel))
            .flatten();
        let result = if let Some(hit) = hit {
            Lookup::Cached(hit)
        } else {
            if cancel() || matches!(mode, ReadMode::Kinds) {
                return None;
            }
            file.rewind().ok()?;
            let mut text = Vec::with_capacity(size);
            scan(&mut file, size, cancel, |chunk| {
                text.extend_from_slice(chunk);
                Some(())
            })?;
            Lookup::Text(text)
        };
        // Keep the original handle alive while checking for replacement by name.
        (version::open(list, size)?.1 == before).then_some(result)
    }

    fn decode(self, size: usize, q: Option<&str>, cancel: &impl Fn() -> bool) -> Option<Hit> {
        self.decode_for(size, ReadMode::Rows(q), cancel)
    }

    fn decode_for(
        mut self,
        size: usize,
        mode: ReadMode<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Hit> {
        let (mut hit, blocks, offset) = self.parse(size, mode, cancel)?;
        if self.sections.is_some() && matches!(mode, ReadMode::Rows(Some(_))) && !blocks.is_empty()
        {
            self.file
                .seek(SeekFrom::Start(self.bytes.len() as u64))
                .ok()?;
        }
        read_frames(&mut self.file, &blocks, offset, &mut hit, mode, cancel)?;
        (!cancel()).then_some(hit)
    }

    fn parse(
        &mut self,
        size: usize,
        mode: ReadMode<'_>,
        cancel: &impl Fn() -> bool,
    ) -> Option<(Hit, Vec<Frame>, usize)> {
        self.parse_frames(size, mode, FramePolicy::Selected, cancel)
    }

    fn parse_frames(
        &mut self,
        size: usize,
        mode: ReadMode<'_>,
        policy: FramePolicy,
        cancel: &impl Fn() -> bool,
    ) -> Option<(Hit, Vec<Frame>, usize)> {
        let q = match mode {
            ReadMode::Paths => None,
            ReadMode::Rows(q) => q,
            ReadMode::Kinds => {
                self.kind_digest()?;
                None
            }
        };
        let size = size - self.prefix.len();
        let mut src = &self.bytes[self.prefix.end..self.bytes.len() - 32];
        let flags = take(&mut src, 1)?[0];
        if flags & !(NESTED | LOGICAL_ROWS | KINDS) != 0 {
            return None;
        }
        if flags & KINDS != 0 {
            self.sections.as_ref()?;
            src = src.get(..src.len().checked_sub(32)?)?;
        }
        let omitted = if flags & LOGICAL_ROWS != 0 {
            if self.payload.is_none() || (!self.prefix.is_empty() && self.sections.is_none()) {
                return None;
            }
            let (directory, mut trailer) = src.split_at_checked(src.len().checked_sub(4)?)?;
            src = directory;
            number(&mut trailer)?
        } else {
            0
        };
        let decoded_size = size.checked_sub(omitted)?;
        let directory_end = self.prefix.end + 1 + src.len();
        // A nested list can override whole subtrees before any filtering.
        let query = if flags & NESTED != 0 { None } else { q };
        let ascii = query.filter(|q| crate::path_bitmap::supported(q));
        let jp = query
            .filter(|_| self.payload.is_some())
            .and_then(JapaneseQuery::new);
        // Only supported projections need a map. A missing or corrupt section
        // expands the candidate set to all rows, without a source reread.
        let map = self.sections.as_ref().and_then(|sections| {
            let section = if ascii.is_some() {
                &sections.ascii
            } else if jp.is_some() {
                &sections.japanese
            } else {
                return None;
            };
            if let Some(path) = &self.external {
                let mut file = shared::open(path, shared::MAPS)?;
                section.load(&mut file, cancel)
            } else {
                section.load(&mut self.file, cancel)
            }
        });
        if cancel() {
            return None;
        }
        let projected =
            (ascii.is_some() || jp.is_some()) && (self.sections.is_none() || map.is_some());
        let (mut a_offset, mut j_offset) = (0, 0);
        let mut hit = Hit {
            header: self.bytes[self.prefix.clone()].to_vec(),
            portable: self.external.is_some()
                || (!self.prefix.is_empty() && self.sections.is_some()),
            blocks: Vec::new(),
            kinds: Vec::new(),
            projected_total: None,
            has_child_candidate: false,
        };
        let mut blocks = Vec::new();
        let (mut rows, mut raw, mut offset) = (0, 0, 0);
        // Reused frames can be short. Keep the original bounded parser budget.
        let mut remaining = block_limit(size);
        while !src.is_empty() {
            if cancel() || remaining == 0 {
                return None;
            }
            remaining -= 1;
            let begin = directory_end - src.len();
            let count = number(&mut src)?;
            if !(1..=BLOCK).contains(&count) || rows + count > MAX_ROWS {
                return None;
            }
            let len = number(&mut src)?;
            if !(count * 2..=BLOCK_BYTES).contains(&len) || raw + len > decoded_size {
                return None;
            }
            rows += count;
            raw += len;
            let encoding = take(&mut src, 1)?[0];
            let packing = match encoding & !1 {
                0 => KindPacking::Absent,
                2 => KindPacking::Legacy,
                6 => KindPacking::Targets,
                _ => return None,
            };
            if (encoding >= 2) != (flags & KINDS != 0) {
                return None;
            }
            let front = encoding & 1 != 0;
            let (ascii_range, japanese_range, masks) = if let Some(sections) = &self.sections {
                let a = sections.ascii.block(&mut a_offset, number(&mut src)?)?;
                let j = sections.japanese.block(&mut j_offset, number(&mut src)?)?;
                let masks = if let Some(data) = &map {
                    let range = if ascii.is_some() {
                        a.clone()
                    } else {
                        j.clone()
                    };
                    sections::masks(data.get(range)?, count, ascii, jp.as_ref())?
                } else {
                    Vec::new()
                };
                (a, j, masks)
            } else {
                (
                    0..0,
                    0..0,
                    inline_masks(&mut src, count, ascii, jp.as_ref(), self.payload.is_some())?,
                )
            };
            let needed = masks.is_empty() || masks.iter().any(|&word| word != 0);
            let block = Block {
                count,
                len,
                front,
                packing,
                masks,
            };
            if let Some(payload) = self.payload {
                let packed = number(&mut src)?;
                if !(12..=CHUNK + 12 + packing.len(count)).contains(&packed)
                    || offset + packed > payload
                {
                    return None;
                }
                let digest = take(&mut src, 32)?;
                if needed || !matches!(policy, FramePolicy::Selected) {
                    blocks.push(Frame {
                        verify_only: !needed || matches!(policy, FramePolicy::Checksums),
                        ascii_range,
                        japanese_range,
                        raw_start: raw - len,
                        block,
                        range: offset..offset + packed,
                        digest: digest.try_into().ok()?,
                        index: begin..directory_end - src.len(),
                    });
                }
                offset += packed;
            } else if needed {
                let part = block.decode(hit.portable, &unpack(&mut src)?, &[])?;
                hit.append_block(part, mode);
            } else {
                codec::skip(&mut src)?;
            }
        }
        if let Some(sections) = &self.sections {
            if a_offset != sections.ascii.len || j_offset != sections.japanese.len {
                return None;
            }
        }
        if raw != decoded_size || self.payload.is_some_and(|total| total != offset) {
            return None;
        }
        if projected {
            hit.projected_total = Some(rows);
        }
        (!cancel()).then_some((hit, blocks, offset))
    }

    // The caller has verified the entire managed body against BodySHA256.
    // Bind references to that exact header and payload before replacement.
    pub(super) fn reuse(
        mut self,
        list: &Path,
        original: &[u8],
        changes: &super::super::auto::refresh::Changes,
        cancel: &impl Fn() -> bool,
    ) -> Option<Reuse> {
        let matches = match self.stamp {
            Stamp::Content(digest) => matches_content(original, digest, cancel),
            Stamp::Generation(value) => version::observe(list, original.len())? == value,
        };
        if !matches {
            return None;
        }
        let sections = self.sections.as_ref()?;
        if self.prefix.is_empty()
            || self.bytes[self.prefix.clone()] != *original.get(..self.prefix.len())?
            || self.bytes[self.prefix.end] & !KINDS != 0
        {
            return None;
        }
        // Refresh needs both maps to copy unchanged spans. Never transplant
        // inline metadata from an older format into a split directory.
        let ascii = sections.ascii.load(&mut self.file, cancel)?;
        let japanese = sections.japanese.load(&mut self.file, cancel)?;
        let (_, blocks, _) = self.parse(original.len(), ReadMode::Rows(None), cancel)?;
        self.file
            .seek(SeekFrom::Start(self.bytes.len() as u64))
            .ok()?;
        let mut data = vec![0; self.payload?];
        read(&mut self.file, &mut data, cancel)?;
        let old = &original[self.prefix.len()..];
        let new = changes.body.as_bytes();
        let mut deleted = changes.removed.iter().peekable();
        let mut shift = 0;
        let mut spans = std::collections::VecDeque::new();
        for frame in blocks {
            if cancel() {
                return None;
            }
            let offset = frame.raw_start;
            let end = offset + frame.block.len;
            let start = offset.checked_sub(shift)?;
            while let Some(r) = deleted.next_if(|r| r.start < end) {
                shift += r.len();
            }
            if new.get(start..start + frame.block.len) == Some(&old[offset..end])
                && checksum(&data[frame.range.clone()], cancel)? == frame.digest
            {
                spans.push_back(Span {
                    start,
                    packing: frame.block.packing,
                    len: frame.block.len,
                    count: frame.block.count,
                    ascii: frame.ascii_range,
                    japanese: frame.japanese_range,
                    index: frame.index,
                    packed: frame.range,
                });
            }
        }
        Some(Reuse {
            ascii,
            japanese,
            index: self.bytes,
            data,
            spans,
        })
    }
}

// FWLIST04..07 embed the maps inside the checksummed directory.
fn inline_masks(
    src: &mut &[u8],
    count: usize,
    ascii: Option<&str>,
    jp: Option<&JapaneseQuery<'_>>,
    indexed: bool,
) -> Option<Vec<u64>> {
    let mut masks = if let Some(q) = ascii {
        let bits = unpack(src)?;
        Bitmap::decode(&bits, count)?.masks(q).collect::<Vec<_>>()
    } else {
        codec::skip(src)?;
        vec![u64::MAX; count.div_ceil(64)]
    };
    if indexed {
        match take(src, 1)? {
            [0] => {
                if jp.is_some() {
                    masks.fill(0);
                }
            }
            [1] => {
                let summary: &[u8; SUMMARY_BYTES] = take(src, SUMMARY_BYTES)?.try_into().ok()?;
                if let Some(q) = jp {
                    if q.possible(summary) {
                        masks = q.masks(&unpack(src)?, count.div_ceil(64))?;
                    } else {
                        codec::skip(src)?;
                        masks.fill(0);
                    }
                } else {
                    codec::skip(src)?;
                }
            }
            _ => return None,
        }
    }
    Some(masks)
}

struct Block {
    count: usize,
    len: usize,
    front: bool,
    packing: KindPacking,
    // No filter on a full load, including a skipped or unavailable map.
    masks: Vec<u64>,
}

struct DecodedBlock {
    paths: PathBlock,
    kinds: Vec<u8>,
    has_child_candidate: bool,
}

impl Hit {
    fn append_block(&mut self, part: DecodedBlock, mode: ReadMode<'_>) {
        self.has_child_candidate |= part.has_child_candidate;
        self.kinds.extend(part.kinds);
        // Kinds-only reads still validate every path, but retain none.
        if !matches!(mode, ReadMode::Kinds) {
            self.blocks.push(part.paths);
        }
    }
}

impl Block {
    #[cfg(test)]
    fn prepare(&self) -> DecodedBlock {
        // The validated block length includes a delimiter per row.
        DecodedBlock {
            paths: PathBlock::new(self.len - self.count, self.count),
            kinds: Vec::with_capacity(self.count),
            has_child_candidate: false,
        }
    }

    fn child_candidate(path: &str) -> bool {
        // Decide before streaming the first batch, including a child in
        // the last frame. Portable caches can use either separator.
        path.strip_suffix("FileList.txt")
            .or_else(|| path.strip_suffix("filelist.txt"))
            .or_else(|| path.strip_suffix(shared::CACHE))
            .is_some_and(|parent| parent.ends_with(['/', '\\']))
    }

    fn kind(&self, kinds: &[u8], i: usize) -> Option<u8> {
        let code = match self.packing {
            KindPacking::Absent => 0,
            KindPacking::Legacy => (kinds.get(i / 4)? >> (2 * (i % 4))) & 3,
            KindPacking::Targets => (kinds.get(i / 2)? >> (4 * (i % 2))) & 15,
        };
        (code <= 5).then_some(code)
    }

    fn decode(&self, portable: bool, raw: &[u8], kinds: &[u8]) -> Option<DecodedBlock> {
        if self.masks.is_empty() {
            self.decode_rows::<false>(portable, raw, kinds)
        } else {
            self.decode_rows::<true>(portable, raw, kinds)
        }
    }

    fn decode_rows<const MASKED: bool>(
        &self,
        portable: bool,
        raw: &[u8],
        kinds: &[u8],
    ) -> Option<DecodedBlock> {
        let mut remaining = self.len.checked_sub(self.count)?;
        let mut bytes = Vec::with_capacity(remaining);
        let mut paths = PathBlock::new(0, self.count);
        let mut common = [0u16; BLOCK];
        let shared = common.get_mut(..self.count)?;
        let mut values = Vec::with_capacity(self.count);
        let mut previous = 0;
        let mut kept = 0;
        paths::segments(raw, self.count, self.front, |i, key, dir, suffix| {
            let size = key + dir.len() + suffix.len();
            remaining = remaining.checked_sub(size)?;
            let code = self.kind(kinds, i)?;
            let keep = !MASKED || *self.masks.get(i / 64)? & (1 << (i % 64)) != 0;
            if self.front {
                // An omitted predecessor is scratch space at the end
                // of the buffer. A retained one must remain untouched.
                if MASKED && previous == kept {
                    bytes.truncate(previous + key);
                } else {
                    bytes.extend_from_within(previous..previous + key);
                }
            } else if keep {
                bytes.extend_from_slice(dir);
            } else {
                return Some(());
            }
            bytes.extend_from_slice(suffix);
            previous = kept;
            if keep {
                kept = bytes.len();
                paths.offsets.push(u16::try_from(kept).ok()?);
                paths.longest = paths.longest.max(size);
                if !MASKED {
                    shared[i] = u16::try_from(key).ok()?;
                }
                values.push(code);
            }
            Some(())
        })?;
        if remaining != 0 {
            return None;
        }
        if MASKED {
            bytes.truncate(kept);
        }
        // UTF-8 can span adjacent rows in a malformed block. Check each
        // boundary too. With masks a predecessor may have been skipped,
        // so all prefix lengths stay zero and we validate entire rows.
        paths.text = String::from_utf8(bytes).ok()?;
        let mut has_child_candidate = false;
        for (bounds, &key) in paths.offsets.windows(2).zip(shared.iter()) {
            let path = paths.text.get(bounds[0] as usize..bounds[1] as usize)?;
            if !paths::relative_after(path, portable, key as usize) {
                return None;
            }
            has_child_candidate |= Self::child_candidate(path);
        }
        let mut part = DecodedBlock {
            paths,
            kinds: values,
            has_child_candidate,
        };
        self.compact_selection(&mut part);
        Some(part)
    }

    fn compact_selection(&self, part: &mut DecodedBlock) {
        if !self.masks.is_empty() {
            // A sparse query can select just one path from a large block.
            part.paths.text.shrink_to_fit();
            part.paths.offsets.shrink_to_fit();
        }
    }

    #[cfg(test)]
    fn select(
        &self,
        part: &mut DecodedBlock,
        portable: bool,
        i: usize,
        path: &[u8],
        code: u8,
    ) -> Option<()> {
        if !self.masks.is_empty() && self.masks[i / 64] & (1 << (i % 64)) == 0 {
            return Some(());
        }
        let path = std::str::from_utf8(path).ok()?;
        if !paths::relative(path, portable) {
            return None;
        }
        part.has_child_candidate |= Self::child_candidate(path);
        part.paths.push(path)?;
        part.kinds.push(code);
        Some(())
    }
}

enum FramePolicy {
    Selected,
    // A standalone cache has no text fallback. Even frames outside
    // a projected result must still match the verified directory.
    VerifyAll,
    // Policy inspection only needs to establish that all bytes still match.
    Checksums,
}

struct Frame {
    verify_only: bool,
    ascii_range: Range<usize>,
    japanese_range: Range<usize>,
    raw_start: usize,
    index: Range<usize>,
    block: Block,
    range: Range<usize>,
    digest: [u8; 32],
}

impl Frame {
    fn decode(&self, portable: bool, mut data: &[u8]) -> Result<Option<DecodedBlock>, ()> {
        if Sha256::digest(data)[..] != self.digest {
            return Err(());
        }
        if self.verify_only {
            return Ok(None);
        }
        let raw = unpack(&mut data).ok_or(())?;
        if data.len() != self.block.packing.len(self.block.count) {
            return Err(());
        }
        self.block.decode(portable, &raw, data).map(Some).ok_or(())
    }
}

// Read sequentially in bounded windows. For sparse projections coalesce small
// intervening gaps (one 4 KiB page) and seek past larger ones.
// Erase the callback type so each caller shares the same parallel decoder.
fn read_frames(
    file: &mut fs::File,
    mut frames: &[Frame],
    payload: usize,
    hit: &mut Hit,
    mode: ReadMode<'_>,
    cancel: &dyn Fn() -> bool,
) -> Option<()> {
    let kinds_only = matches!(mode, ReadMode::Kinds);
    let needed: usize = frames.iter().map(|f| f.range.len()).sum();
    let dense = needed * 4 >= payload * 3;
    let window = if kinds_only {
        1024 * 1024
    } else {
        4 * 1024 * 1024
    };
    let mut pos = 0;
    let mut buf = Vec::new();
    while let Some(first) = frames.first() {
        if cancel() {
            return None;
        }
        let start = first.range.start;
        let mut end = first.range.end;
        let mut count = 1;
        for next in &frames[1..] {
            if next.range.end - start > window || (!dense && next.range.start - end > 4096) {
                break;
            }
            end = next.range.end;
            count += 1;
        }
        if start > pos {
            file.seek_relative((start - pos) as i64).ok()?;
        }
        buf.resize(end - start, 0);
        read(file, &mut buf, cancel)?;
        for batch in frames[..count].chunks(parallel::BATCH) {
            if cancel() {
                return None;
            }
            let data = |frame: &Frame| &buf[frame.range.start - start..frame.range.end - start];
            if batch.len() < 4 || parallel::pool().is_none() {
                for frame in batch {
                    if cancel() {
                        return None;
                    }
                    if let Some(part) = frame.decode(hit.portable, data(frame)).ok()? {
                        hit.append_block(part, mode);
                    }
                }
                continue;
            }
            let portable = hit.portable;
            let parts = parallel::ordered(batch, |frame| frame.decode(portable, data(frame)));
            for part in parts {
                if cancel() {
                    return None;
                }
                if let Some(part) = part.ok()? {
                    hit.append_block(part, mode);
                }
            }
        }
        frames = &frames[count..];
        pos = end;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::codec::{pack, put};
    use super::*;
    use crate::indexer::tests::TempDir;

    #[test]
    fn tc_237_full_block_checks_utf8_per_path_and_preserves_kind_order() {
        for front in [false, true] {
            let mut bad = Vec::new();
            if !front {
                put(&mut bad, 1);
                put(&mut bad, 0);
            }
            // Together a valid UTF-8 character, separately two bad rows.
            for suffix in [b"a\xe3".as_slice(), b"\x81\x82"] {
                put(&mut bad, 0);
                put(&mut bad, suffix.len());
                bad.extend_from_slice(suffix);
            }
            let mut block = Block {
                count: 2,
                len: 6,
                front,
                packing: KindPacking::Targets,
                masks: Vec::new(),
            };
            assert!(block.decode(true, &bad, &[0x12]).is_none());
            let rows = ["sub/あ", "sub/い", "sub/FileList.txt", "root.ext"];
            let (directory, shared) = paths::candidates(&rows);
            let raw = if front { &shared } else { &directory };
            block.len = rows.iter().map(|r| r.len() + 1).sum();
            block.count = rows.len();
            let hints = [0x12, 0x54];
            let part = block.decode(true, raw, &hints).unwrap();
            assert!(part.has_child_candidate);
            assert_eq!(part.kinds, [2, 1, 4, 5]);
            assert_eq!(part.paths.longest, rows[2].len());
            assert!(part.paths.rows_from(0).eq(rows));
            assert!(block.decode(true, raw, &[0x12, 0x64]).is_none());
            assert!(block.decode(true, raw, &[0x12]).is_none());
            block.len -= 1;
            assert!(block.decode(true, raw, &hints).is_none());
            block.len += 2;
            assert!(block.decode(true, raw, &hints).is_none());
        }
    }

    #[test]
    fn tc_237_masked_rows_keep_their_own_boundaries_after_skipped_fronts() {
        // The two skipped rows extend the common prefix of the next retained
        // row, including part of a multibyte character. The last row is skipped.
        let rows = [
            "dir/a",
            "dir/long",
            "dir/long/あ",
            "dir/long/い",
            "dir/long/い/b",
            "dir/FileList.txt",
        ];
        let (dict, front) = paths::candidates(&rows);
        for (is_front, raw) in [(true, &front), (false, &dict)] {
            let block = Block {
                count: rows.len(),
                packing: KindPacking::Targets,
                front: is_front,
                len: rows.iter().map(|r| r.len() + 1).sum(),
                masks: vec![0b011001],
            };
            let part = block.decode(true, raw, &[0x21, 0x43, 0x05]).unwrap();
            assert!(part.paths.rows_from(0).eq([rows[0], rows[3], rows[4]]));
            assert_eq!(part.paths.longest, rows[4].len());
            assert_eq!(part.kinds, [1, 4, 5]);
            assert!(!part.has_child_candidate);
            // Kind codes still have to be valid on skipped rows.
            assert!(block.decode(true, raw, &[0x21, 0x43, 0xf5]).is_none());
        }
    }

    #[test]
    fn tc_237_front_rechecks_changed_components_and_skipped_predecessors() {
        for (first, next, masked) in [
            ("foo/..fine", "foo/..", false),
            ("foo/.fine", "foo/./file", false),
            ("foo/a", "foo/", false),
            ("foo/a", "foo//b", false),
            ("aX", "a:/root", false),
            ("ok/a", "ok/a/../file", false),
            ("ok/a", "ok/a\0x", false),
            ("ok/a", "ok/a\n", false),
            ("ok/a", "ok/a\r", false),
            ("../foo/old", "../foo/new", true),
            (r"foo\..\old", r"foo\..\other", true),
        ] {
            let block = Block {
                count: 2,
                packing: KindPacking::Absent,
                front: true,
                len: first.len() + next.len() + 2,
                masks: if masked { vec![2] } else { Vec::new() },
            };
            let (_, raw) = paths::candidates(&[first, next]);
            assert!(
                block.decode(true, &raw, &[]).is_none(),
                "{first:?} -> {next:?}"
            );
        }
    }

    #[test]
    fn tc_237_shared_frames_accept_peer_separators_but_not_traversal() {
        let root = Path::new("peer");
        for path in [
            "parent/sub/file.txt",
            r"parent\sub\file.txt",
            r"parent\..\file.txt",
        ] {
            let mut hit = Hit {
                header: Vec::new(),
                portable: true,
                blocks: Vec::new(),
                kinds: Vec::new(),
                projected_total: None,
                has_child_candidate: false,
            };
            let (front, packed) = paths::encode(&[path]);
            let block = Block {
                count: 1,
                packing: KindPacking::Absent,
                front,
                len: path.len() + 1,
                masks: Vec::new(),
            };
            let result = block
                .decode(hit.portable, &unpack(&mut packed.as_slice()).unwrap(), &[])
                .map(|part| hit.append_block(part, ReadMode::Rows(None)));
            if path.contains("..") {
                assert!(result.is_none() && hit.blocks.is_empty());
            } else {
                assert!(result.is_some());
                assert!(hit
                    .paths(root)
                    .eq([root.join("parent").join("sub").join("file.txt")]));
            }
        }
    }

    #[test]
    fn tc_240_legacy_images_keep_their_own_projection_rules() {
        let tmp = TempDir::new("legacy-index");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.txt");
        let rows = (0..10000)
            .map(|i| format!("資料_some_image_{i:07}.png"))
            .collect::<Vec<_>>();
        let body = rows.join("\n") + "\n";
        let dir = root.join("private");
        with_test_dir(&dir, || {
            for (magic, header) in [
                (MAGIC, ""),
                (INLINE_INDEXED, ""),
                (INLINE_CONTENT, ""),
                (
                    MANAGED,
                    "#@FlistWalker AutoUpdate=false\n#@FlistWalker UpdateInterval=6h\n",
                ),
            ] {
                let text = format!("{header}{body}");
                fs::write(&list, &text).unwrap();
                let (path, key) = slot(&list).unwrap();
                let mut bytes = magic.to_vec();
                let indexed = magic == INLINE_INDEXED || magic == INLINE_CONTENT;
                let mut frames = Vec::new();
                if indexed {
                    put(&mut bytes, 0);
                }
                put(&mut bytes, text.len());
                bytes.extend(key);
                // Linux deliberately rejects ctime values in the current clock
                // tick. Keep that guard active and wait only in this fixture.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                let version = loop {
                    if let Some(value) = version::observe(&list, text.len()) {
                        break value;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "no reliable source version"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(2));
                };
                let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
                bytes.extend(if magic == INLINE_CONTENT {
                    digest
                } else {
                    version
                });
                if magic != MAGIC {
                    put(&mut bytes, header.len());
                    bytes.extend(header.as_bytes());
                }
                bytes.push(0);
                for chunk in rows.chunks(BLOCK) {
                    let mut map = Bitmap::new(chunk.len());
                    let mut jp = crate::japanese_bitmap::JapaneseBitmap::new(chunk.len());
                    for (i, s) in chunk.iter().enumerate() {
                        jp.add(i, s);
                        map.add(i, s.as_bytes());
                    }
                    let (front, packed) =
                        paths::encode(&chunk.iter().map(String::as_str).collect::<Vec<_>>());
                    put(&mut bytes, chunk.len());
                    put(&mut bytes, chunk.iter().map(|s| s.len() + 1).sum());
                    bytes.push(front.into());
                    bytes.extend(pack(&map.encode()));
                    if indexed {
                        bytes.push(1);
                        bytes.extend(jp.summary);
                        bytes.extend(pack(&jp.planes));
                        put(&mut bytes, packed.len());
                        bytes.extend(Sha256::digest(&packed));
                        frames.extend(packed);
                    } else {
                        bytes.extend(packed);
                    }
                }
                if indexed {
                    let len = bytes.len() as u32;
                    bytes[8..12].copy_from_slice(&len.to_le_bytes());
                }
                bytes.extend(Sha256::digest(&bytes));
                bytes.extend(frames);
                prepare_store(&path).unwrap();
                store_image(&path, &bytes, &|| false).unwrap();
                SOURCE_READS.set(0);
                match policy_hint(&list, text.len(), &|| false).unwrap() {
                    PolicyHint::ContentDigest(saved) if magic == INLINE_CONTENT => {
                        assert_eq!(saved, digest)
                    }
                    PolicyHint::VerifiedHeader(saved) if magic != INLINE_CONTENT => {
                        assert_eq!(saved, header.as_bytes())
                    }
                    _ => panic!("incorrect legacy policy hint"),
                }
                let hit = load(&list, &root, Some("資料"), &|| false)
                    .unwrap()
                    .unwrap();
                assert_eq!(hit.projected_total, indexed.then_some(rows.len()));
                assert!(hit.paths(&root).eq(rows.iter().map(|r| root.join(r))));
                let hit = load(&list, &root, Some("xyz"), &|| false).unwrap().unwrap();
                assert_eq!(hit.projected_total, Some(rows.len()));
                assert_eq!(hit.paths(&root).count(), 0);
                assert_eq!(
                    SOURCE_READS.get(),
                    if magic == INLINE_CONTENT { 2 } else { 0 }
                );
                *bytes.last_mut().unwrap() ^= 1;
                fs::write(&path, bytes).unwrap();
                assert!(load(&list, &root, None, &|| false).unwrap().is_none());
            }
        });
    }
}

#[cfg(test)]
#[path = "share_probe/mod.rs"]
mod share_probe;

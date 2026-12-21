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
        Self::read_directory(fs::File::open(path).ok()?, key, size, None, cancel)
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
            shared::key(list)?,
            size,
            Some(list.with_file_name(shared::HEATMAP)),
            cancel,
        )
    }

    fn read_directory(
        mut file: fs::File,
        key: [u8; 32],
        size: usize,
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
        if !split && (len > LEGACY_MAX || size > LEGACY_MAX) {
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
        if number(&mut src)? != size || take(&mut src, 32)? != key || checksum(body, cancel)? != tag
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
        take(&mut src, prefix_len)?;
        if src.is_empty() {
            return None;
        }
        Some(Self {
            file,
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
        let q = match mode {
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
            text: String::with_capacity(if projected || matches!(mode, ReadMode::Kinds) {
                0
            } else {
                decoded_size
            }),
            ranges: Vec::new(),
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
            let mode = take(&mut src, 1)?[0];
            let packing = match mode & !1 {
                0 => KindPacking::Absent,
                2 => KindPacking::Legacy,
                6 => KindPacking::Targets,
                _ => return None,
            };
            if (mode >= 2) != (flags & KINDS != 0) {
                return None;
            }
            let front = mode & 1 != 0;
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
                if needed {
                    blocks.push(Frame {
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
                block.append(&mut hit, &unpack(&mut src)?, &[])?;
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

impl Block {
    fn append(&self, hit: &mut Hit, raw: &[u8], kinds: &[u8]) -> Option<()> {
        let mut len = 0;
        paths::decode(raw, self.count, self.front, |i, path| {
            len += path.len() + 1;
            if len > self.len {
                return None;
            }
            let code = match self.packing {
                KindPacking::Absent => 0,
                KindPacking::Legacy => (kinds.get(i / 4)? >> (2 * (i % 4))) & 3,
                KindPacking::Targets => (kinds.get(i / 2)? >> (4 * (i % 2))) & 15,
            };
            if code > 5 {
                return None;
            }
            self.select(hit, i, path, code)
        })?;
        (len == self.len).then_some(())
    }

    fn select(&self, hit: &mut Hit, i: usize, path: &[u8], kind: u8) -> Option<()> {
        if self.masks.is_empty() || self.masks[i / 64] & (1 << (i % 64)) != 0 {
            let path = std::str::from_utf8(path).ok()?;
            if !paths::relative(path, hit.portable) {
                return None;
            }
            // Decide before streaming the first batch, including a child in
            // the last frame. Portable caches can use either separator.
            if path
                .strip_suffix("FileList.txt")
                .or_else(|| path.strip_suffix("filelist.txt"))
                .is_some_and(|parent| parent.ends_with(['/', '\\']))
            {
                hit.has_child_candidate = true;
            }
            let begin = hit.text.len();
            hit.text.push_str(path);
            hit.kinds.push(kind);
            hit.ranges.push(begin as u32..hit.text.len() as u32);
        }
        Some(())
    }
}

struct Frame {
    ascii_range: Range<usize>,
    japanese_range: Range<usize>,
    raw_start: usize,
    index: Range<usize>,
    block: Block,
    range: Range<usize>,
    digest: [u8; 32],
}

impl Frame {
    fn decode_into(&self, hit: &mut Hit, mut data: &[u8]) -> Option<()> {
        if Sha256::digest(data)[..] != self.digest {
            return None;
        }
        let raw = unpack(&mut data)?;
        if data.len() != self.block.packing.len(self.block.count) {
            return None;
        }
        self.block.append(hit, &raw, data)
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
                    frame.decode_into(hit, data(frame))?;
                    if kinds_only {
                        hit.text.clear();
                        hit.ranges.clear();
                    }
                }
                continue;
            }
            let portable = hit.portable;
            let parts = parallel::ordered(batch, |frame| {
                let mut part = Hit {
                    header: Vec::new(),
                    portable,
                    text: String::with_capacity(frame.block.len),
                    ranges: Vec::with_capacity(frame.block.count),
                    kinds: Vec::with_capacity(frame.block.count),
                    projected_total: None,
                    has_child_candidate: false,
                };
                frame.decode_into(&mut part, data(frame))?;
                Some(part)
            });
            for part in parts {
                let part = part?;
                if cancel() {
                    return None;
                }
                hit.has_child_candidate |= part.has_child_candidate;
                hit.kinds.extend(part.kinds);
                // Even a kinds-only lookup validates every path first.
                if !kinds_only {
                    let base = hit.text.len() as u32;
                    hit.text.push_str(&part.text);
                    hit.ranges.extend(
                        part.ranges
                            .into_iter()
                            .map(|r| base + r.start..base + r.end),
                    );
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
                text: String::new(),
                ranges: Vec::new(),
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
            let result = block.append(&mut hit, &unpack(&mut packed.as_slice()).unwrap(), &[]);
            if path.contains("..") {
                assert!(result.is_none() && hit.ranges.is_empty());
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

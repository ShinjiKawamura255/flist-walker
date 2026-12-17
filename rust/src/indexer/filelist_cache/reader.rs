//! FWLIST04/05 contain interleaved frames and a whole-file checksum.
//! FWLIST06/07 check the directory first, then verify every selected
//! path frame before exposing any candidate to the caller.
use super::codec::{number, take, unpack};
use super::*;
use crate::japanese_bitmap::{JapaneseQuery, SUMMARY_BYTES};
use crate::path_bitmap::Bitmap;
use std::{io::Seek, ops::Range};

pub(super) struct Cache {
    file: fs::File,
    bytes: Vec<u8>,
    prefix: Range<usize>,
    payload: Option<usize>,
    stamp: Stamp,
}

fn read(file: &mut fs::File, dest: &mut [u8], cancel: &impl Fn() -> bool) -> Option<()> {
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
        let mut file = fs::File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        let len = usize::try_from(meta.len()).ok()?;
        if !meta.is_file() || len >= size {
            return None;
        }
        let mut start = [0u8; 12];
        read(&mut file, &mut start, cancel)?;
        let magic = &start[..8];
        let (head, payload) = if magic == INDEXED || magic == CONTENT {
            let head = number(&mut &start[8..])?.checked_add(32)?;
            (head, Some(len.checked_sub(head)?))
        } else if magic == MAGIC || magic == MANAGED {
            (len, None)
        } else {
            return None;
        };
        if head < start.len() + 32 {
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
            stamp: if magic == CONTENT {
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

    pub(super) fn lookup(
        self,
        list: &Path,
        size: usize,
        query: Option<&str>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Lookup> {
        let expected = match self.stamp {
            Stamp::Generation(value) => {
                return verify_generation(list, size, value, || self.decode(size, query, cancel))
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
            .then(|| self.decode(size, query, cancel))
            .flatten();
        let result = if let Some(hit) = hit {
            Lookup::Cached(hit)
        } else {
            if cancel() {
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

    fn decode(mut self, size: usize, q: Option<&str>, cancel: &impl Fn() -> bool) -> Option<Hit> {
        let (mut hit, blocks, offset) = self.parse(size, q, cancel)?;
        read_frames(&mut self.file, &blocks, offset, &mut hit, cancel)?;
        (!cancel()).then_some(hit)
    }

    fn parse(
        &self,
        size: usize,
        q: Option<&str>,
        cancel: &impl Fn() -> bool,
    ) -> Option<(Hit, Vec<Frame>, usize)> {
        let size = size - self.prefix.len();
        let mut src = &self.bytes[self.prefix.end..self.bytes.len() - 32];
        let flags = take(&mut src, 1)?[0];
        if flags & !(NESTED | LOGICAL_ROWS) != 0 {
            return None;
        }
        let omitted = if flags & LOGICAL_ROWS != 0 {
            if self.payload.is_none() || !self.prefix.is_empty() {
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
        let projected = ascii.is_some() || jp.is_some();
        let mut hit = Hit {
            text: String::with_capacity(if projected { 0 } else { decoded_size }),
            ranges: Vec::new(),
            projected_total: None,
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
            let front = match take(&mut src, 1)? {
                [0] => false,
                [1] => true,
                _ => return None,
            };
            let mut masks = if let Some(q) = ascii {
                let bits = unpack(&mut src)?;
                Bitmap::decode(&bits, count)?.masks(q).collect::<Vec<_>>()
            } else {
                codec::skip(&mut src)?;
                vec![u64::MAX; count.div_ceil(64)]
            };
            if self.payload.is_some() {
                match take(&mut src, 1)? {
                    [0] => {
                        if jp.is_some() {
                            masks.fill(0);
                        }
                    }
                    [1] => {
                        let summary: &[u8; SUMMARY_BYTES] =
                            take(&mut src, SUMMARY_BYTES)?.try_into().ok()?;
                        if let Some(q) = &jp {
                            if q.possible(summary) {
                                masks = q.masks(&unpack(&mut src)?, count.div_ceil(64))?;
                            } else {
                                codec::skip(&mut src)?;
                                masks.fill(0);
                            }
                        } else {
                            codec::skip(&mut src)?;
                        }
                    }
                    _ => return None,
                }
            }
            let needed = masks.iter().any(|&word| word != 0);
            let block = Block {
                count,
                len,
                front,
                masks,
            };
            if let Some(payload) = self.payload {
                let packed = number(&mut src)?;
                if !(12..=CHUNK + 12).contains(&packed) || offset + packed > payload {
                    return None;
                }
                let digest = take(&mut src, 32)?;
                if needed {
                    blocks.push(Frame {
                        raw_start: raw - len,
                        block,
                        range: offset..offset + packed,
                        digest: digest.try_into().ok()?,
                        index: begin..directory_end - src.len(),
                    });
                }
                offset += packed;
            } else if needed {
                block.append(&mut hit, &unpack(&mut src)?)?;
            } else {
                codec::skip(&mut src)?;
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
        let mut data = vec![0; self.payload?];
        if self.prefix.is_empty()
            || self.bytes[self.prefix.clone()] != *original.get(..self.prefix.len())?
            || self.bytes[self.prefix.end] != 0
        {
            return None;
        }
        let (_, blocks, _) = self.parse(original.len(), None, cancel)?;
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
                    len: frame.block.len,
                    count: frame.block.count,
                    index: frame.index,
                    packed: frame.range,
                });
            }
        }
        Some(Reuse {
            index: self.bytes,
            data,
            spans,
        })
    }
}

struct Block {
    count: usize,
    len: usize,
    front: bool,
    masks: Vec<u64>,
}

impl Block {
    fn append(&self, hit: &mut Hit, raw: &[u8]) -> Option<()> {
        let mut len = 0;
        paths::decode(raw, self.count, self.front, |i, path| {
            len += path.len() + 1;
            if len > self.len {
                return None;
            }
            self.select(hit, i, path)
        })?;
        (len == self.len).then_some(())
    }

    fn select(&self, hit: &mut Hit, i: usize, path: &[u8]) -> Option<()> {
        if self.masks[i / 64] & (1 << (i % 64)) != 0 {
            let path = std::str::from_utf8(path).ok()?;
            if !paths::safe_relative(path) {
                return None;
            }
            let begin = hit.text.len();
            hit.text.push_str(path);
            hit.ranges.push(begin as u32..hit.text.len() as u32);
        }
        Some(())
    }
}

struct Frame {
    raw_start: usize,
    index: Range<usize>,
    block: Block,
    range: Range<usize>,
    digest: [u8; 32],
}

// Keep dense projections sequential. For sparse projections coalesce small
// intervening gaps (one 4 KiB page) and seek past larger ones.
fn read_frames(
    file: &mut fs::File,
    mut frames: &[Frame],
    payload: usize,
    hit: &mut Hit,
    cancel: &impl Fn() -> bool,
) -> Option<()> {
    let needed: usize = frames.iter().map(|f| f.range.len()).sum();
    let dense = needed * 4 >= payload * 3;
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
            if !dense && next.range.start - end > 4096 {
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
        for frame in &frames[..count] {
            let mut data = &buf[frame.range.start - start..frame.range.end - start];
            if checksum(data, cancel)? != frame.digest {
                return None;
            }
            let raw = unpack(&mut data)?;
            if !data.is_empty() {
                return None;
            }
            frame.block.append(hit, &raw)?;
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
                (
                    MANAGED,
                    "#@FlistWalker AutoUpdate=false\n#@FlistWalker UpdateInterval=6h\n",
                ),
            ] {
                let text = format!("{header}{body}");
                fs::write(&list, &text).unwrap();
                let (path, key) = slot(&list).unwrap();
                let mut bytes = magic.to_vec();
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
                bytes.extend(version);
                if magic == MANAGED {
                    put(&mut bytes, header.len());
                    bytes.extend(header.as_bytes());
                }
                bytes.push(0);
                for chunk in rows.chunks(BLOCK) {
                    let mut map = Bitmap::new(chunk.len());
                    for (i, s) in chunk.iter().enumerate() {
                        map.add(i, s.as_bytes());
                    }
                    let (front, packed) =
                        paths::encode(&chunk.iter().map(String::as_str).collect::<Vec<_>>());
                    put(&mut bytes, chunk.len());
                    put(&mut bytes, chunk.iter().map(|s| s.len() + 1).sum());
                    bytes.push(front.into());
                    bytes.extend(pack(&map.encode()));
                    bytes.extend(packed);
                }
                bytes.extend(Sha256::digest(&bytes));
                prepare_store(&path).unwrap();
                store_image(&path, &bytes, &|| false).unwrap();
                SOURCE_READS.set(0);
                let Some(PolicyHint::VerifiedHeader(saved)) =
                    policy_hint(&list, text.len(), &|| false)
                else {
                    panic!("missing verified legacy header");
                };
                assert_eq!(saved, header.as_bytes());
                let hit = load(&list, &root, Some("資料"), &|| false)
                    .unwrap()
                    .unwrap();
                assert_eq!(hit.projected_total, None);
                assert!(hit.paths(&root).eq(rows.iter().map(|r| root.join(r))));
                let hit = load(&list, &root, Some("xyz"), &|| false).unwrap().unwrap();
                assert_eq!(hit.projected_total, Some(rows.len()));
                assert_eq!(hit.paths(&root).count(), 0);
                assert_eq!(SOURCE_READS.get(), 0);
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

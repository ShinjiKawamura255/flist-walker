//! Build FWLIST06/07 in memory. No filesystem access or publication here.
//! The caller supplies the verified source version before finalizing the image.
use super::{
    block_limit, checksum,
    codec::{pack, put},
    paths, Reuse, Stamp, BLOCK_BYTES, CHUNK, CONTENT, INDEXED, MAX_ROWS,
};
#[cfg(test)]
use super::{BUILDS, REUSED};
use crate::{
    japanese_bitmap::JapaneseBitmap,
    path_bitmap::{Bitmap, BLOCK},
};
use sha2::{Digest, Sha256};
use std::path::Path;

pub(super) struct Image {
    bytes: Vec<u8>,
    frames: Vec<u8>,
    stamp: usize,
}

pub(super) fn build(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Option<Image> {
    #[cfg(test)]
    BUILDS.set(BUILDS.get() + 1);
    let prefix = crate::indexer::auto::cache_prefix(text)?;
    if prefix > 4096 {
        return None;
    }
    // FWLIST06/07: header + block directory + directory digest, then independently
    // hashed path frames in FileList order. No absolute seek offsets on disk.
    let mut bytes = INDEXED.to_vec();
    put(&mut bytes, 0);
    let mut frames = Vec::new();
    put(&mut bytes, text.len());
    bytes.extend(key);
    let stamp = bytes.len();
    bytes.extend([0; 32]);
    // The writer deduplicates entries, but an embedded newline in a Unix
    // filename could still produce duplicate logical lines.
    // A completed full enumeration has already checked uniqueness per directory.
    // Manual creation and peer imports still validate all rows.
    let mut seen = reuse.is_none().then(|| {
        let estimate = (text.len() - prefix) / crate::indexer::FILELIST_ESTIMATED_ROW_BYTES;
        std::collections::HashSet::with_capacity(
            estimate.min(crate::indexer::FILELIST_RESERVE_ROWS),
        )
    });
    let mut reuse = reuse.unwrap_or_default();
    let mut count = 0;
    put(&mut bytes, prefix);
    if prefix > 0 {
        bytes.extend(&text[..prefix]);
    }
    let nested_flag = bytes.len();
    bytes.push(0);
    let mut rest = &text[prefix..];
    let mut rows = Vec::with_capacity(BLOCK);
    let mut remaining = block_limit(rest.len());
    while !rest.is_empty() {
        if cancel() {
            return None;
        }
        if remaining == 0 {
            // Repeated tiny edits can fragment blocks. Compact via a full build.
            return if seen.is_none() {
                build(list, key, text, cancel, None)
            } else {
                None
            };
        }
        remaining -= 1;
        let pos = text.len() - prefix - rest.len();
        let next = reuse
            .spans
            .front()
            .map_or(rest.len(), |s| s.start.saturating_sub(pos));
        if next == 0 {
            let span = reuse.spans.pop_front()?;
            if span.start != pos {
                return None;
            }
            bytes.extend_from_slice(&reuse.index[span.index]);
            frames.extend_from_slice(&reuse.data[span.packed]);
            count += span.count;
            if count > MAX_ROWS || bytes.len() + 32 + frames.len() >= text.len() {
                return None;
            }
            rest = rest.get(span.len..)?;
            #[cfg(test)]
            REUSED.set(REUSED.get() + 1);
            continue;
        }
        rows.clear();
        let mut len = 0;
        while !rest.is_empty() && rows.len() < BLOCK && len < next {
            let end = rest[..rest.len().min(4097)]
                .iter()
                .position(|&b| b == b'\n')?;
            if len + end + 1 > BLOCK_BYTES {
                break;
            }
            let line = std::str::from_utf8(&rest[..end]).ok()?;
            count += 1;
            if !paths::plain(line)
                || seen.as_mut().is_some_and(|set| !set.insert(line))
                || count > MAX_ROWS
            {
                return None;
            }
            if matches!(
                line.rsplit(std::path::MAIN_SEPARATOR).next(),
                Some("FileList.txt" | "filelist.txt")
            ) && list.file_name()? != line
            {
                bytes[nested_flag] = 1;
            }
            rows.push(line);
            len += end + 1;
            rest = &rest[end + 1..];
        }
        let mut bits = Bitmap::new(rows.len());
        let mut japanese = None;
        for (i, line) in rows.iter().enumerate() {
            bits.add(i, line.as_bytes());
            if !line.is_ascii() {
                japanese
                    .get_or_insert_with(|| JapaneseBitmap::new(rows.len()))
                    .add(i, line);
            }
        }
        put(&mut bytes, rows.len());
        put(&mut bytes, len);
        let (front, packed) = paths::encode(&rows);
        bytes.push(front.into());
        bytes.extend(pack(&bits.encode()));
        if let Some(map) = japanese.filter(|m| m.summary.iter().any(|&b| b != 0)) {
            bytes.push(1);
            bytes.extend(map.summary);
            bytes.extend(pack(&map.planes));
        } else {
            bytes.push(0);
        }
        put(&mut bytes, packed.len());
        bytes.extend(Sha256::digest(&packed));
        frames.extend(packed);
        if bytes.len() + 32 + frames.len() >= text.len() {
            return None;
        }
    }
    Some(Image {
        bytes,
        frames,
        stamp,
    })
}

impl Image {
    pub(super) fn finish(self, source: Stamp, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
        let Image {
            mut bytes,
            frames,
            stamp,
        } = self;
        let (magic, version) = match source {
            Stamp::Generation(value) => (INDEXED, value),
            Stamp::Content(value) => (CONTENT, value),
        };
        bytes[..8].copy_from_slice(magic);
        bytes[stamp..stamp + 32].copy_from_slice(&version);
        let index_len = u32::try_from(bytes.len()).ok()?;
        bytes[8..12].copy_from_slice(&index_len.to_le_bytes());
        bytes.extend(checksum(&bytes, cancel)?);
        bytes.reserve_exact(frames.len());
        for chunk in frames.chunks(CHUNK) {
            if cancel() {
                return None;
            }
            bytes.extend_from_slice(chunk);
        }
        Some(bytes)
    }
}

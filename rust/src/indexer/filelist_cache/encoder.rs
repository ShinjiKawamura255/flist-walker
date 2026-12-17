//! Build FWLIST08/09 in memory. No filesystem access or publication here.
//! The caller supplies the verified source version before finalizing the image.
use super::{
    block_limit, checksum,
    codec::{pack, put},
    paths, shared, CacheSkip, Reuse, Stamp, BLOCK_BYTES, CHUNK, CONTENT, INDEXED, LOGICAL_ROWS,
    MAX_ASCII, MAX_DIRECTORY, MAX_JAPANESE, MAX_PATHS, MAX_ROWS, NESTED, SECTION_HEADER,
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
    ascii: Vec<u8>,
    japanese: Vec<u8>,
}

// Use the same logical rows as stream_text, then admit only paths that
// resolve to one unambiguous relative spelling without filesystem probes.
fn manual_entry(raw: &str, number: usize) -> Result<Option<&str>, CacheSkip> {
    use crate::indexer::filelist_reader::{entry_line, strip_wrapping_quotes};
    let raw = if number == 1 {
        raw.strip_prefix('\u{feff}').unwrap_or(raw)
    } else {
        raw
    };
    let Some(entry) = entry_line(raw) else {
        if raw.contains('\0') {
            return Err(CacheSkip::UnsupportedRow(number));
        }
        return Ok(None);
    };
    let path = strip_wrapping_quotes(entry);
    if !paths::safe_relative(path) {
        return Err(CacheSkip::UnsupportedRow(number));
    }
    Ok(Some(path))
}

pub(super) fn build(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Result<Image, CacheSkip> {
    use CacheSkip::{CacheLimit, UnsupportedRows};
    #[cfg(test)]
    BUILDS.set(BUILDS.get() + 1);
    let prefix = crate::indexer::auto::cache_prefix(text).ok_or(UnsupportedRows)?;
    if prefix > 4096 {
        return Err(UnsupportedRows);
    }
    // FWLIST08/09: header + block directory + directory digest, then independently
    // hashed path frames in FileList order. No absolute seek offsets on disk.
    let mut bytes = INDEXED.to_vec();
    put(&mut bytes, 0);
    let mut frames = Vec::new();
    put(&mut bytes, text.len());
    bytes.extend(key);
    let stamp = bytes.len();
    bytes.extend([0; 32 + SECTION_HEADER]);
    let mut ascii = Vec::new();
    let mut jp = Vec::new();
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
    let header_lines = text[..prefix].iter().filter(|&&b| b == b'\n').count();
    put(&mut bytes, prefix);
    if prefix > 0 {
        bytes.extend(&text[..prefix]);
    }
    let flags = bytes.len();
    let mut omitted = 0;
    bytes.push(0);
    let mut rest = &text[prefix..];
    let mut rows = Vec::with_capacity(BLOCK);
    let mut remaining = block_limit(rest.len());
    while !rest.is_empty() {
        if cancel() {
            return Err(CacheSkip::Canceled);
        }
        if remaining == 0 {
            // Repeated tiny edits can fragment blocks. Compact via a full build.
            return if seen.is_none() {
                build(list, key, text, cancel, None)
            } else {
                Err(UnsupportedRows)
            };
        }
        remaining -= 1;
        let pos = text.len() - prefix - rest.len();
        let next = reuse
            .spans
            .front()
            .map_or(rest.len(), |s| s.start.saturating_sub(pos));
        if next == 0 {
            let span = reuse.spans.pop_front().ok_or(UnsupportedRows)?;
            if span.start != pos {
                return Err(UnsupportedRows);
            }
            bytes.extend_from_slice(&reuse.index[span.index]);
            frames.extend_from_slice(&reuse.data[span.packed]);
            ascii.extend_from_slice(&reuse.ascii[span.ascii]);
            jp.extend_from_slice(&reuse.japanese[span.japanese]);
            count += span.count;
            if count > MAX_ROWS {
                return Err(CacheSkip::TooManyRows);
            }
            rest = rest.get(span.len..).ok_or(UnsupportedRows)?;
            #[cfg(test)]
            REUSED.set(REUSED.get() + 1);
            continue;
        }
        rows.clear();
        let mut consumed = 0;
        let mut len = 0;
        while !rest.is_empty() && rows.len() < BLOCK && consumed < next {
            let line_no = header_lines + count + 1;
            let end = rest[..rest.len().min(4097)]
                .iter()
                .position(|&b| b == b'\n')
                .ok_or(CacheSkip::UnsupportedRow(line_no))?;
            if consumed + end + 1 > BLOCK_BYTES {
                break;
            }
            let raw = std::str::from_utf8(&rest[..end])
                .map_err(|_| CacheSkip::UnsupportedRow(line_no))?;
            count += 1;
            if count > MAX_ROWS {
                return Err(CacheSkip::TooManyRows);
            }
            consumed += end + 1;
            rest = &rest[end + 1..];
            let line = if prefix == 0 && seen.is_some() {
                let Some(path) = manual_entry(raw, line_no)? else {
                    omitted += end + 1;
                    continue;
                };
                omitted += end - path.len();
                path
            } else if paths::plain(raw) {
                raw
            } else if raw.starts_with('"') && raw.ends_with('"') && raw.len() > 2 {
                // A quoted managed row changes decoded offsets. LOGICAL_ROWS
                // below prevents reuse of raw spans on the next update.
                let path = &raw[1..raw.len() - 1];
                if !paths::relative(path, true) {
                    return Err(CacheSkip::UnsupportedRow(line_no));
                }
                omitted += 2;
                path
            } else {
                return Err(CacheSkip::UnsupportedRow(line_no));
            };
            if seen
                .as_mut()
                .is_some_and(|set| !set.insert(shared::local_spelling(line)))
            {
                return Err(CacheSkip::DuplicateRow(line_no));
            }
            if matches!(
                line.rsplit(['/', '\\']).next(),
                Some("FileList.txt" | "filelist.txt")
            ) && list.file_name().ok_or(UnsupportedRows)? != line
            {
                bytes[flags] |= NESTED;
            }
            rows.push(line);
            len += line.len() + 1;
        }
        if rows.is_empty() {
            continue;
        }
        put(&mut bytes, rows.len());
        put(&mut bytes, len);
        let (front, packed) = paths::encode(&rows);
        bytes.push(front.into());
        let (map, japanese) = heatmaps(&rows);
        put(&mut bytes, map.len());
        ascii.extend(map);
        put(&mut bytes, japanese.len());
        jp.extend(japanese);
        put(&mut bytes, packed.len());
        bytes.extend(Sha256::digest(&packed));
        frames.extend(packed);
    }
    if omitted != 0 {
        // Keep the original stamp and source length. Only the decoded path
        // frames are shorter. The directory checksum covers this trailer.
        bytes[flags] |= LOGICAL_ROWS;
        put(&mut bytes, omitted);
    }
    if bytes.len() + 32 > MAX_DIRECTORY
        || frames.len() > MAX_PATHS
        || ascii.len() > MAX_ASCII
        || jp.len() > MAX_JAPANESE
    {
        return Err(CacheLimit);
    }
    Ok(Image {
        ascii,
        japanese: jp,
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
            ascii,
            japanese,
        } = self;
        let (magic, version) = match source {
            Stamp::Generation(value) => (INDEXED, value),
            Stamp::Content(value) => (CONTENT, value),
        };
        bytes[..8].copy_from_slice(magic);
        bytes[stamp..stamp + 32].copy_from_slice(&version);
        // Cover the section lengths and hashes with the directory checksum.
        // The path frames still carry per-block hashes for sparse reads.
        let mut sections = Vec::with_capacity(SECTION_HEADER);
        put(&mut sections, frames.len());
        for map in [&ascii, &japanese] {
            put(&mut sections, map.len());
            sections.extend(checksum(map, cancel)?);
        }
        bytes[stamp + 32..stamp + 32 + SECTION_HEADER].copy_from_slice(&sections);
        let index_len = u32::try_from(bytes.len()).ok()?;
        bytes[8..12].copy_from_slice(&index_len.to_le_bytes());
        bytes.extend(checksum(&bytes, cancel)?);
        bytes.reserve_exact(frames.len() + ascii.len() + japanese.len());
        for chunk in frames
            .chunks(CHUNK)
            .chain(ascii.chunks(CHUNK))
            .chain(japanese.chunks(CHUNK))
        {
            if cancel() {
                return None;
            }
            bytes.extend_from_slice(chunk);
        }
        Some(bytes)
    }
}

pub(super) fn heatmaps(rows: &[&str]) -> (Vec<u8>, Vec<u8>) {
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
    let mut jp = Vec::new();
    if let Some(map) = japanese.filter(|m| m.summary.iter().any(|&b| b != 0)) {
        jp.extend(map.summary);
        jp.extend(pack(&map.planes));
    }
    (pack(&bits.encode()), jp)
}

//! Build FWLIST06/07 in memory. No filesystem access or publication here.
//! The caller supplies the verified source version before finalizing the image.
use super::{
    block_limit, checksum,
    codec::{pack, put},
    paths, CacheSkip, Reuse, Stamp, BLOCK_BYTES, CHUNK, CONTENT, INDEXED, LOGICAL_ROWS, MAX_ROWS,
    NESTED,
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
) -> Result<Image, CacheSkip> {
    match encode(list, key, text, cancel, reuse, false) {
        // Retry only on overflow, after dropping the first image and its row set.
        // Rebuild reused blocks too, without walking the filesystem again.
        Err(CacheSkip::NotSmaller) if !cancel() => encode(list, key, text, cancel, None, true),
        result => result,
    }
}

// A bit may admit an extra candidate, never exclude a possible match. On
// overflow keep per-block presence in the same FWLIST06/07 plane layout.
fn pack_planes(mut planes: Vec<u8>, rows: usize, compact: bool) -> Vec<u8> {
    if compact {
        for plane in planes.chunks_exact_mut(rows.div_ceil(64) * 8) {
            if plane.iter().any(|b| *b != 0) {
                plane.fill(0xff);
            }
        }
    }
    pack(&planes)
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

fn encode(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
    compact: bool,
) -> Result<Image, CacheSkip> {
    use CacheSkip::{NotSmaller, UnsupportedRows};
    #[cfg(test)]
    BUILDS.set(BUILDS.get() + 1);
    let prefix = crate::indexer::auto::cache_prefix(text).ok_or(UnsupportedRows)?;
    if prefix > 4096 {
        return Err(UnsupportedRows);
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
                encode(list, key, text, cancel, None, compact)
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
            count += span.count;
            if count > MAX_ROWS {
                return Err(CacheSkip::TooManyRows);
            }
            if bytes.len() + 32 + frames.len() >= text.len() {
                return Err(NotSmaller);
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
            } else {
                return Err(CacheSkip::UnsupportedRow(line_no));
            };
            if seen.as_mut().is_some_and(|set| !set.insert(line)) {
                return Err(CacheSkip::DuplicateRow(line_no));
            }
            if matches!(
                line.rsplit(std::path::MAIN_SEPARATOR).next(),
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
        bytes.extend(pack_planes(bits.encode(), rows.len(), compact));
        if let Some(map) = japanese.filter(|m| m.summary.iter().any(|&b| b != 0)) {
            bytes.push(1);
            bytes.extend(map.summary);
            bytes.extend(pack_planes(map.planes, rows.len(), compact));
        } else {
            bytes.push(0);
        }
        put(&mut bytes, packed.len());
        bytes.extend(Sha256::digest(&packed));
        frames.extend(packed);
        if bytes.len() + 32 + frames.len() >= text.len() {
            return Err(NotSmaller);
        }
    }
    if omitted != 0 {
        // Keep the original stamp and source length. Only the decoded path
        // frames are shorter. The directory checksum covers this trailer.
        bytes[flags] |= LOGICAL_ROWS;
        put(&mut bytes, omitted);
        if bytes.len() + 32 + frames.len() >= text.len() {
            return Err(NotSmaller);
        }
    }
    Ok(Image {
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

//! Assemble independent compressed sections before binding the source version.
//! The caller supplies the verified source version before finalizing the image.
use super::{
    block_limit, checksum,
    codec::{pack, put},
    parallel, paths, shared, CacheSkip, KindPacking, Reuse, Stamp, BLOCK_BYTES, CONTENT, INDEXED,
    KINDS, LOGICAL_ROWS, MAX_ASCII, MAX_DIRECTORY, MAX_JAPANESE, MAX_PATHS, MAX_ROWS, NESTED,
    SECTION_HEADER,
};
#[cfg(test)]
use super::{BUILDS, REUSED};
use crate::{
    japanese_bitmap::JapaneseBitmap,
    path_bitmap::{Bitmap, BLOCK},
};
use sha2::{Digest, Sha256};
use std::path::Path;

use super::spool::Spool;
use std::io::{self, Write};

#[derive(Debug, Default)]
pub(in crate::indexer) struct Image {
    bytes: Vec<u8>,
    // A private accelerator may skip comments or noncanonical quoting.
    // A standalone cache must reproduce the complete checksummed source.
    pub(super) requires_source: bool,
    pub(super) frames: Spool,
    stamp: usize,
    pub(super) ascii: Spool,
    pub(super) japanese: Spool,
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

#[cfg(test)]
pub(super) fn build(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> Result<Image, CacheSkip> {
    build_with_kinds(list, key, text, cancel, reuse, &[])
}

pub(super) fn build_with_kinds(
    list: &Path,
    key: [u8; 32],
    text: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
    kinds: &[u8],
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

    put(&mut bytes, text.len());
    bytes.extend(key);
    let stamp = bytes.len();
    bytes.extend([0; 32 + SECTION_HEADER]);
    let mut image = Image {
        bytes,
        stamp,
        requires_source: !shared::valid_prefix(&text[..prefix]),
        ..Default::default()
    };
    let mut canonical = String::new();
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
    put(&mut image.bytes, prefix);
    if prefix > 0 {
        image.bytes.extend(&text[..prefix]);
    }
    let flags = image.bytes.len();
    let mut omitted = 0;
    image.bytes.push(0);
    let mut rest = &text[prefix..];
    let mut batch = Vec::with_capacity(parallel::BATCH);
    let mut remaining = block_limit(rest.len());
    while !rest.is_empty() {
        if cancel() {
            return Err(CacheSkip::Canceled);
        }
        if remaining == 0 {
            // Repeated tiny edits can fragment blocks. Compact via a full build.
            return if seen.is_none() {
                build_with_kinds(list, key, text, cancel, None, kinds)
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
            image.flush_blocks(&mut batch, cancel)?;
            let span = reuse.spans.pop_front().ok_or(UnsupportedRows)?;
            if span.start != pos {
                return Err(UnsupportedRows);
            }
            // Reuse compressed paths even when a same-name entry changed kind.
            // Rebind the small hint suffix and its checksum to the new row order.
            let packed = &reuse.data[span.packed];
            let end = packed
                .len()
                .checked_sub(span.packing.len(span.count))
                .ok_or(UnsupportedRows)?;
            let mut frame = packed[..end].to_vec();
            let hints = kinds.get(count..count + span.count).unwrap_or_default();
            let packing = pack_kinds(&mut frame, hints)?;
            let start = image.bytes.len();
            image
                .bytes
                .extend_from_slice(&reuse.index[span.index][..17]);
            image.bytes[start + 8] = (image.bytes[start + 8] & 1) | packing as u8;
            put(&mut image.bytes, frame.len());
            image.bytes.extend(Sha256::digest(&frame));
            image
                .frames
                .append(&frame)
                .map_err(|_| CacheSkip::Storage)?;
            image
                .ascii
                .append(&reuse.ascii[span.ascii])
                .map_err(|_| CacheSkip::Storage)?;
            image
                .japanese
                .append(&reuse.japanese[span.japanese])
                .map_err(|_| CacheSkip::Storage)?;
            count += span.count;
            if count > MAX_ROWS {
                return Err(CacheSkip::TooManyRows);
            }
            rest = rest.get(span.len..).ok_or(UnsupportedRows)?;
            #[cfg(test)]
            REUSED.set(REUSED.get() + 1);
            continue;
        }
        let mut rows = Vec::with_capacity(BLOCK);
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
                    image.requires_source = true;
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
            if !image.requires_source {
                if paths::drive_path(line) {
                    image.requires_source = true;
                } else if line.len() != raw.len() || raw.starts_with(['\'', '"', '\u{feff}']) {
                    canonical.clear();
                    crate::indexer::filelist_writer::append_path(&mut canonical, "", line);
                    image.requires_source = canonical != raw;
                }
            }
            if seen
                .as_mut()
                .is_some_and(|set| !set.insert(shared::local_spelling(line)))
            {
                return Err(CacheSkip::DuplicateRow(line_no));
            }
            if matches!(
                line.rsplit(['/', '\\']).next(),
                Some("FileList.txt" | "filelist.txt" | shared::CACHE)
            ) && list.file_name().ok_or(UnsupportedRows)? != line
            {
                image.bytes[flags] |= NESTED;
            }
            rows.push(line);
            len += line.len() + 1;
        }
        if rows.is_empty() {
            continue;
        }
        let hints = kinds.get(count - rows.len()..count).unwrap_or_default();
        batch.push(Input { rows, len, hints });
        if batch.len() == parallel::BATCH {
            image.flush_blocks(&mut batch, cancel)?;
        }
    }
    image.flush_blocks(&mut batch, cancel)?;
    if omitted != 0 {
        // Keep the original stamp and source length. Only the decoded path
        // frames are shorter. The directory checksum covers this trailer.
        image.bytes[flags] |= LOGICAL_ROWS;
        put(&mut image.bytes, omitted);
    }
    if !kinds.is_empty() {
        if kinds.len() != count {
            return Err(UnsupportedRows);
        }
        image.bytes[flags] |= KINDS;
        image
            .bytes
            .extend(checksum(kinds, cancel).ok_or(CacheSkip::Canceled)?);
    }
    if image.bytes.len() + 32 > MAX_DIRECTORY
        || image.frames.len() > MAX_PATHS
        || image.ascii.len() > MAX_ASCII
        || image.japanese.len() > MAX_JAPANESE
    {
        return Err(CacheLimit);
    }
    Ok(image)
}

struct Input<'a> {
    rows: Vec<&'a str>,
    len: usize,
    hints: &'a [u8],
}

struct Packed {
    record: Vec<u8>,
    paths: Vec<u8>,
    ascii: Vec<u8>,
    japanese: Vec<u8>,
}

fn encode_block(input: &Input<'_>) -> Result<Packed, CacheSkip> {
    let mut record = Vec::with_capacity(53);
    put(&mut record, input.rows.len());
    put(&mut record, input.len);
    let (front, mut paths) = paths::encode(&input.rows);
    let packing = pack_kinds(&mut paths, input.hints)?;
    record.push(u8::from(front) | packing as u8);
    let (ascii, japanese) = heatmaps(&input.rows);
    put(&mut record, ascii.len());
    put(&mut record, japanese.len());
    put(&mut record, paths.len());
    record.extend(Sha256::digest(&paths));
    Ok(Packed {
        record,
        paths,
        ascii,
        japanese,
    })
}

impl Image {
    fn flush_blocks(
        &mut self,
        batch: &mut Vec<Input<'_>>,
        cancel: &impl Fn() -> bool,
    ) -> Result<(), CacheSkip> {
        if batch.is_empty() {
            return Ok(());
        }
        if cancel() {
            return Err(CacheSkip::Canceled);
        }
        for block in parallel::ordered(batch, encode_block) {
            if cancel() {
                return Err(CacheSkip::Canceled);
            }
            self.append_block(block?)?;
        }
        batch.clear();
        Ok(())
    }

    fn append_block(&mut self, block: Packed) -> Result<(), CacheSkip> {
        if self.frames.len() + block.paths.len() > MAX_PATHS
            || self.ascii.len() + block.ascii.len() > MAX_ASCII
            || self.japanese.len() + block.japanese.len() > MAX_JAPANESE
        {
            return Err(CacheSkip::CacheLimit);
        }
        self.ascii
            .append(&block.ascii)
            .and_then(|_| self.japanese.append(&block.japanese))
            .and_then(|_| self.frames.append(&block.paths))
            .map_err(|_| CacheSkip::Storage)?;
        self.bytes.extend(block.record);
        Ok(())
    }

    pub(super) fn header(
        &self,
        key: [u8; 32],
        source: Stamp,
        cancel: &impl Fn() -> bool,
    ) -> Option<Vec<u8>> {
        let mut bytes = self.bytes.clone();
        let stamp = self.stamp;
        let (magic, version) = match source {
            Stamp::Generation(value) => (INDEXED, value),
            Stamp::Content(value) => (CONTENT, value),
        };
        bytes[..8].copy_from_slice(magic);
        bytes[16..48].copy_from_slice(&key);
        bytes[stamp..stamp + 32].copy_from_slice(&version);
        let mut sections = Vec::with_capacity(SECTION_HEADER);
        put(&mut sections, self.frames.len());
        for map in [&self.ascii, &self.japanese] {
            put(&mut sections, map.len());
            sections.extend(map.digest());
        }
        bytes[stamp + 32..stamp + 32 + SECTION_HEADER].copy_from_slice(&sections);
        let index_len = u32::try_from(bytes.len()).ok()?;
        bytes[8..12].copy_from_slice(&index_len.to_le_bytes());
        bytes.extend(checksum(&bytes, cancel)?);
        Some(bytes)
    }

    pub(super) fn write(
        &self,
        out: &mut dyn Write,
        header: &[u8],
        cancel: &impl Fn() -> bool,
    ) -> io::Result<()> {
        out.write_all(header)?;
        self.frames.copy(out, cancel)?;
        self.ascii.copy(out, cancel)?;
        self.japanese.copy(out, cancel)
    }

    #[cfg(test)]
    pub(super) fn finish(self, source: Stamp, cancel: &impl Fn() -> bool) -> Option<Vec<u8>> {
        let header = self.header(self.bytes[16..48].try_into().ok()?, source, cancel)?;
        let mut out = Vec::new();
        self.write(&mut out, &header, cancel).ok()?;
        Some(out)
    }
}

pub(super) fn heatmaps(rows: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let (bits, japanese) = bitmap_inputs(rows);
    let mut jp = Vec::new();
    if let Some(map) = japanese {
        jp.extend(map.summary);
        jp.extend(pack(&map.planes));
    }
    (pack(&bits), jp)
}

pub(super) fn bitmap_inputs(rows: &[&str]) -> (Vec<u8>, Option<JapaneseBitmap>) {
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
    (
        bits.encode(),
        japanese.filter(|m| m.summary.iter().any(|&b| b != 0)),
    )
}

// The frame checksum covers both the path stream and its row-aligned hints.
fn pack_kinds(dst: &mut Vec<u8>, kinds: &[u8]) -> Result<KindPacking, CacheSkip> {
    let (packing, width) = match kinds.iter().max().copied() {
        None => return Ok(KindPacking::Absent),
        Some(0..=3) => (KindPacking::Legacy, 2),
        Some(4..=5) => (KindPacking::Targets, 4),
        _ => return Err(CacheSkip::UnsupportedRows),
    };
    dst.extend(kinds.chunks(8 / width).map(|row| {
        row.iter()
            .enumerate()
            .fold(0, |bits, (i, &k)| bits | (k << (width * i)))
    }));
    Ok(packing)
}

mod generated;
pub(in crate::indexer) use generated::{Generated, Generator};

//! Binary data frames share the JSON control stream's length prefix and sequence.
//! Little endian: magic, replace flag, request/tab/sequence (u64), count (u16),
//! then [byte length (u32), kind, known, path bytes] for each entry.
//! FWB3 inserts [length (u32), common bytes] after count; each row
//! carries only the suffix. This is byte concatenation without path joins.
use super::super::{ChildWriter, IndexEntry};
use super::{Entry, EntryPath, Event, Frame, NativePath, NativeUnit, MAX_ENTRIES, MAX_PATH_UNITS};
use crate::app::catalog_entry::{FrameText, PackedPath};
use std::io::Write;
use std::sync::Arc;

pub(super) const MAGIC: &[u8; 4] = b"FWB1";
pub(super) const UTF8_MAGIC: &[u8; 4] = b"FWB2";
pub(super) const PREFIX_MAGIC: &[u8; 4] = b"FWB3";
const MAX_DATA: usize = 1024 * 1024;
const HEADER: usize = MAGIC.len() + 1 + 3 * 8 + 2;
const RECORD: usize = 4 + 2;

impl<W: Write> ChildWriter<W> {
    pub(in super::super) fn write_binary_entries(
        &mut self,
        entries: Vec<IndexEntry>,
        mut replace: bool,
        allow_utf8: bool,
    ) -> Result<(), ()> {
        if entries.is_empty() && !replace {
            return Ok(());
        }
        // Windows paths normally already have a UTF-8 view. A non-Unicode
        // name or a long multibyte name keeps the entire batch on FWB1.
        let utf8 = allow_utf8
            && entries
                .iter()
                .all(|e| e.path.as_os_str().len() <= MAX_PATH_UNITS && e.path.to_str().is_some());
        let mut data = vec![0; HEADER];
        data[..MAGIC.len()].copy_from_slice(if utf8 { UTF8_MAGIC } else { MAGIC });
        let mut count = 0;
        for entry in entries {
            let path = if utf8 {
                EntryPath::Utf8(entry.path.into_os_string().into_string().map_err(|_| ())?)
            } else {
                EntryPath::Native(NativePath::from_path_buf(entry.path).map_err(|_| ())?)
            };
            let len = match &path {
                EntryPath::Native(native) => native.0.len() * size_of::<NativeUnit>(),
                EntryPath::Packed(_) => return Err(()),
                EntryPath::Utf8(text) => text.len(),
            };
            if count == MAX_ENTRIES || data.len() + RECORD + len > HEADER + MAX_DATA {
                self.write_binary_frame(&mut data, count, replace)?;
                replace = false;
                data.truncate(HEADER);
                count = 0;
            }
            data.extend_from_slice(&(len as u32).to_le_bytes());
            data.extend_from_slice(&[Entry::kind_code(entry.kind), u8::from(entry.kind_known)]);
            match path {
                EntryPath::Native(native) => {
                    #[cfg(unix)]
                    data.extend_from_slice(&native.0);
                    #[cfg(windows)]
                    data.extend(native.0.into_iter().flat_map(u16::to_le_bytes));
                }
                EntryPath::Packed(_) => return Err(()),
                EntryPath::Utf8(text) => data.extend_from_slice(text.as_bytes()),
            }
            count += 1;
        }
        self.write_binary_frame(&mut data, count, replace)
    }

    // Only the validated root cache can opt in. Preflight the whole batch
    // before writing so the ordinary binary path can still split or fall back.
    pub(in super::super) fn try_write_cached_prefix(
        &mut self,
        rows: &[IndexEntry],
        root: &std::path::Path,
    ) -> Result<bool, ()> {
        let prefix = root.as_os_str().as_encoded_bytes();
        if !(32..=MAX_ENTRIES).contains(&rows.len())
            || !(1..=MAX_PATH_UNITS).contains(&prefix.len())
            // A full frame also identifies the cache for parent assembly,
            // including drive and volume roots shorter than 16 bytes.
            || (prefix.len() < 16 && rows.len() != MAX_ENTRIES)
            || (cfg!(windows) && root.to_str().is_none())
        {
            return Ok(false);
        }
        let mut expanded = 0;
        for row in rows {
            let path = row.path.as_os_str().as_encoded_bytes();
            if path.len() > MAX_PATH_UNITS
                || !path.starts_with(prefix)
                || (cfg!(windows) && row.path.to_str().is_none())
            {
                return Ok(false);
            }
            expanded += RECORD + path.len();
            if expanded > MAX_DATA {
                return Ok(false);
            }
        }

        let saved = (rows.len() - 1) * prefix.len();
        let mut data = Vec::with_capacity(HEADER + 4 + expanded - saved);
        data.resize(HEADER, 0);
        data[..4].copy_from_slice(PREFIX_MAGIC);
        data.extend_from_slice(&(prefix.len() as u32).to_le_bytes());
        data.extend_from_slice(prefix);
        for row in rows {
            // Preserve the exact bytes, including any separators after root.
            let suffix = &row.path.as_os_str().as_encoded_bytes()[prefix.len()..];
            data.extend_from_slice(&(suffix.len() as u32).to_le_bytes());
            data.extend_from_slice(&[Entry::kind_code(row.kind), u8::from(row.kind_known)]);
            data.extend_from_slice(suffix);
        }
        self.write_binary_frame(&mut data, rows.len(), false)?;
        Ok(true)
    }

    // Skip both the per-row PathBuf allocation and the second root scan.
    // No bytes are published before the whole run passes the size guard.
    pub(in super::super) fn try_write_flat_cache(
        &mut self,
        root: &std::path::Path,
        cache: &crate::indexer::CachedFileList,
        utf8_entries: bool,
        canceled: &dyn Fn() -> bool,
    ) -> Result<bool, ()> {
        use crate::indexer::HierarchyEntry;
        let count = cache.row_count();
        if count < MAX_ENTRIES
            || count != self.prefix_rows
            || !root.is_absolute()
            || (cfg!(windows) && root.to_str().is_none())
        {
            return Ok(false);
        }
        let prefix = root.as_os_str().as_encoded_bytes();
        // Match Hit::paths, including an existing separator or a Windows
        // verbatim prefix. Fall back if a join changes the requested root.
        let joined = root.join("x");
        let Some(base) = joined.as_os_str().as_encoded_bytes().strip_suffix(b"x") else {
            return Ok(false);
        };
        let Some(separator) = base.strip_prefix(prefix) else {
            return Ok(false);
        };
        let Some(limit) = (MAX_DATA / MAX_ENTRIES - RECORD).checked_sub(base.len()) else {
            return Ok(false);
        };
        if !cache.fits_relative_limit(limit, canceled)? {
            return Ok(false);
        }
        let direct = count - count % MAX_ENTRIES;
        let mut data = vec![0; HEADER];
        data[..4].copy_from_slice(PREFIX_MAGIC);
        data.extend_from_slice(&(prefix.len() as u32).to_le_bytes());
        data.extend_from_slice(prefix);
        let header = data.len();
        let mut n = 0;
        for (relative, hint) in cache.relative_rows().take(direct) {
            if canceled() {
                return Err(());
            }
            data.extend_from_slice(&((separator.len() + relative.len()) as u32).to_le_bytes());
            data.extend_from_slice(&[hint.map_or(0, Entry::kind_code), 0]);
            data.extend_from_slice(separator);
            data.extend_from_slice(relative.as_bytes());
            n += 1;
            if n == MAX_ENTRIES {
                self.prefix_rows -= n;
                self.write_binary_frame(&mut data, n, false)?;
                data.truncate(header);
                n = 0;
            }
        }
        // Keep the ordinary encoding rules for the final partial frame.
        if direct < count {
            let mut remaining = Vec::with_capacity(count - direct);
            for (path, hint) in cache.rows_from(root, direct) {
                if canceled() {
                    return Err(());
                }
                remaining.push(IndexEntry::from_filelist(path, hint));
            }
            self.write_binary_batch(remaining, false, utf8_entries, root)?;
        }
        Ok(true)
    }

    fn write_binary_frame(
        &mut self,
        data: &mut [u8],
        count: usize,
        replace: bool,
    ) -> Result<(), ()> {
        let mut header = &mut data[MAGIC.len()..HEADER];
        for part in [
            &[u8::from(replace)][..],
            &self.request_id.to_le_bytes(),
            &self.tab_id.to_le_bytes(),
            &self.sequence.to_le_bytes(),
            &(count as u16).to_le_bytes(),
        ] {
            header.write_all(part).map_err(|_| ())?;
        }
        self.write_frame(data)
    }
}

fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N], String> {
    let (bytes, rest) = data.split_first_chunk().ok_or("short index data frame")?;
    *data = rest;
    Ok(*bytes)
}

fn flag(value: u8) -> Result<bool, String> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err("invalid index data flag".into()),
    }
}

fn take_record(data: &mut &[u8]) -> Result<(usize, u8, bool), String> {
    let [a, b, c, d, kind, known] = take::<RECORD>(data)?;
    Ok((
        u32::from_le_bytes([a, b, c, d]) as usize,
        kind,
        flag(known)?,
    ))
}

pub(super) enum Format {
    Native,
    Utf8,
    SharedRoot,
    // Same FWB3 bytes, but keep all paths in one immutable buffer.
    PackedRoot,
    // The same packed frame, with the short-lived copy of the root
    // shared until a bounded helper is ready to attach it to each path.
    DeferredRoot,
}

fn path_bytes(prefix: &[u8], suffix: &[u8]) -> Vec<u8> {
    if prefix.is_empty() {
        return suffix.to_vec();
    }
    let mut bytes = Vec::with_capacity(prefix.len() + suffix.len());
    bytes.extend_from_slice(prefix);
    bytes.extend_from_slice(suffix);
    bytes
}

// A complete FWB3 frame owns its bytes and boundaries until admission.
// A nonzero prefix_len means one root followed by the validated suffixes.
// Otherwise the decoder already expanded the paths. Offsets are always
// relative to this block, admission always charges the expanded lengths.
pub(in super::super) struct Packed {
    block: FrameText,
    prefix_len: usize,
    spans: Vec<(u32, u8, bool)>,
}

impl Packed {
    #[cfg(test)]
    pub(in super::super) fn has_deferred_root(&self) -> bool {
        self.prefix_len != 0
    }

    pub(super) fn len(&self) -> usize {
        self.spans.len()
    }

    fn expanded_len(&self) -> usize {
        self.block.len() + (self.len() - 1) * self.prefix_len
    }

    // None requires ordinary publication. For an admitted frame retain the
    // same short, homogeneous run policy as Entry::short_cache_frame.
    pub(super) fn admission(&self) -> Option<bool> {
        let hinted = self.spans.first()?.1 != 0;
        let mut short = self.expanded_len() <= MAX_ENTRIES * super::SHORT_PATH_MEAN_LIMIT;
        let mut start = self.prefix_len as u32;
        for &(end, kind, known) in &self.spans {
            if !Entry::eligible(kind, known, self.prefix_len + (end - start) as usize) {
                return None;
            }
            short &= (kind != 0) == hinted;
            start = end;
        }
        Some(short)
    }

    fn expand(&mut self) {
        if self.prefix_len == 0 {
            return;
        }
        // The decoder checked each boundary, including multibyte suffixes.
        // Replay uses the same expansion if the assembly has since closed.
        let mut expanded = FrameText::with_capacity(self.expanded_len());
        let prefix = &self.block[..self.prefix_len];
        let mut offset = self.prefix_len;
        for (end, _, _) in &mut self.spans {
            let suffix = &self.block[offset..*end as usize];
            offset = *end as usize;
            #[cfg(unix)]
            {
                expanded.extend_from_slice(prefix);
                expanded.extend_from_slice(suffix);
            }
            #[cfg(windows)]
            {
                expanded.push_str(prefix);
                expanded.push_str(suffix);
            }
            *end = expanded.len() as u32;
        }
        self.block = expanded;
        self.prefix_len = 0;
    }

    pub(super) fn entries(mut self) -> impl ExactSizeIterator<Item = Entry> {
        self.expand();
        let text = Arc::new(self.block);
        let mut start = 0;
        self.spans.into_iter().map(move |(end, kind, kind_known)| {
            let bytes = start..end;
            start = end;
            Entry {
                path: EntryPath::Packed(PackedPath {
                    text: Arc::clone(&text),
                    bytes,
                }),
                kind,
                kind_known,
            }
        })
    }

    pub(super) fn into_rows(self) -> Result<Vec<crate::app::Entry>, String> {
        let mut rows = Vec::with_capacity(self.len());
        for entry in self.entries() {
            rows.push(entry.into_packed()?);
        }
        Ok(rows)
    }
}

pub(super) fn decode(mut data: &[u8], format: Format) -> Result<Frame, String> {
    let [replace] = take(&mut data)?;
    let replace = flag(replace)?;
    let request_id = u64::from_le_bytes(take(&mut data)?);
    let tab_id = u64::from_le_bytes(take(&mut data)?);
    let sequence = u64::from_le_bytes(take(&mut data)?);
    let count = u16::from_le_bytes(take(&mut data)?) as usize;
    if count > MAX_ENTRIES || (!replace && count == 0) || data.len() > MAX_DATA {
        return Err("invalid index data frame size".into());
    }
    let utf8 = match format {
        Format::Utf8 => true,
        Format::Native => false,
        Format::SharedRoot | Format::PackedRoot | Format::DeferredRoot => cfg!(windows),
    };
    let prefix = if matches!(
        format,
        Format::SharedRoot | Format::PackedRoot | Format::DeferredRoot
    ) {
        let len = u32::from_le_bytes(take(&mut data)?) as usize;
        // Bound the expanded batch before reserving any row or path storage.
        if replace
            || count < 2
            || len == 0
            || len > MAX_PATH_UNITS
            || len > data.len()
            || data.len() + (count - 1) * len > MAX_DATA
        {
            return Err("invalid index data prefix".into());
        }
        let (prefix, rest) = data.split_at(len);
        if prefix.contains(&0) {
            return Err("NUL in index data prefix".into());
        }
        data = rest;
        prefix
    } else {
        &[][..]
    };
    // Only full frames after the initial page can be packed. A partial
    // frame still follows the ordinary native path.
    let packed =
        matches!(format, Format::PackedRoot | Format::DeferredRoot) && count == MAX_ENTRIES;
    // Hint registration and ordering already occupy the helper on
    // typed frames. Sample one header to choose where to expand. The
    // regular decoder below still validates every record independently.
    let defer = packed && matches!(format, Format::DeferredRoot) && {
        let mut first = data;
        let (_, kind, known) = take_record(&mut first)?;
        kind == 0 && !known
    };
    let mut block = FrameText::new();
    let mut spans = Vec::new();
    let mut suffix_bytes = 0;
    if packed {
        suffix_bytes = data
            .len()
            .checked_sub(count * RECORD)
            .ok_or("short index frame")?;
        let roots = if defer { 1 } else { count };
        block.reserve_exact(suffix_bytes + roots * prefix.len());
        #[cfg(unix)]
        if defer {
            block.extend_from_slice(prefix);
        }
        spans.reserve_exact(count);
    }
    // Validate the common text once. Short suffixes also have ASCII
    // length/kind headers, so one UTF-8 pass over the remaining wire bytes
    // often suffices. Arbitrary binary headers still allow valid paths.
    #[cfg(windows)]
    let (root_text, encoded) = if packed {
        let root = std::str::from_utf8(prefix).map_err(|_| "invalid UTF-8 IPC prefix")?;
        if defer {
            block.push_str(root);
        }
        (root, std::str::from_utf8(data).ok())
    } else {
        ("", None)
    };
    let mut entries = if packed {
        Vec::new()
    } else {
        Vec::with_capacity(count)
    };
    for _ in 0..count {
        let (len, kind, kind_known) = take_record(&mut data)?;
        let unit = if utf8 { 1 } else { size_of::<NativeUnit>() };
        if !len.is_multiple_of(unit)
            || len / unit > MAX_PATH_UNITS - prefix.len()
            || len > data.len()
        {
            return Err("invalid index data path length".into());
        }
        let (path, rest) = data.split_at(len);
        data = rest;
        if packed {
            // Leave room for every remaining header in this frame.
            suffix_bytes = suffix_bytes
                .checked_sub(len)
                .ok_or("invalid index data path length")?;
            #[cfg(windows)]
            {
                if !defer {
                    block.push_str(root_text);
                }
                let suffix = if let Some(frame) = encoded {
                    // Check both boundaries even if the adjacent binary
                    // length could complete a partial character.
                    let end = frame.len() - data.len();
                    frame.get(end - len..end).ok_or("invalid UTF-8 IPC path")?
                } else {
                    std::str::from_utf8(path).map_err(|_| "invalid UTF-8 IPC path")?
                };
                block.push_str(suffix);
            }
            #[cfg(unix)]
            {
                if !defer {
                    block.extend_from_slice(prefix);
                }
                block.extend_from_slice(path);
            }
            spans.push((block.len() as u32, kind, kind_known));
            continue;
        }
        let path = if utf8 {
            if path.contains(&0) {
                return Err("invalid UTF-8 IPC path".into());
            }
            EntryPath::Utf8(
                String::from_utf8(path_bytes(prefix, path))
                    .map_err(|_| "invalid UTF-8 IPC path")?,
            )
        } else {
            #[cfg(unix)]
            let units = path_bytes(prefix, path);
            #[cfg(windows)]
            let units = path
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect();
            EntryPath::Native(NativePath(units))
        };
        // Protocol::accept still validates identity, native paths and kinds
        // before publishing the batch to the mailbox.
        entries.push(Entry {
            path,
            kind,
            kind_known,
        });
    }
    if !data.is_empty() {
        return Err("trailing index data bytes".into());
    }
    let event = if packed {
        // Check all roots and suffixes in one scan before publishing any
        // range. Windows still validates each UTF-8 boundary above.
        let bytes: &[u8] = block.as_ref();
        if bytes.contains(&0) {
            return Err("NUL in index data path".into());
        }
        Event::Packed {
            rows: Packed {
                block,
                prefix_len: if defer { prefix.len() } else { 0 },
                spans,
            },
        }
    } else if replace {
        Event::ReplaceAll { entries }
    } else {
        Event::Batch { entries }
    };
    Ok(Frame {
        shared_root: (!prefix.is_empty()).then(|| prefix.to_vec()),
        version: 1,
        request_id,
        tab_id,
        sequence,
        event,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::index_worker::process::Decoder;
    use crate::entry::EntryKind;
    use std::path::PathBuf;

    #[test]
    fn tc_235_cached_direct_writer_matches_original_frames_and_native_spelling() {
        use crate::indexer::{CachedFileList, HierarchyEntry};
        let base = std::env::temp_dir().canonicalize().unwrap();
        let volume = base.ancestors().last().unwrap().to_owned();
        let long = base.join("cached-資料-folder");
        for root in [volume, long.clone(), long.join("")] {
            for (tail, portable) in [
                (0, false),
                (1, true),
                (31, false),
                (32, true),
                (1023, false),
            ] {
                let rows = MAX_ENTRIES * 2 + tail;
                let hit = CachedFileList::test_rows(
                    (0..rows).map(|i| {
                        let dir = if portable { "other/dir" } else { "dir" };
                        (format!("{dir}/日本語-𠮷-{i}.txt"), (i % 6) as u8)
                    }),
                    portable,
                );
                let writer = || {
                    let mut w = ChildWriter::new(Vec::new(), 1, 2);
                    w.write_cache_capacity(rows, true).unwrap();
                    w
                };
                let mut expected = writer();
                let entries: Vec<_> = hit
                    .rows_from(&root, 0)
                    .map(|(path, k)| IndexEntry::from_filelist(path, k))
                    .collect();
                for chunk in entries.chunks(MAX_ENTRIES) {
                    expected
                        .write_binary_batch(chunk.to_vec(), false, true, &root)
                        .unwrap();
                }
                let mut actual = writer();
                assert!(actual
                    .try_write_flat_cache(&root, &hit, true, &|| false)
                    .unwrap());
                assert_eq!(actual.prefix_rows, 0);
                assert_eq!(actual.sequence, expected.sequence);
                assert!(
                    actual.output == expected.output,
                    "root={root:?} tail={tail}"
                );
            }
        }
    }

    #[test]
    fn tc_235_cached_direct_writer_declines_before_output_and_stops_on_cancel() {
        use crate::indexer::CachedFileList;
        let root = std::env::temp_dir().join("direct-flat-cache");
        let n = MAX_ENTRIES * 3;
        let fixture = |last| {
            CachedFileList::test_rows(
                (0..n).map(|i| {
                    (
                        "n".repeat(if i + 1 == n { last } else { 3 }) + &i.to_string(),
                        0,
                    )
                }),
                false,
            )
        };
        let hit = fixture(3);
        let mut w = ChildWriter::new(Vec::new(), 1, 2);
        assert!(!w
            .try_write_flat_cache(&root, &hit, true, &|| false)
            .unwrap());
        w.write_cache_capacity(n, true).unwrap();
        let len = w.output.len();
        assert!(!w
            .try_write_flat_cache(&root, &fixture(1024), true, &|| false)
            .unwrap());
        assert_eq!(w.output.len(), len);
        assert_eq!(w.prefix_rows, n);
        assert!(w.try_write_flat_cache(&root, &hit, true, &|| true).is_err());
        assert_eq!(w.output.len(), len);
        let calls = std::cell::Cell::new(0);
        assert!(w
            .try_write_flat_cache(&root, &hit, true, &|| {
                let k = calls.get() + 1;
                calls.set(k);
                k > MAX_ENTRIES + 10
            })
            .is_err());
        assert_eq!(w.prefix_rows, n - MAX_ENTRIES);
        assert!(w.output.len() > len);
    }

    #[test]
    fn tc_235_cached_frame_paths_share_one_allocation_only_during_assembly() {
        let root = std::env::temp_dir().join("directory-資料");
        let rows = (0..MAX_ENTRIES)
            .map(|i| IndexEntry {
                path: root.join(format!("folder//./名前-{i:05}.txt")),
                kind: EntryKind::filelist_hint(1 + (i % 5) as u8).unwrap(),
                kind_known: false,
            })
            .collect::<Vec<_>>();
        let mut writer = ChildWriter::new(Vec::new(), 3, 5);
        assert!(writer.try_write_cached_prefix(&rows, &root).unwrap());
        for (pack_cache, defer_root) in [(false, false), (true, false), (true, true)] {
            let mut d = Decoder {
                pack_cache,
                defer_root,
                ..Default::default()
            };
            let mut batches = Vec::new();
            d.consume(
                &writer.output,
                || true,
                |frame| {
                    let entries = frame.event.batch_entries()?;
                    batches.push(entries);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(batches.len(), 1);
            let entries = batches.pop().unwrap();
            let bytes = |entry: &Entry| -> *const u8 {
                match &entry.path {
                    EntryPath::Native(p) => p.0.as_ptr().cast(),
                    EntryPath::Utf8(p) => p.as_ptr(),
                    EntryPath::Packed(p) => p.path().as_os_str().as_encoded_bytes().as_ptr(),
                }
            };
            if pack_cache {
                assert!(
                    entries.windows(2).all(|w| bytes(&w[0])
                        .wrapping_add(w[0].path.decoded_byte_bound())
                        == bytes(&w[1])),
                    "eligible frames should avoid a heap allocation for every path"
                );
            }
            assert_eq!(entries.len(), rows.len());
            for (actual, expected) in entries.into_iter().zip(&rows) {
                let row = actual.decode().unwrap();
                assert_eq!(row.path.as_os_str(), expected.path.as_os_str());
                assert_eq!(row.kind, expected.kind);
                assert!(!row.kind_known);
            }
        }
    }

    #[test]
    fn tc_235_cached_record_header_is_one_read_and_rejects_invalid_flags() {
        let mut bytes = [0x02, 0x01, 0, 0, 6, 1, b'a'];
        for size in 0..RECORD {
            let mut short = &bytes[..size];
            assert!(take_record(&mut short).is_err());
            assert_eq!(short, &bytes[..size]);
        }
        let mut input = &bytes[..];
        assert_eq!(take_record(&mut input).unwrap(), (258, 6, true));
        assert_eq!(input, b"a");
        bytes[RECORD - 1] = 2;
        assert!(take_record(&mut &bytes[..]).is_err());
    }

    fn packed_test_frame() -> (Vec<u8>, usize) {
        let mut body = vec![0; HEADER - MAGIC.len()];
        let count = body.len() - 2;
        body[count..].copy_from_slice(&(MAX_ENTRIES as u16).to_le_bytes());
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(b"x/");
        let first = body.len();
        assert!(decode(&body, Format::PackedRoot).is_err());
        for i in 0..MAX_ENTRIES {
            body.extend_from_slice(&1u32.to_le_bytes());
            body.extend_from_slice(&[if i == 0 { 0 } else { 7 }, 0, b'a']);
        }
        (body, first)
    }

    #[test]
    fn tc_235_hold_packed_frame_without_per_row_owners_until_admission() {
        let (body, _) = packed_test_frame();
        let frame = decode(&body, Format::PackedRoot).unwrap();
        assert_eq!(frame.shared_root.as_deref(), Some(&b"x/"[..]));
        let Event::Packed { rows } = frame.event else {
            panic!("decoder materialized rows before admission");
        };
        assert_eq!(rows.len(), MAX_ENTRIES);
        assert_eq!(rows.admission(), Some(false), "mixed hints");
        let mut uniform = body.clone();
        let start = uniform.len() - (RECORD + 1) * MAX_ENTRIES;
        uniform[start + 4] = 7;
        let Event::Packed { rows } = decode(&uniform, Format::PackedRoot).unwrap().event else {
            panic!("missing packed hints");
        };
        assert_eq!(rows.admission(), Some(true));
        // The same bytes must still support the ordinary path if an older
        // frame ended the assembly while this one was in flight.
        let rows = read_packed(&body).unwrap();
        assert_eq!(rows.len(), MAX_ENTRIES);
        assert_eq!(
            rows.into_iter().last().unwrap().decode().unwrap().kind,
            EntryKind::filelist_hint(2).unwrap()
        );
    }

    #[test]
    fn tc_235_choose_where_to_expand_without_changing_mixed_frames() {
        let (mut body, first) = packed_test_frame();
        // The first kind is only a scheduling hint. The following rows
        // in this frame all carry a directory hint.
        for (kind, expected) in [(7, 0), (0, 2)] {
            body[first + 4] = kind;
            let Event::Packed { rows } = decode(&body, Format::DeferredRoot).unwrap().event else {
                panic!("expected packed rows")
            };
            assert_eq!(rows.prefix_len, expected);
            let entries = rows.into_rows().unwrap();
            assert_eq!(entries.len(), MAX_ENTRIES);
            let hinted = EntryKind::filelist_hint(2);
            assert_eq!(entries[0].kind, if kind == 0 { None } else { hinted });
            assert_eq!(entries[1].kind, hinted);
            assert_eq!(entries[MAX_ENTRIES - 1].path(), std::path::Path::new("x/a"));
        }
    }

    #[test]
    fn tc_235_worker_expands_shared_root_after_receiving_packed_suffixes() {
        use super::super::{COMPACT_PATH_LIMIT, SHORT_PATH_MEAN_LIMIT};
        // Fill a complete frame with different byte lengths, empty suffixes
        // and UTF-8, including paths just inside and outside each bound.
        let (original, first) = packed_test_frame();
        for size in [
            0,
            SHORT_PATH_MEAN_LIMIT,
            SHORT_PATH_MEAN_LIMIT + 1,
            COMPACT_PATH_LIMIT,
            COMPACT_PATH_LIMIT + 1,
        ] {
            let mut body = original[..first].to_vec();
            let mut expected = Vec::new();
            let mut suffix_bytes = 0;
            for i in 0..MAX_ENTRIES {
                let suffix = if size == 0 {
                    ["", "a", "β/δ", "名前", "/file"][i % 5].to_owned()
                } else {
                    "v".repeat(size - 2)
                };
                body.extend_from_slice(&(suffix.len() as u32).to_le_bytes());
                body.extend_from_slice(&[0, 0]);
                body.extend_from_slice(suffix.as_bytes());
                suffix_bytes += suffix.len();
                expected.push(format!("x/{suffix}"));
            }
            let Event::Packed { rows } = decode(&body, Format::DeferredRoot).unwrap().event else {
                panic!("expected packed")
            };
            assert_eq!(
                rows.admission(),
                (size <= COMPACT_PATH_LIMIT).then_some(size <= SHORT_PATH_MEAN_LIMIT)
            );
            assert_eq!(
                rows.block.len(),
                2 + suffix_bytes,
                "root repeated before handoff"
            );
            for (row, path) in rows.entries().zip(&expected) {
                assert_eq!(
                    row.decode().unwrap().path.as_os_str().as_encoded_bytes(),
                    path.as_bytes()
                );
            }
            if size <= COMPACT_PATH_LIMIT {
                let Event::Packed { rows } = decode(&body, Format::DeferredRoot).unwrap().event
                else {
                    unreachable!()
                };
                let prepared = rows.into_rows().unwrap();
                assert_eq!(prepared.len(), MAX_ENTRIES);
                for (row, path) in prepared.iter().zip(expected) {
                    assert_eq!(row.path().as_os_str().as_encoded_bytes(), path.as_bytes());
                }
            }
        }
    }

    #[test]
    fn tc_235_deferred_expansion_rejects_invalid_frames_before_admission() {
        let (body, first) = packed_test_frame();
        for i in [0, MAX_ENTRIES / 2, MAX_ENTRIES - 1] {
            let begin = first + i * (RECORD + 1);
            for (offset, bad) in [(begin, 2), (begin + RECORD - 1, 2), (begin + RECORD, 0)] {
                let mut altered = body.clone();
                altered[offset] = bad;
                assert!(decode(&altered, Format::DeferredRoot).is_err());
            }
            #[cfg(windows)]
            {
                let mut altered = body.clone();
                altered[begin + RECORD] = 0xa9;
                assert!(decode(&altered, Format::DeferredRoot).is_err());
            }
        }
        assert!(decode(&body[..body.len() - 1], Format::DeferredRoot).is_err());
        let mut trailing = body.clone();
        trailing.push(b'x');
        assert!(decode(&trailing, Format::DeferredRoot).is_err());
    }

    fn read_packed(body: &[u8]) -> Result<Vec<Entry>, String> {
        // The reader can change who expands the root between reads.
        // Both representations must accept and reject the same bytes.
        let read = |format| decode(body, format)?.event.batch_entries();
        let immediate = read(Format::PackedRoot);
        let deferred = read(Format::DeferredRoot);
        assert_eq!(immediate.as_ref().err(), deferred.as_ref().err());
        if let (Ok(rows), Ok(other)) = (&immediate, deferred) {
            assert_eq!(rows.len(), other.len());
            for (a, b) in rows.iter().zip(other) {
                assert_eq!((a.kind, a.kind_known), (b.kind, b.kind_known));
                let (EntryPath::Packed(a), EntryPath::Packed(b)) = (&a.path, b.path) else {
                    panic!("expected packed rows")
                };
                assert_eq!(a.path().as_os_str(), b.path().as_os_str());
            }
        }
        immediate
    }

    #[test]
    fn tc_235_cached_frame_checks_record_lengths_and_character_boundaries() {
        let (body, first) = packed_test_frame();
        let field = first + RECORD;
        // Even a syntactically complete first path may not consume bytes
        // needed for the headers of later rows in a packed frame.
        let mut overrun = body.clone();
        let length = (body.len() - field) as u32;
        overrun[first..first + 4].copy_from_slice(&length.to_le_bytes());
        assert!(matches!(read_packed(&overrun), Err(e) if e == "invalid index data path length"));
        #[cfg(windows)]
        {
            // Prefix and suffix must each end on a character boundary
            // even if the whole frame appears to be valid UTF-8.
            let mut split = body.clone();
            split[first - 1] = 0xc3;
            for i in 0..MAX_ENTRIES {
                split[field + i * (RECORD + 1)] = 0xa9;
            }
            assert!(matches!(read_packed(&split), Err(e) if e == "invalid UTF-8 IPC prefix"));
            for i in [0, MAX_ENTRIES / 2, MAX_ENTRIES - 1] {
                let mut truncated = body.clone();
                truncated[field + i * (RECORD + 1)] = 0xc3;
                assert!(matches!(read_packed(&truncated), Err(e) if e == "invalid UTF-8 IPC path"));
            }
        }
        // A binary length with the high bit set must not invalidate text
        // on either side. Packed offsets are byte lengths, not characters.
        let mut varied = body[..first].to_vec();
        let long = [b'a'; 128];
        let names = ["あ".as_bytes(), &long, "い".as_bytes(), b""];
        for name in names {
            varied.extend_from_slice(&(name.len() as u32).to_le_bytes());
            varied.extend_from_slice(&[0, 0]);
            varied.extend_from_slice(name);
        }
        varied.extend_from_slice(&body[first + names.len() * (RECORD + 1)..]);
        let mut decoded = read_packed(&varied).unwrap().into_iter();
        for name in names {
            let row = decoded.next().unwrap().into_packed().unwrap();
            assert_eq!(
                row.path()
                    .as_os_str()
                    .as_encoded_bytes()
                    .strip_prefix(b"x/"),
                Some(name)
            );
        }
        #[cfg(windows)]
        {
            // A length byte (0x80) must not complete a partial character.
            // Change あ (E3 81 82) into an unfinished four-byte sequence.
            varied[field] = 0xf0;
            varied[field + 1] = 0x90;
            assert!(std::str::from_utf8(&varied[first..]).is_ok());
            assert!(matches!(read_packed(&varied), Err(e) if e == "invalid UTF-8 IPC path"));
        }
    }

    #[test]
    fn tc_235_cached_frame_rejects_malformed_spans_and_preserves_native_names() {
        let (mut body, first) = packed_test_frame();
        let field = first + RECORD;
        let mut entries = read_packed(&body).unwrap().into_iter();
        let plain = entries.next().unwrap().into_packed().unwrap();
        let dir = entries.next().unwrap().into_packed().unwrap();
        drop(entries);
        assert_eq!(plain.kind, None);
        assert_eq!(dir.kind, EntryKind::filelist_hint(2));
        assert_eq!(plain.path(), dir.path());
        let other = dir.clone();
        assert_eq!(
            other.path().as_os_str().as_encoded_bytes().as_ptr(),
            dir.path().as_os_str().as_encoded_bytes().as_ptr()
        );
        drop(dir);
        assert_eq!(other.into_path(), PathBuf::from("x/a"));
        for (code, known) in [(1, 0), (0, 1), (6, 1), (3, 0), (5, 0), (255, 0)] {
            body[first + 4..field].copy_from_slice(&[code, known]);
            let Event::Packed { rows } = decode(&body, Format::PackedRoot).unwrap().event else {
                panic!("missing packed rows");
            };
            assert_eq!(rows.admission(), None);
            let entry = read_packed(&body).unwrap().remove(0);
            assert!(!entry.packable());
            assert_eq!(
                entry.decode().is_err(),
                code == 255 || (code == 6 && known == 1)
            );
        }
        body[first + 4..field].copy_from_slice(&[0, 0]);
        // The shared block must be rejected even if only the middle
        // or the final row has an invalid byte.
        for offset in [
            field,
            field + (MAX_ENTRIES / 2) * (RECORD + 1),
            body.len() - 1,
        ] {
            body[offset] = 0;
            assert!(read_packed(&body).is_err());
            body[offset] = b'a';
        }
        body[field] = 0xff;
        #[cfg(unix)]
        assert_eq!(
            read_packed(&body)
                .unwrap()
                .remove(0)
                .into_packed()
                .unwrap()
                .path()
                .as_os_str()
                .as_encoded_bytes(),
            b"x/\xff"
        );
        #[cfg(windows)]
        assert!(read_packed(&body).is_err());
        body[field] = b'a';
        assert!(read_packed(&body[..body.len() - 1]).is_err());
        body.push(b'b');
        assert!(read_packed(&body).is_err());
        body.pop();
        body[first..first + 4].copy_from_slice(&(MAX_PATH_UNITS as u32).to_le_bytes());
        assert!(read_packed(&body).is_err());
    }

    #[test]
    fn tc_155_packed_cache_keeps_ranked_paths_and_kinds_after_handoff() {
        use crate::app::index_mailbox::{
            FileListBuilder, FileListFilter, IgnorePlan, IndexResponseMailbox,
        };
        use crate::search::{
            rank_search_results_cancellable_with_cache, SearchRunOutcome, SearchSortMode,
            SearchSortScope, SearchWork,
        };
        let root = std::env::temp_dir().join("cache-受信");
        let mailbox = IndexResponseMailbox::new();
        assert!(mailbox
            .ignore_plan
            .set(IgnorePlan {
                filelist_filter: Some(FileListFilter {
                    files: true,
                    dirs: true,
                    enabled: true,
                    ignore_case: true
                }),
                previous: Arc::new(vec![String::from("hidden")].into()),
                inherited: false,
                reload: false,
            })
            .is_ok());
        let builder = FileListBuilder::new(&mailbox, &root).unwrap();
        let raw = (0..MAX_ENTRIES)
            .map(|i| IndexEntry {
                path: root.join(if i % 3 == 0 {
                    "hidden"
                } else if i % 2 == 0 {
                    "日本語-a"
                } else {
                    "日本語-b"
                }),
                kind: EntryKind::filelist_hint(1 + (i % 5) as u8).unwrap(),
                kind_known: false,
            })
            .collect::<Vec<_>>();
        let mut writer = ChildWriter::new(Vec::new(), 3, 5);
        assert!(writer.try_write_cached_prefix(&raw, &root).unwrap());
        let frame = decode(&writer.output[4 + PREFIX_MAGIC.len()..], Format::PackedRoot).unwrap();
        let Event::Packed { rows } = frame.event else {
            panic!("missing rows")
        };
        assert!(rows.admission().is_some());
        let packed = rows.into_rows().unwrap();
        assert!(builder.prepare_packed(packed.clone(), || false).is_err());
        let (batch, original) = builder.prepare_packed(packed, || true).unwrap();
        drop(original);
        let expected = builder.prepare(&raw, || true).unwrap().unwrap();
        assert_eq!(batch.visible, expected.visible);
        assert_eq!(batch.visible.len(), 682);
        let search = |rows| {
            let mut page = crate::search::FileListScorePage::default();
            let SearchRunOutcome::Completed(found, None) =
                rank_search_results_cancellable_with_cache(
                    &Arc::new(rows),
                    "日本",
                    &root,
                    100,
                    false,
                    true,
                    true,
                    SearchWork::Capture(&mut Default::default(), &mut page),
                    SearchSortMode::NameDesc,
                    SearchSortScope::AllMatches,
                    &|| false,
                    None,
                )
            else {
                panic!("missing results")
            };
            assert_eq!(found.total_match_count, 682);
            assert_eq!(page.kinds.len(), 100);
            (found, page.kinds)
        };
        assert_eq!(search(batch.visible), search(expected.visible));
    }

    fn file(path: impl Into<PathBuf>) -> IndexEntry {
        IndexEntry {
            path: path.into(),
            kind: EntryKind::file(),
            kind_known: true,
        }
    }

    fn round_trip(entries: Vec<IndexEntry>, replace: bool, counts: &[usize]) {
        let mut writer = ChildWriter::new(Vec::new(), u64::MAX, 71);
        writer.sequence = 35;
        writer
            .write_binary_entries(entries.clone(), replace, false)
            .unwrap();
        assert_eq!(writer.sequence, 35 + counts.len() as u64);
        let mut expected = entries.into_iter();
        let mut decoder = Decoder::default();
        let mut index = 0;
        // Split headers and native units, and deliver adjacent frames together.
        for chunk in writer.output.chunks(4093) {
            decoder.push(chunk).unwrap();
            while let Some(frame) = decoder.next().unwrap() {
                assert_eq!(
                    (frame.version, frame.request_id, frame.tab_id),
                    (1, u64::MAX, 71)
                );
                assert_eq!(frame.sequence, 35 + index as u64);
                let rows = match frame.event {
                    Event::ReplaceAll { entries } if replace && index == 0 => entries,
                    Event::Batch { entries } if !replace || index != 0 => entries,
                    _ => panic!("incorrect data event"),
                };
                assert_eq!(rows.len(), counts[index]);
                for row in rows {
                    let got = row.decode().unwrap();
                    let want = expected.next().unwrap();
                    assert_eq!(got.path.as_os_str(), want.path.as_os_str());
                    assert_eq!((got.kind, got.kind_known), (want.kind, want.kind_known));
                }
                index += 1;
            }
        }
        assert_eq!(index, counts.len());
        assert!(decoder.is_empty() && expected.next().is_none());
    }

    #[test]
    fn tc_235_binary_batches_preserve_native_units_order_and_hints() {
        #[cfg(unix)]
        let native = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff, b'x'])
        };
        #[cfg(windows)]
        let native = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800, 0x5c, 0x6f22])
        };
        let mut rows = vec![file(native)];
        for code in 1..=5 {
            rows.push(IndexEntry {
                path: format!("日本語/資料-{code}").into(),
                kind: EntryKind::filelist_hint(code).unwrap(),
                kind_known: false,
            });
        }
        for kind in [
            EntryKind::dir(),
            EntryKind::link(true),
            EntryKind::link(false),
            EntryKind::other(),
        ] {
            rows.push(IndexEntry {
                kind,
                ..file("known")
            });
        }
        rows.extend((rows.len()..1025).map(|i| file(i.to_string())));
        round_trip(rows, true, &[1024, 1]);
        round_trip(vec![], false, &[]);
        round_trip(vec![], true, &[0]);
    }

    #[test]
    fn tc_235_binary_split_keeps_exact_byte_and_native_limits() {
        let units = (65536 - RECORD) / size_of::<NativeUnit>();
        for (extra, counts) in [(0, [16, 1]), (1, [15, 2])] {
            let mut entries = vec![file("x".repeat(units)); 15];
            entries.push(file("y".repeat(units + extra)));
            entries.push(file("tail"));
            round_trip(entries, true, &counts);
        }
        round_trip(vec![file("p".repeat(MAX_PATH_UNITS))], false, &[1]);
        let mut writer = ChildWriter::new(Vec::new(), 1, 1);
        assert!(writer
            .write_binary_entries(vec![file("x".repeat(MAX_PATH_UNITS + 1))], false, false)
            .is_err());
        writer.sequence = u64::MAX;
        assert!(writer.write_binary_entries(vec![], true, false).is_err());
        assert!(writer.output.is_empty());
    }

    #[test]
    fn tc_235_utf8_batches_keep_limits_hints_and_native_fallback() {
        let mut writer = ChildWriter::new(Vec::new(), 1, 2);
        let name = "文📁".repeat(100);
        let mut rows = vec![file(&name); MAX_ENTRIES + 1];
        rows[0].kind = EntryKind::filelist_hint(4).unwrap();
        rows[0].kind_known = false;
        writer
            .write_binary_entries(rows.clone(), true, true)
            .unwrap();
        let mut decoder = Decoder::default();
        let mut expected = rows.into_iter();
        let mut seq = 0;
        for bytes in writer.output.chunks(247) {
            decoder.push(bytes).unwrap();
            while let Some(frame) = decoder.next().unwrap() {
                assert_eq!(
                    (frame.request_id, frame.tab_id, frame.sequence),
                    (1, 2, seq)
                );
                let entries = match frame.event {
                    Event::ReplaceAll { entries } if seq == 0 => entries,
                    Event::Batch { entries } if seq == 1 => entries,
                    _ => panic!("unexpected event"),
                };
                assert_eq!(entries.len(), if seq == 0 { MAX_ENTRIES } else { 1 });
                for entry in entries {
                    assert!(matches!(&entry.path, EntryPath::Utf8(_)));
                    let got = entry.decode().unwrap();
                    let want = expected.next().unwrap();
                    assert_eq!(got.path, want.path);
                    assert_eq!((got.kind, got.kind_known), (want.kind, want.kind_known));
                }
                seq += 1;
            }
        }
        assert!(decoder.is_empty() && expected.next().is_none());
        #[cfg(unix)]
        let native = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff])
        };
        #[cfg(windows)]
        let native = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };
        writer.output.clear();
        writer
            .write_binary_entries(vec![file("a"), file(&native)], false, true)
            .unwrap();
        assert_eq!(&writer.output[4..8], MAGIC);
        decoder.push(&writer.output).unwrap();
        let Event::Batch { mut entries } = decoder.next().unwrap().unwrap().event else {
            panic!("missing fallback");
        };
        assert_eq!(
            entries.pop().unwrap().decode().unwrap().path.as_os_str(),
            native
        );
    }

    #[test]
    fn tc_235_utf8_rejects_malformed_text_and_splits_on_byte_bound() {
        let mut writer = ChildWriter::new(Vec::new(), 1, 2);
        writer
            .write_binary_entries(vec![file("name"), file("x")], false, true)
            .unwrap();
        for byte in [0, 0xff] {
            *writer.output.last_mut().unwrap() = byte;
            let mut decoder = Decoder::default();
            decoder.push(&writer.output).unwrap();
            assert!(decoder.next().is_err());
        }
        writer.output.clear();
        let mut rows = vec![file("a".repeat(MAX_PATH_UNITS - RECORD)); 16];
        rows.push(file("tail"));
        writer.write_binary_entries(rows, true, true).unwrap();
        assert_eq!(&writer.output[4..8], UTF8_MAGIC);
        assert_eq!(
            u32::from_le_bytes(writer.output[..4].try_into().unwrap()) as usize,
            HEADER + MAX_DATA
        );
        assert_eq!(&writer.output[4 + HEADER + MAX_DATA + 4..][..4], UTF8_MAGIC);
        let mut overlong = writer.output[8..4 + HEADER].to_vec();
        let tag = overlong.len() - 2;
        overlong[tag..].copy_from_slice(&1u16.to_le_bytes());
        overlong.extend(((MAX_PATH_UNITS + 1) as u32).to_le_bytes());
        overlong.extend([0, 1]);
        overlong.extend(vec![b'a'; MAX_PATH_UNITS + 1]);
        assert!(decode(&overlong, Format::Utf8).is_err());
    }

    #[test]
    fn tc_235_cached_prefix_reconstructs_every_path_before_handoff() {
        // Independent FWB3 frame, including a path with a repeated separator.
        let root = "example/root/ディレクトリ";
        let mut bytes = b"FWB3".to_vec();
        bytes.push(0);
        bytes.extend(41u64.to_le_bytes());
        bytes.extend(7u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(32u16.to_le_bytes());
        bytes.extend((root.len() as u32).to_le_bytes());
        bytes.extend(root.as_bytes());
        for i in 0..32 {
            let suffix = format!("//d/./名前{i}.txt");
            bytes.extend((suffix.len() as u32).to_le_bytes());
            bytes.extend([6, 0]);
            bytes.extend(suffix.as_bytes());
        }
        let mut d = Decoder::default();
        d.push(&(bytes.len() as u32).to_le_bytes()).unwrap();
        let (last, head) = bytes.split_last().unwrap();
        for chunk in head.chunks(17) {
            d.push(chunk).unwrap();
            assert!(d.next().unwrap().is_none());
        }
        d.push(&[*last]).unwrap();
        let frame = d.next().unwrap().unwrap();
        assert_eq!((frame.request_id, frame.tab_id, frame.sequence), (41, 7, 1));
        let Event::Batch { entries } = frame.event else {
            panic!("not an append")
        };
        assert_eq!(entries.len(), 32);
        for (i, entry) in entries.into_iter().enumerate() {
            let entry = entry.decode().unwrap();
            let want = PathBuf::from(format!("{root}//d/./名前{i}.txt"));
            assert_eq!(entry.path.as_os_str(), want.as_os_str());
            assert_eq!(entry.kind, EntryKind::filelist_hint(1).unwrap());
            assert!(!entry.kind_known);
        }
        assert!(d.is_empty());
    }

    #[test]
    fn tc_235_cached_prefix_is_limited_to_announced_rows_and_stops_on_replace() {
        let root = PathBuf::from("example/long-cached-path");
        for enabled in [false, true] {
            let mut writer = ChildWriter::new(Vec::new(), 1, 2);
            let batch = |writer: &mut ChildWriter<Vec<u8>>, replace, in_root| {
                let path = if in_root {
                    root.join("a")
                } else {
                    "other".into()
                };
                let offset = writer.output.len();
                writer
                    .write_binary_batch(vec![file(path); 32], replace, cfg!(windows), &root)
                    .unwrap();
                &writer.output[offset + 4..offset + 8] == PREFIX_MAGIC
            };
            assert!(!batch(&mut writer, false, true));
            writer.write_cache_capacity(64, enabled).unwrap();
            assert!(!batch(&mut writer, false, false));
            assert_eq!(batch(&mut writer, false, true), enabled);
            assert!(!batch(&mut writer, false, true));
            writer.write_cache_capacity(96, enabled).unwrap();
            assert_eq!(batch(&mut writer, false, true), enabled);
            assert!(!batch(&mut writer, true, true));
            assert!(!batch(&mut writer, false, true));
            assert_eq!(writer.sequence, 9);
        }
    }

    #[test]
    fn tc_235_cached_prefix_keeps_full_frames_for_short_roots() {
        let root = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
        let mut writer = ChildWriter::new(Vec::new(), 1, 2);
        let rows = vec![file(root.join("日本語/file.txt")); MAX_ENTRIES];
        assert!(!writer.try_write_cached_prefix(&rows[..32], &root).unwrap());
        assert!(!writer
            .try_write_cached_prefix(&rows, std::path::Path::new(""))
            .unwrap());
        assert!(writer.try_write_cached_prefix(&rows, &root).unwrap());
        let mut decoder = Decoder::default();
        decoder.push(&writer.output).unwrap();
        let frame = decoder.next().unwrap().unwrap();
        assert_eq!(
            frame.shared_root.as_deref(),
            Some(root.as_os_str().as_encoded_bytes())
        );
        let Event::Batch { entries } = frame.event else {
            panic!("missing cache rows");
        };
        assert_eq!(entries.len(), MAX_ENTRIES);
        for (got, expected) in entries.into_iter().zip(rows) {
            assert_eq!(
                got.decode().unwrap().path.as_os_str(),
                expected.path.as_os_str()
            );
        }
        assert!(decoder.is_empty());
    }

    #[test]
    fn tc_235_cached_prefix_checks_the_combined_path_length() {
        let mut body = vec![0; HEADER - MAGIC.len()];
        let count = body.len() - 2;
        body[count..].copy_from_slice(&2u16.to_le_bytes());
        let prefix = b"0123456789abcdef";
        body.extend_from_slice(&(prefix.len() as u32).to_le_bytes());
        body.extend_from_slice(prefix);
        let first = body.len();
        let suffix = MAX_PATH_UNITS - prefix.len();
        body.extend_from_slice(&(suffix as u32).to_le_bytes());
        body.extend_from_slice(&[0, 0]);
        body.resize(body.len() + suffix, b'x');
        let second = body.len();
        body.extend_from_slice(&[0; RECORD]);
        assert!(decode(&body, Format::SharedRoot).is_ok());
        body[first..first + 4].copy_from_slice(&((suffix + 1) as u32).to_le_bytes());
        body.insert(second, b'x');
        assert!(decode(&body, Format::SharedRoot).is_err());
        body.truncate(first);
        body[count..count + 2].copy_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&[0; RECORD]);
        assert!(decode(&body, Format::SharedRoot).is_err());
    }

    #[test]
    fn tc_235_cached_prefix_bounds_expansion_and_falls_back_without_writing() {
        let root = PathBuf::from("cache/long-shared-prefix");
        let bytes = root.as_os_str().len();
        let mut writer = ChildWriter::new(Vec::new(), 1, 2);
        let mut rows = vec![file(root.join("ok")); MAX_ENTRIES];
        let mut rejected = |rows: &[IndexEntry]| {
            assert!(!writer.try_write_cached_prefix(rows, &root).unwrap());
            assert!(writer.output.is_empty());
            assert_eq!(writer.sequence, 0);
        };
        rejected(&rows[..1]);
        rows[1] = file("elsewhere");
        rejected(&rows);
        rows[1] = file(root.join("a".repeat(MAX_PATH_UNITS)));
        rejected(&rows);

        let limit = MAX_DATA / MAX_ENTRIES - RECORD;
        rows.fill(file(root.join("a".repeat(limit - bytes - 1))));
        rows[0].path.as_mut_os_string().push("b");
        rejected(&rows);
        rows[0] = rows[1].clone();
        assert!(writer.try_write_cached_prefix(&rows, &root).unwrap());
        assert_eq!(&writer.output[4..8], b"FWB3");
        assert_eq!(
            writer.output.len(),
            4 + HEADER + 4 + MAX_DATA - bytes * (MAX_ENTRIES - 1)
        );
        let valid = &writer.output[4..];
        let parse = |body: &[u8]| {
            let mut d = Decoder::default();
            d.push(&(body.len() as u32).to_le_bytes()).unwrap();
            d.push(body).unwrap();
            d.next()
        };
        assert!(parse(valid).unwrap().is_some());
        // A single extra byte fits over the wire, but would exceed the
        // expanded limit. Increasing the prefix alone can do the same.
        let mut extra = valid.to_vec();
        extra.push(b'a');
        assert!(parse(&extra).is_err());
        for len in [0, bytes + 1, MAX_PATH_UNITS + 1, u32::MAX as usize] {
            let mut forged = valid.to_vec();
            forged[HEADER..HEADER + 4].copy_from_slice(&(len as u32).to_le_bytes());
            assert!(parse(&forged).is_err());
        }
        for offset in [4, HEADER + 4] {
            let mut bad = valid.to_vec();
            bad[offset] = if offset == 4 { 1 } else { 0 };
            assert!(parse(&bad).is_err());
        }
    }

    #[test]
    fn tc_235_cached_prefix_preserves_native_names_or_uses_native_fallback() {
        let root = PathBuf::from("cache/long-shared-prefix");
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(vec![0xff])
        };
        #[cfg(windows)]
        let name = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };
        let rows = vec![file(root.join(name)); 64];
        let mut writer = ChildWriter::new(Vec::new(), 1, 2);
        let prefixed = writer.try_write_cached_prefix(&rows, &root).unwrap();
        assert_eq!(prefixed, cfg!(unix));
        if !prefixed {
            writer
                .write_binary_entries(rows.clone(), false, true)
                .unwrap();
            assert_eq!(&writer.output[4..8], MAGIC);
        }
        let mut decoder = Decoder::default();
        decoder.push(&writer.output).unwrap();
        let Event::Batch { entries } = decoder.next().unwrap().unwrap().event else {
            panic!("missing native names");
        };
        assert_eq!(entries.len(), rows.len());
        for (entry, row) in entries.into_iter().zip(rows) {
            assert_eq!(
                entry.decode().unwrap().path.as_os_str(),
                row.path.as_os_str()
            );
        }
    }

    #[test]
    fn tc_235_binary_invalid_data_never_yields_a_valid_batch() {
        let mut writer = ChildWriter::new(Vec::new(), 1, 1);
        writer
            .write_binary_entries(vec![file("x")], false, false)
            .unwrap();
        let body = &writer.output[4 + MAGIC.len()..];
        for end in 0..body.len() {
            assert!(decode(&body[..end], Format::Native).is_err());
        }
        let invalid = |bytes: &[u8]| match decode(bytes, Format::Native) {
            Err(_) => true,
            Ok(Frame {
                event: Event::Batch { entries },
                ..
            }) => entries.into_iter().any(|e| e.decode().is_err()),
            _ => false,
        };
        let record = HEADER - MAGIC.len();
        for (offset, value) in [
            (0, 2),
            (record - 2, 0),
            (record - 1, 5),
            (record + 3, 255),
            (record + 4, 99),
            (record + 4, 6),
            (record + 5, 2),
            (record + RECORD, 0),
        ] {
            let mut bad = body.to_vec();
            bad[offset] = value;
            assert!(invalid(&bad), "accepted mutation at {offset}");
        }
        let mut trailing = body.to_vec();
        trailing.push(0);
        assert!(decode(&trailing, Format::Native).is_err());
        trailing.resize(record + MAX_DATA + 1, 0);
        assert!(decode(&trailing, Format::Native).is_err());
        #[cfg(windows)]
        {
            let mut odd = body.to_vec();
            odd[record] = 1;
            odd.pop();
            assert!(decode(&odd, Format::Native).is_err());
        }
    }
}

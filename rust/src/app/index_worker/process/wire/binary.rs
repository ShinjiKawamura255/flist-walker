//! Binary data frames share the JSON control stream's length prefix and sequence.
//! Little endian: magic, replace flag, request/tab/sequence (u64), count (u16),
//! then [byte length (u32), kind, known, path bytes] for each entry.
use super::super::{ChildWriter, IndexEntry};
use super::{Entry, EntryPath, Event, Frame, NativePath, NativeUnit, MAX_ENTRIES, MAX_PATH_UNITS};
use std::io::Write;

pub(super) const MAGIC: &[u8; 4] = b"FWB1";
pub(super) const UTF8_MAGIC: &[u8; 4] = b"FWB2";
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
                EntryPath::Utf8(text) => data.extend_from_slice(text.as_bytes()),
            }
            count += 1;
        }
        self.write_binary_frame(&mut data, count, replace)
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

fn flag(data: &mut &[u8]) -> Result<bool, String> {
    match take(data)? {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => Err("invalid index data flag".into()),
    }
}

pub(super) fn decode(mut data: &[u8], utf8: bool) -> Result<Frame, String> {
    let replace = flag(&mut data)?;
    let request_id = u64::from_le_bytes(take(&mut data)?);
    let tab_id = u64::from_le_bytes(take(&mut data)?);
    let sequence = u64::from_le_bytes(take(&mut data)?);
    let count = u16::from_le_bytes(take(&mut data)?) as usize;
    if count > MAX_ENTRIES || (!replace && count == 0) || data.len() > MAX_DATA {
        return Err("invalid index data frame size".into());
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let len = u32::from_le_bytes(take(&mut data)?) as usize;
        let [kind] = take(&mut data)?;
        let kind_known = flag(&mut data)?;
        let unit = if utf8 { 1 } else { size_of::<NativeUnit>() };
        if !len.is_multiple_of(unit) || len / unit > MAX_PATH_UNITS || len > data.len() {
            return Err("invalid index data path length".into());
        }
        let (path, rest) = data.split_at(len);
        data = rest;
        let path = if utf8 {
            if path.contains(&0) {
                return Err("invalid UTF-8 IPC path".into());
            }
            EntryPath::Utf8(String::from_utf8(path.to_vec()).map_err(|_| "invalid UTF-8 IPC path")?)
        } else {
            #[cfg(unix)]
            let units = path.to_vec();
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
    let event = if replace {
        Event::ReplaceAll { entries }
    } else {
        Event::Batch { entries }
    };
    Ok(Frame {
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
        assert!(decode(&overlong, true).is_err());
    }

    #[test]
    fn tc_235_binary_invalid_data_never_yields_a_valid_batch() {
        let mut writer = ChildWriter::new(Vec::new(), 1, 1);
        writer
            .write_binary_entries(vec![file("x")], false, false)
            .unwrap();
        let body = &writer.output[4 + MAGIC.len()..];
        for end in 0..body.len() {
            assert!(decode(&body[..end], false).is_err());
        }
        let invalid = |bytes: &[u8]| match decode(bytes, false) {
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
        assert!(decode(&trailing, false).is_err());
        trailing.resize(record + MAX_DATA + 1, 0);
        assert!(decode(&trailing, false).is_err());
        #[cfg(windows)]
        {
            let mut odd = body.to_vec();
            odd[record] = 1;
            odd.pop();
            assert!(decode(&odd, false).is_err());
        }
    }
}

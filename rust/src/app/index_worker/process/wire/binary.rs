//! Binary data frames share the JSON control stream's length prefix and sequence.
//! Little endian: magic, replace flag, request/tab/sequence (u64), count (u16),
//! then [byte length (u32), kind, known, native path bytes] for each entry.
use super::super::{ChildWriter, IndexEntry};
use super::{Entry, Event, Frame, NativePath, NativeUnit, MAX_ENTRIES, MAX_PATH_UNITS};
use std::io::Write;

pub(super) const MAGIC: &[u8; 4] = b"FWB1";
const MAX_DATA: usize = 1024 * 1024;
const HEADER: usize = MAGIC.len() + 1 + 3 * 8 + 2;
const RECORD: usize = 4 + 2;

impl<W: Write> ChildWriter<W> {
    pub(in super::super) fn write_binary_entries(
        &mut self,
        entries: Vec<IndexEntry>,
        mut replace: bool,
    ) -> Result<(), ()> {
        if entries.is_empty() && !replace {
            return Ok(());
        }
        let mut data = vec![0; HEADER];
        let mut count = 0;
        for entry in entries {
            let entry = Entry::encode(entry).map_err(|_| ())?;
            let len = entry.path.0.len() * size_of::<NativeUnit>();
            if count == MAX_ENTRIES || data.len() + RECORD + len > HEADER + MAX_DATA {
                self.write_binary_frame(&mut data, count, replace)?;
                replace = false;
                data.truncate(HEADER);
                count = 0;
            }
            data.extend_from_slice(&(len as u32).to_le_bytes());
            data.extend_from_slice(&[entry.kind, u8::from(entry.kind_known)]);
            #[cfg(unix)]
            data.extend_from_slice(&entry.path.0);
            #[cfg(windows)]
            data.extend(entry.path.0.into_iter().flat_map(u16::to_le_bytes));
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
        let mut header = &mut data[..HEADER];
        for part in [
            MAGIC.as_slice(),
            &[u8::from(replace)],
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

pub(super) fn decode(mut data: &[u8]) -> Result<Frame, String> {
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
        let unit = size_of::<NativeUnit>();
        if !len.is_multiple_of(unit) || len / unit > MAX_PATH_UNITS || len > data.len() {
            return Err("invalid index data path length".into());
        }
        let (path, rest) = data.split_at(len);
        data = rest;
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
        // Protocol::accept validates the complete batch (including NUL and kind)
        // and its request identity before publishing anything to the mailbox.
        entries.push(Entry {
            path: NativePath(units),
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
            .write_binary_entries(entries.clone(), replace)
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
            .write_binary_entries(vec![file("x".repeat(MAX_PATH_UNITS + 1))], false)
            .is_err());
        writer.sequence = u64::MAX;
        assert!(writer.write_binary_entries(vec![], true).is_err());
        assert!(writer.output.is_empty());
    }

    #[test]
    fn tc_235_binary_invalid_data_never_yields_a_valid_batch() {
        let mut writer = ChildWriter::new(Vec::new(), 1, 1);
        writer.write_binary_entries(vec![file("x")], false).unwrap();
        let body = &writer.output[4 + MAGIC.len()..];
        for end in 0..body.len() {
            assert!(decode(&body[..end]).is_err());
        }
        let invalid = |bytes: &[u8]| match decode(bytes) {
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
        assert!(decode(&trailing).is_err());
        trailing.resize(record + MAX_DATA + 1, 0);
        assert!(decode(&trailing).is_err());
        #[cfg(windows)]
        {
            let mut odd = body.to_vec();
            odd[record] = 1;
            odd.pop();
            assert!(decode(&odd).is_err());
        }
    }
}

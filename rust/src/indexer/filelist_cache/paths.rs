use super::codec::{number, pack, put, take};
use std::{collections::HashMap, path::MAIN_SEPARATOR};

// Managed updates reuse exact byte spans and require canonical rows.
pub(super) fn plain(line: &str) -> bool {
    !line.is_empty()
        && line.len() <= 4096
        && line.trim() == line
        && !line.starts_with(['#', '\'', '"', '\u{feff}'])
        && relative(line, true)
}

// One byte scan on the hot path. A decoded record must never escape root
// when pushed onto a PathBuf, even if the cache was not produced by us.
pub(crate) fn safe_relative(line: &str) -> bool {
    relative(line, false)
}

pub(super) fn relative(line: &str, portable: bool) -> bool {
    if portable
        && matches!(
            line.as_bytes(),
            [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..]
        )
    {
        return false;
    }
    #[cfg(windows)]
    if matches!(
        std::path::Path::new(line).components().next(),
        Some(std::path::Component::Prefix(_))
    ) {
        return false;
    }
    let bytes = line.as_bytes();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            0 | b'\n' | b'\r' => return false,
            b'/' | b'\\' => {
                if (!portable && b != MAIN_SEPARATOR as u8)
                    || matches!(&bytes[start..i], b"" | b"." | b"..")
                {
                    return false;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    !matches!(&bytes[start..], b"" | b"." | b"..")
}

fn field<'a>(src: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = number(src)?;
    take(src, n)
}
fn append(dst: &mut Vec<u8>, s: &[u8]) {
    put(dst, s.len());
    dst.extend_from_slice(s);
}

// Compare actual packed sizes. A marginal win does not justify decoding
// predecessor rows. Never sort: equal-score ordering depends on the input.
pub(super) fn encode(rows: &[&str]) -> (bool, Vec<u8>) {
    let (dict, front) = candidates(rows);
    let dict = pack(&dict);
    let front = pack(&front);
    if front.len() * 100 <= dict.len() * 95 {
        (true, front)
    } else {
        (false, dict)
    }
}

pub(super) fn candidates(rows: &[&str]) -> (Vec<u8>, Vec<u8>) {
    let mut ids = HashMap::new();
    let mut dirs = Vec::new();
    let mut names = Vec::new();
    let mut front = Vec::new();
    let mut prev: &[u8] = &[];
    for (i, &line) in rows.iter().enumerate() {
        let (dir, name) = line.split_at(line.rfind(MAIN_SEPARATOR).map_or(0, |n| n + 1));
        let next = ids.len();
        let id = *ids.entry(dir).or_insert_with(|| {
            append(&mut dirs, dir.as_bytes());
            next
        });
        put(&mut names, id);
        append(&mut names, name.as_bytes());
        let path = line.as_bytes();
        let common = if i % 32 == 0 {
            0
        } else {
            prev.iter().zip(path).take_while(|(a, b)| a == b).count()
        };
        put(&mut front, common);
        append(&mut front, &path[common..]);
        prev = path;
    }
    let mut dict = Vec::new();
    put(&mut dict, ids.len());
    dict.extend(dirs);
    dict.extend(names);
    (dict, front)
}

pub(super) fn decode(
    mut src: &[u8],
    count: usize,
    front: bool,
    mut emit: impl FnMut(usize, &[u8]) -> Option<()>,
) -> Option<()> {
    let mut dirs = Vec::new();
    if !front {
        let n = number(&mut src)?;
        if n > count {
            return None;
        }
        for _ in 0..n {
            dirs.push(field(&mut src)?);
        }
    }
    let mut buf = Vec::new();
    for i in 0..count {
        let key = number(&mut src)?;
        let suffix = field(&mut src)?;
        if front {
            if key > buf.len() || (i % 32 == 0 && key != 0) {
                return None;
            }
            buf.truncate(key);
        } else {
            buf.clear();
            buf.extend_from_slice(dirs.get(key)?);
        }
        if buf.len() + suffix.len() > 4096 {
            return None;
        }
        buf.extend_from_slice(suffix);
        emit(i, &buf)?;
    }
    src.is_empty().then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_237_cache_records_must_remain_relative() {
        for invalid in [
            "", ".", "..", "a/../b", "a\\..\\b", "/abs", "\\abs", "a/", "a\\", "a//b", "a\\\\b",
            "a\nb", "a\0b", "a\rb",
        ] {
            assert!(!safe_relative(invalid), "{invalid:?}");
        }
        #[cfg(windows)]
        assert!(!safe_relative("C:relative"));
        for valid in ["folder/sub/item", r"folder\sub\item"] {
            assert!(relative(valid, true));
        }
        for invalid in [r"folder\..\other", r"\rooted", "a//b", r"a/\b", "a/../b"] {
            assert!(!relative(invalid, true));
        }
        assert!(safe_relative(&format!("a{MAIN_SEPARATOR}..image.png")));
    }
}

use super::codec::{number, pack, put, take};
use std::{
    collections::HashMap,
    path::{Path, MAIN_SEPARATOR},
};

// Only the writer's unambiguous, normalized relative spelling can bypass
// ordinary candidate resolution. Mixed separators and quoted lines fall back.
pub(super) fn plain(line: &str) -> bool {
    !line.is_empty()
        && line.len() <= 4096
        && line.trim() == line
        && !line.starts_with(['#', '\'', '"', '\u{feff}'])
        && !line.contains(['\0', '\n', '\r', if cfg!(windows) { '/' } else { '\\' }])
        && !line
            .split(MAIN_SEPARATOR)
            .any(|s| matches!(s, "" | "." | ".."))
        && !Path::new(line).has_root()
        && !matches!(
            Path::new(line).components().next(),
            Some(std::path::Component::Prefix(_))
        )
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
    let dict = pack(&dict);
    let front = pack(&front);
    if front.len() * 100 <= dict.len() * 95 {
        (true, front)
    } else {
        (false, dict)
    }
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

//! Factorial comparison. The same path frames and matcher are used throughout.
//! The input is always a self-generated temporary image of known dimensions.
use crate::{
    codec::{number, pack, put, skip, take, unpack},
    path_bitmap::{supported, Bitmap, BLOCK},
    paths,
};
use anyhow::{ensure, Context, Result};
use flist_walker::{
    entry::Entry,
    search::{rank_search_results_uncached, SearchResultSet},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek},
    path::Path,
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Japanese {
    Off,
    Rows,
    TwoLevel,
}
use Japanese::{Off, Rows, TwoLevel};

// An independent 512-bit block summary catches false positives shared by
// many rows, before unpacking their bit planes or seeking the path frame.
fn block_bit(c: char) -> (usize, u8) {
    let h = (c as u32).wrapping_mul(0x85ebca6b) >> 23;
    (h as usize / 8, 1 << (h % 8))
}

// Two hashed bits per Japanese scalar. Collisions admit extra candidates.
// Repetition and order are left to the unchanged ranking engine.
fn japanese(c: char) -> bool {
    matches!(c, 'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ー' | '々' | '\u{3400}'..='\u{4dbf}' | '一'..='\u{9fff}')
}

fn signature(s: &str) -> u64 {
    s.chars().filter(|&c| japanese(c)).fold(0, |acc, c| {
        let x = (c as u32).wrapping_mul(0x9e3779b9);
        acc | (1 << (x >> 26)) | (1 << ((x >> 14) & 63))
    })
}

fn planes(rows: &[&str]) -> Vec<u8> {
    let words = rows.len().div_ceil(64);
    let mut bits = vec![0u64; 64 * words];
    for (i, line) in rows.iter().enumerate() {
        let mut mask = signature(line);
        while mask != 0 {
            bits[mask.trailing_zeros() as usize * words + i / 64] |= 1 << (i % 64);
            mask &= mask - 1;
        }
    }
    bits.into_iter().flat_map(u64::to_le_bytes).collect()
}

// [index length][index][index hash if partial][payloads][whole hash if full].
// Index entries have independent row count, coding flag, payload length,
// optional payload hash and packed bitmaps. No seek is needed between hits.
fn build(rows: &[String], jp: Japanese, partial: bool) -> Vec<u8> {
    let mut index = Vec::new();
    let mut data = Vec::new();
    let mut rest = rows;
    while !rest.is_empty() {
        let mut size = 0;
        let lines: Vec<_> = rest
            .iter()
            .take(BLOCK)
            .take_while(|line| {
                size += line.len() + 1;
                size <= 40960
            })
            .map(String::as_str)
            .collect();
        assert!(!lines.is_empty());
        let mut map = Bitmap::new(lines.len());
        for (i, line) in lines.iter().enumerate() {
            assert!(paths::plain(line));
            map.add(i, line.as_bytes());
        }
        let (front, frame) = paths::encode(&lines);
        put(&mut index, lines.len());
        index.push(front as u8);
        put(&mut index, frame.len());
        if partial {
            index.extend(Sha256::digest(&frame));
        }
        index.extend(pack(&map.encode()));
        if jp != Off {
            if jp == TwoLevel {
                let mut summary = [0u8; 64];
                for c in lines
                    .iter()
                    .flat_map(|s| s.chars())
                    .filter(|&c| japanese(c))
                {
                    let (byte, bit) = block_bit(c);
                    summary[byte] |= bit;
                }
                index.extend(summary);
            }
            index.extend(pack(&planes(&lines)));
        }
        data.extend(frame);
        rest = &rest[lines.len()..];
    }
    let mut image = Vec::new();
    put(&mut image, index.len());
    image.extend(index);
    if partial {
        image.extend(Sha256::digest(&image));
    }
    image.extend(data);
    if !partial {
        image.extend(Sha256::digest(&image));
    }
    image
}

fn masks(index: &mut &[u8], n: usize, jp: Japanese, q: &str) -> Option<Vec<u64>> {
    let mut result = if supported(q) {
        Bitmap::decode(&unpack(index)?, n)?.masks(q).collect()
    } else {
        skip(index)?;
        vec![u64::MAX; n.div_ceil(64)]
    };
    if jp != Off {
        let mut sig =
            if q.len() <= 64 && q.chars().all(|c| japanese(c) || c.is_ascii_alphanumeric()) {
                signature(q)
            } else {
                0
            };
        if jp == TwoLevel {
            let summary = take(index, 64)?;
            if sig != 0
                && q.chars().filter(|&c| japanese(c)).any(|c| {
                    let (byte, bit) = block_bit(c);
                    summary[byte] & bit == 0
                })
            {
                skip(index)?;
                return Some(vec![0; result.len()]);
            }
        }
        if sig == 0 {
            skip(index)?;
        } else {
            let bytes = unpack(index)?;
            while sig != 0 {
                let pos = sig.trailing_zeros() as usize * result.len();
                for (w, word) in result.iter_mut().enumerate() {
                    let j = 8 * (pos + w);
                    *word &= u64::from_le_bytes(bytes.get(j..j + 8)?.try_into().ok()?);
                }
                sig &= sig - 1;
            }
        }
    }
    Some(result)
}

struct Hit {
    entries: Vec<Entry>,
    bytes: usize,
    blocks: usize,
    total: usize,
}

fn load(path: &Path, root: &Path, q: &str, jp: Japanese, partial: bool) -> Result<Hit> {
    let mut file = File::open(path)?;
    let len = usize::try_from(file.metadata()?.len())?;
    ensure!((36..=64 * 1024 * 1024).contains(&len));
    let mut first = [0; 4];
    file.read_exact(&mut first)?;
    let index_len = u32::from_le_bytes(first) as usize;
    ensure!(index_len <= len - 36);
    let head = if partial { index_len + 36 } else { len };
    let mut bytes = vec![0; head];
    bytes[..4].copy_from_slice(&first);
    file.read_exact(&mut bytes[4..])?;
    let (body, tag) = bytes.split_at(head - 32);
    ensure!(Sha256::digest(body).as_slice() == tag);
    let mut index = &body[4..4 + index_len];
    let mut hit = Hit {
        entries: vec![],
        bytes: head,
        blocks: 0,
        total: 0,
    };
    let mut cursor = 4 + index_len;
    let mut gap = 0;
    let mut buf = Vec::new();
    while !index.is_empty() {
        let n = number(&mut index).context("count")?;
        ensure!((1..=BLOCK).contains(&n));
        let flag = take(&mut index, 1).context("flag")?[0];
        ensure!(flag <= 1);
        let front = flag == 1;
        let size = number(&mut index).context("frame")?;
        ensure!(size <= 65548 && cursor + size <= len - 32);
        let tag = take(&mut index, if partial { 32 } else { 0 }).context("tag")?;
        let mask = masks(&mut index, n, jp, q).context("bitmap")?;
        hit.total += 1;
        cursor += size;
        if mask.iter().all(|&b| b == 0) {
            gap += size;
            continue;
        }
        hit.blocks += 1;
        let mut frame = if partial {
            if gap != 0 {
                file.seek_relative(gap as i64)?;
                gap = 0;
            }
            buf.resize(size, 0);
            file.read_exact(&mut buf)?;
            hit.bytes += size;
            ensure!(Sha256::digest(&buf).as_slice() == tag);
            buf.as_slice()
        } else {
            &body[cursor - size..cursor]
        };
        let raw = unpack(&mut frame).context("LZ4")?;
        ensure!(frame.is_empty());
        paths::decode(&raw, n, front, |i, b| {
            if mask[i / 64] & (1 << (i % 64)) != 0 {
                let s = std::str::from_utf8(b).ok()?;
                if !paths::safe_relative(s) {
                    return None;
                }
                hit.entries.push(Entry::unknown(root.join(s)));
            }
            Some(())
        })
        .context("path decode")?;
    }
    ensure!(cursor == len - 32);
    Ok(hit)
}

fn rank(root: &Path, entries: Vec<Entry>, q: &str) -> SearchResultSet {
    let (results, err) = rank_search_results_uncached(
        &Arc::new(entries),
        q,
        root,
        100,
        false,
        true,
        true,
        Default::default(),
        Default::default(),
    );
    assert_eq!(err, None);
    results
}

fn check(a: &SearchResultSet, b: &SearchResultSet) {
    assert_eq!(a.total_match_count, b.total_match_count);
    assert_eq!(a.results.len(), b.results.len());
    for ((p, s), (q, t)) in a.results.iter().zip(&b.results) {
        assert_eq!(p.as_os_str(), q.as_os_str());
        assert_eq!(s.to_bits(), t.to_bits());
    }
}

pub fn run(root: &Path) -> Result<()> {
    for varied in [false, true] {
        let label = if varied { "varied" } else { "regular" };
        println!("dataset,{label}");
        measure(root, varied)?;
    }
    Ok(())
}

fn measure(root: &Path, varied: bool) -> Result<()> {
    let modes = [
        ("base", Off, false),
        ("partial", Off, true),
        ("jp", TwoLevel, false),
        ("both", TwoLevel, true),
        ("rows", Rows, true),
    ];
    let rows: Vec<_> = (0..100_000)
        .map(|i| {
            let dir = if i < 1000 { "資料xyz" } else { "画像" };
            let title = if i % 100 == 0 {
                "報告"
            } else if i % 2 == 1 {
                "設計"
            } else {
                "作業"
            };
            let ext = ["png", "rs", "txt", "dat"][i % 4];
            if varied {
                let id = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
                let words = [
                    "営業",
                    "経理",
                    "会議",
                    "東京",
                    "製品",
                    "検証",
                    "開発",
                    "議事録",
                    "見積",
                    "契約",
                    "大阪",
                    "集計",
                    "請求",
                    "管理",
                    "広報",
                    "月次",
                    "進捗",
                    "出荷",
                    "予算",
                    "発注",
                    "原稿",
                    "制作",
                    "在庫",
                    "人事",
                    "計画",
                    "社内",
                    "仕様",
                    "調査",
                    "注文",
                    "確認",
                    "試作",
                    "研修",
                ];
                let a = words[((id >> 32) & 31) as usize];
                let b = words[((id >> 48) & 31) as usize];
                return format!(
                    "project_{:04}{}{dir}_{title}_写真_{a}{b}_{id:016x}.{ext}",
                    i / 1000,
                    std::path::MAIN_SEPARATOR
                );
            }
            format!(
                "project_{:04}{}{dir}_{title}_写真_{i:05}.{ext}",
                i / 1000,
                std::path::MAIN_SEPARATOR
            )
        })
        .collect();
    for rep in 0..=5 {
        for j in 0..modes.len() {
            let (mode, jp, partial) = modes[(rep + j) % modes.len()];
            let start = Instant::now();
            let bytes = build(&rows, jp, partial);
            fs::write(root.join(mode), &bytes)?;
            if rep > 0 {
                println!(
                    "image,{mode},{},{:.3}",
                    bytes.len(),
                    start.elapsed().as_secs_f64() * 1000.
                );
            }
        }
    }
    for q in [
        "xyz", "png", "資料", "報告", "設計", "写真", "翻訳", "資料x",
    ] {
        let reference = rank(
            root,
            rows.iter().map(|p| Entry::unknown(root.join(p))).collect(),
            q,
        );
        for rep in 0..=10 {
            for j in 0..modes.len() {
                let (mode, jp, partial) = modes[(rep + j) % modes.len()];
                let path = root.join(mode);
                let start = Instant::now();
                let hit = load(&path, root, q, jp, partial)?;
                let count = hit.entries.len();
                let loaded = start.elapsed().as_secs_f64() * 1000.;
                let actual = rank(root, hit.entries, q);
                let elapsed = start.elapsed().as_secs_f64() * 1000.;
                check(&reference, &actual);
                if rep != 0 {
                    println!(
                        "query,{q},{mode},{},{},{},{count},{},{loaded:.3},{elapsed:.3}",
                        hit.bytes, hit.blocks, hit.total, actual.total_match_count
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;

    #[test]
    fn unicode_and_repeated_characters_are_verified_by_the_real_matcher() {
        let scratch = Scratch::new().unwrap();
        let root = &scratch.0;
        let rows: Vec<_> = [
            "ひらがな",
            "ひながら",
            "カタカナA",
            "カナa",
            "資料",
            "料資",
            "資料資料",
            "𠮷野",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let path = root.join("jp");
        fs::write(&path, build(&rows, TwoLevel, true)).unwrap();
        for q in [
            "ひら",
            "カナa",
            "ー",
            "資料",
            "資料資料",
            "𠮷",
            "資|料",
            "か\u{3099}",
        ] {
            let hit = load(&path, root, q, TwoLevel, true).unwrap();
            let reference = rank(
                root,
                rows.iter().map(|p| Entry::unknown(root.join(p))).collect(),
                q,
            );
            check(&reference, &rank(root, hit.entries, q));
        }
    }

    #[test]
    fn a_row_collision_does_not_force_a_payload_read() {
        let scratch = Scratch::new().unwrap();
        let root = &scratch.0;
        let path = root.join("collision");
        let line = "画像作業写真経理月次";
        assert_eq!(signature(line) & signature("資料"), signature("資料"));
        fs::write(&path, build(&[line.to_owned()], TwoLevel, true)).unwrap();
        assert_eq!(load(&path, root, "資料", TwoLevel, true).unwrap().blocks, 0);
    }

    #[test]
    fn partial_reads_preserve_sparse_results_and_check_selected_bytes() {
        let scratch = Scratch::new().unwrap();
        let root = &scratch.0;
        let rows: Vec<_> = (0..3000)
            .map(|i| format!("{}_{i}", if i == 1 { "資料xyz" } else { "写真" }))
            .collect();
        let path = root.join("sparse");
        let mut bytes = build(&rows, TwoLevel, true);
        std::fs::write(&path, &bytes).unwrap();
        for q in ["資料", "xyz", "資x", "資料x"] {
            let hit = load(&path, root, q, TwoLevel, true).unwrap();
            assert_eq!(hit.entries.len(), 1);
            assert_eq!(hit.blocks, 1);
            assert!(hit.bytes < bytes.len());
        }
        for q in ["!資料", "資|写", "^資料", "'xyz", "写真$", ""] {
            assert_eq!(
                load(&path, root, q, TwoLevel, true).unwrap().entries.len(),
                rows.len()
            );
        }
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(load(&path, root, "写真", TwoLevel, true).is_err());
        bytes[5] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert!(load(&path, root, "xyz", TwoLevel, true).is_err());
    }
}

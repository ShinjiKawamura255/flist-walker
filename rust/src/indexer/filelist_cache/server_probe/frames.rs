//! Exercise the production path codecs and both bitmaps, with flexible
//! boundaries so a deletion does not invalidate every following block.
use super::codec::pack;
use super::*;
use crate::{japanese_bitmap::JapaneseBitmap, path_bitmap::Bitmap};

#[derive(PartialEq, Eq)]
pub(super) struct Frame {
    bytes: usize,
    pub(super) data: Vec<u8>,
}

pub(super) fn encode_frame(text: &str) -> Result<Frame> {
    let lines: Vec<_> = text.lines().collect();
    ensure!(text.len() <= BLOCK_BYTES && lines.len() <= BLOCK && !lines.is_empty());
    let mut ascii = Bitmap::new(lines.len());
    let mut japanese = JapaneseBitmap::new(lines.len());
    for (i, line) in lines.iter().enumerate() {
        ensure!(paths::plain(line));
        ascii.add(i, line.as_bytes());
        japanese.add(i, line);
    }
    let (front, paths) = paths::encode(&lines);
    let mut data = vec![u8::from(front)];
    data.extend(pack(&ascii.encode()));
    data.extend(japanese.summary);
    data.extend(pack(&japanese.planes));
    data.extend(Sha256::digest(&paths));
    data.extend(paths);
    Ok(Frame {
        bytes: text.len(),
        data,
    })
}

pub(super) fn rebuild(text: &str, frames: &mut Vec<Arc<Frame>>) -> Result<()> {
    let (mut start, mut end, mut count) = (0, 0, 0);
    for row in text.split_inclusive('\n') {
        if count == BLOCK || end - start + row.len() > BLOCK_BYTES {
            frames.push(Arc::new(encode_frame(&text[start..end])?));
            start = end;
            count = 0;
        }
        end += row.len();
        count += 1;
    }
    if end != start {
        frames.push(Arc::new(encode_frame(&text[start..])?));
    }
    Ok(())
}

// Independently re-encode every output segment, including all reused maps.
pub(super) fn verify(out: &Output) -> Result<()> {
    if out.added + out.removed == 0 {
        ensure!(out.frames.is_empty());
        return Ok(());
    }
    let mut rest = out.text.as_str();
    for frame in &out.frames {
        let (block, tail) = rest.split_at(frame.bytes);
        ensure!(encode_frame(block)? == **frame, "incorrect frame or bitmap");
        rest = tail;
    }
    ensure!(rest.is_empty());
    Ok(())
}

// Same final text, frame boundaries and contiguous output on both sides.
// Include checking the previous plain bytes and copying the compressed data.
#[test]
#[ignore = "release, isolated cache reconstruction cost at one million rows"]
fn perf_server_frames() -> Result<()> {
    let mut share = Share::new(1000, 999, 0);
    let old = snapshot(&share)?;
    for percent in [1, 100] {
        share.percent = percent;
        let out = refresh(&share, &old, Mode::Reuse)?;
        let expected: Vec<_> = out
            .frames
            .iter()
            .flat_map(|f| f.data.iter().copied())
            .collect();
        for rep in 0..=5 {
            for i in 0..2 {
                let reuse = (rep + i) % 2 == 0;
                let start = Instant::now();
                let mut bytes = Vec::with_capacity(expected.len());
                let mut rest = out.text.as_str();
                for (n, f) in out.frames.iter().enumerate() {
                    let (s, tail) = rest.split_at(f.bytes);
                    rest = tail;
                    if let Some((_, prior)) = old
                        .blocks
                        .get(n)
                        .filter(|(r, _)| reuse && &old.text[r.clone()] == s)
                    {
                        bytes.extend_from_slice(&prior.data);
                    } else {
                        bytes.extend(encode_frame(s)?.data);
                    }
                }
                let ms = start.elapsed().as_secs_f64() * 1000.;
                ensure!(rest.is_empty() && bytes == expected);
                if rep > 0 {
                    println!("CACHE,{percent},{reuse},{ms:.3}");
                }
            }
        }
    }
    Ok(())
}

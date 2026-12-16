//! All lengths are checked before allocating. Raw, single and double LZ4
//! blocks use the number of intermediate bytes as a discriminator.
use lz4_flex::block::{compress, decompress_into};

const MAX: usize = 64 * 1024;

pub(super) fn put(dst: &mut Vec<u8>, n: usize) {
    dst.extend_from_slice(&(n as u32).to_le_bytes());
}

pub(super) fn take<'a>(src: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    let (item, tail) = src.split_at_checked(len)?;
    *src = tail;
    Some(item)
}

pub(super) fn number(src: &mut &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(take(src, 4)?.try_into().ok()?) as usize)
}

pub(super) fn pack(raw: &[u8]) -> Vec<u8> {
    debug_assert!(raw.len() <= MAX);
    let once = compress(raw);
    let twice = compress(&once);
    let mut best = (0, raw);
    if once.len() < raw.len() {
        best = (1, &once);
    }
    if once.len() <= MAX && twice.len() < best.1.len() {
        best = (once.len(), &twice);
    }
    let mut dst = Vec::new();
    for n in [raw.len(), best.0, best.1.len()] {
        put(&mut dst, n);
    }
    dst.extend_from_slice(best.1);
    dst
}

fn decompress(src: &[u8], len: usize) -> Option<Vec<u8>> {
    let mut dst = vec![0; len];
    (decompress_into(src, &mut dst).ok()? == len).then_some(dst)
}

fn frame<'a>(src: &mut &'a [u8]) -> Option<(usize, usize, &'a [u8])> {
    let size = number(src)?;
    let mid = number(src)?;
    let n = number(src)?;
    if size > MAX || mid > MAX || n > size {
        return None;
    }
    let data = take(src, n)?;
    Some((size, mid, data))
}

pub(super) fn skip(src: &mut &[u8]) -> Option<()> {
    frame(src).map(|_| ())
}

pub(super) fn unpack(src: &mut &[u8]) -> Option<Vec<u8>> {
    let (size, mid, data) = frame(src)?;
    match mid {
        0 => (data.len() == size).then(|| data.to_vec()),
        1 => decompress(data, size),
        _ => decompress(&decompress(data, mid)?, size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tc_237_checked_layers() {
        for data in [
            vec![3],
            vec![42; MAX],
            (0..1024)
                .flat_map(|i| format!("dir/image_{i:07}.jpg\n").into_bytes())
                .collect(),
        ] {
            let packed = pack(&data);
            assert_eq!(unpack(&mut packed.as_slice()).unwrap(), data);
            assert!(unpack(&mut &packed[..packed.len() - 1]).is_none());
        }
        assert!(unpack(&mut &[0xff; 16][..]).is_none());
    }
}

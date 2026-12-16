// Apple libcompression, raw LZ4 blocks. Only buffers generated and verified
// inside the benchmark process reach this decoder.
use std::ptr::null_mut;
const LZ4_RAW: u32 = 0x101;

#[link(name = "compression")]
extern "C" {
    fn compression_encode_buffer(
        dst: *mut u8,
        capacity: usize,
        src: *const u8,
        len: usize,
        scratch: *mut u8,
        algorithm: u32,
    ) -> usize;
    fn compression_decode_buffer(
        dst: *mut u8,
        capacity: usize,
        src: *const u8,
        len: usize,
        scratch: *mut u8,
        algorithm: u32,
    ) -> usize;
}

fn encode(src: &[u8]) -> Vec<u8> {
    let mut dst = vec![0; src.len() + src.len() / 255 + 64];
    // SAFETY: non-overlapping buffers of the indicated lengths; the library
    // owns scratch storage when passed NULL.
    let n = unsafe {
        compression_encode_buffer(
            dst.as_mut_ptr(),
            dst.len(),
            src.as_ptr(),
            src.len(),
            null_mut(),
            LZ4_RAW,
        )
    };
    assert!(n > 0);
    dst.truncate(n);
    dst
}

fn decode(src: &[u8], size: usize) -> Vec<u8> {
    let mut dst = vec![0; size];
    // SAFETY: as in encode, both slices are alive for the entire call.
    let n = unsafe {
        compression_decode_buffer(
            dst.as_mut_ptr(),
            dst.len(),
            src.as_ptr(),
            src.len(),
            null_mut(),
            LZ4_RAW,
        )
    };
    assert_eq!(n, size);
    dst
}

pub fn put(dst: &mut Vec<u8>, n: usize) {
    dst.extend_from_slice(&u32::try_from(n).unwrap().to_le_bytes());
}
pub fn take<'a>(src: &mut &'a [u8], n: usize) -> &'a [u8] {
    let (head, tail) = src.split_at(n);
    *src = tail;
    head
}
pub fn number(src: &mut &[u8]) -> usize {
    u32::from_le_bytes(take(src, 4).try_into().unwrap()) as usize
}

// Per block: raw length, intermediate length (0=raw, 1=single), stored length.
pub fn pack(raw: &[u8]) -> Vec<u8> {
    let once = encode(raw);
    let twice = encode(&once);
    let (mid, payload) = [
        (0, raw),
        (1, once.as_slice()),
        (once.len(), twice.as_slice()),
    ]
    .into_iter()
    .min_by_key(|(_, b)| b.len())
    .unwrap();
    let mut out = Vec::new();
    for n in [raw.len(), mid, payload.len()] {
        put(&mut out, n);
    }
    out.extend_from_slice(payload);
    out
}
pub fn unpack(mut src: &[u8]) -> Vec<u8> {
    let size = number(&mut src);
    let mid = number(&mut src);
    let len = number(&mut src);
    assert_eq!(len, src.len());
    match mid {
        0 => src.to_vec(),
        1 => decode(src, size),
        _ => decode(&decode(src, mid), size),
    }
}

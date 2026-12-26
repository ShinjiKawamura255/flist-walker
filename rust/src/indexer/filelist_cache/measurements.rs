//! Reproducible release probes. No experimental encoding reaches disk.
use super::*;
use crate::indexer::tests::TempDir;
use std::time::Instant;

fn fixture(shape: &str, n: usize) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for i in 0..n {
        let a = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
        let b = (a ^ (a >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        match shape {
            "photos" => writeln!(out, "archive/2025/{:05}/IMG_{i:08}.raw", i / 256),
            "mixed" if i % 3 == 0 => writeln!(
                out,
                "開発/資料/{}/第{}章/集計表_{i:08}.xlsx",
                a % 128,
                i % 23
            ),
            "mixed" => writeln!(out, "repo/{}/src/lib_{:x}/item_{i:07}.rs", a % 97, b % 139),
            _ => writeln!(out, "store/{:02x}/{a:016x}{b:016x}.bin", b % 256),
        }
        .unwrap();
    }
    out.replace('/', std::path::MAIN_SEPARATOR_STR)
}

fn median(mut f: impl FnMut()) -> u128 {
    f();
    let mut times = [0; 5];
    for t in &mut times {
        let start = Instant::now();
        f();
        *t = start.elapsed().as_micros();
    }
    times.sort_unstable();
    times[2]
}

struct Candidate {
    bytes: Vec<u8>,
    sizes: Vec<usize>,
}
impl Candidate {
    fn pack(src: &[u8], layers: usize) -> Self {
        let mut encoded: Vec<Vec<u8>> = Vec::with_capacity(layers);
        let mut sizes = Vec::with_capacity(layers);
        let mut best = src.len();
        let mut selected = 0;
        for depth in 1..=layers {
            let input = encoded.last().map_or(src, Vec::as_slice);
            if input.len() > 65536 {
                break;
            }
            sizes.push(input.len());
            let data = lz4_flex::block::compress(input);
            // The current header covers two layers. Allow a u32 for each
            // additional intermediate length and no versioning overhead.
            let stored = data.len() + 4 * depth.saturating_sub(2);
            encoded.push(data);
            if stored < best {
                selected = depth;
                best = stored;
            }
        }
        sizes.truncate(selected);
        let bytes = if selected == 0 {
            src.to_vec()
        } else {
            encoded.swap_remove(selected - 1)
        };
        Self { bytes, sizes }
    }
    fn size(&self) -> usize {
        12 + self.bytes.len() + 4 * self.sizes.len().saturating_sub(2)
    }
}

#[test]
#[ignore = "release-only adaptive compression trade-off"]
fn perf_filelist_lz4_layers() {
    for shape in ["photos", "mixed", "opaque"] {
        let text = fixture(shape, 100_000);
        let mut groups = Vec::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let rows: Vec<_> = rest
                .lines()
                .take(BLOCK)
                .scan(0, |n, line| {
                    *n += line.len() + 1;
                    (*n <= BLOCK_BYTES).then_some(line)
                })
                .collect();
            let len: usize = rows.iter().map(|s| s.len() + 1).sum();
            let (dict, front) = paths::candidates(&rows);
            let (ascii, jp) = encoder::bitmap_inputs(&rows);
            let mut inputs = vec![dict, front, ascii];
            if let Some(jp) = jp {
                inputs.push(jp.planes);
            }
            groups.push(inputs);
            rest = &rest[len..];
        }
        for layers in 1..=4 {
            let encode = median(|| {
                for input in groups.iter().flatten() {
                    std::hint::black_box(Candidate::pack(input, layers));
                }
            });
            let mut selected = Vec::new();
            let mut total = 0;
            for group in &groups {
                let options: Vec<_> = group
                    .iter()
                    .map(|raw| Candidate::pack(raw, layers))
                    .collect();
                let path = usize::from(options[1].size() * 100 <= options[0].size() * 95);
                for (i, item) in options.into_iter().enumerate() {
                    if i < 2 && i != path {
                        continue;
                    }
                    let raw = &group[i];
                    if layers == 2 {
                        assert_eq!(item.size(), codec::pack(raw).len());
                    }
                    total += item.size();
                    selected.push((raw, item));
                }
            }
            let decode = median(|| {
                for (expected, item) in &selected {
                    let mut data = item.bytes.clone();
                    for n in item.sizes.iter().rev() {
                        data = lz4_flex::block::decompress(&data, *n).unwrap();
                    }
                    assert_eq!(data, **expected);
                }
            });
            eprintln!(
                "layers={layers} shape={shape} bytes={total} encode_us={encode} decode_us={decode}"
            );
        }
    }
}

#[test]
#[ignore = "release-only local FileList block throughput"]
fn perf_filelist_serial_pipeline() {
    parallel::serial_for_test(measure_pipeline);
}

#[test]
#[ignore = "release-only local FileList block throughput"]
fn perf_filelist_block_pipeline() {
    measure_pipeline();
}

fn measure_pipeline() {
    let tmp = TempDir::new("cache-pipeline");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    with_test_dir(&root.join("private"), || {
        for n in [10_000, 100_000, 1_000_000] {
            let text = fixture("mixed", n);
            fs::write(&list, &text).unwrap();
            let kinds: Vec<_> = (0..n).map(|i| 1 + (i % 5) as u8).collect();
            let input = text.as_bytes();
            let threads = parallel::pool().map_or(1, rayon::ThreadPool::current_num_threads);
            let create = median(|| {
                let mut generator = Generator::default();
                let mut buf = String::new();
                for (i, row) in text.split_inclusive('\n').enumerate() {
                    buf.push_str(row);
                    generator
                        .flush(&list, &mut buf, &kinds[..=i], false, &|| false)
                        .unwrap();
                }
                generator
                    .flush(&list, &mut buf, &kinds, true, &|| false)
                    .unwrap();
                assert!(buf.is_empty());
                assert_eq!(generator.finish(&kinds).unwrap().size, input.len());
            });
            let build = median(|| {
                let image = encoder::build_with_kinds(
                    &list,
                    [0; 32],
                    input,
                    &|| false,
                    Some(Reuse::default()),
                    &kinds,
                )
                .unwrap();
                std::hint::black_box(image);
            });
            publish_inner(&list, input, &|| false, None, None, &kinds).unwrap();
            let read = median(|| {
                let hit = load(&list, &root, None, &|| false).unwrap().unwrap();
                assert_eq!(hit.row_count(), n);
                assert_eq!(hit.kinds, kinds);
            });
            eprintln!(
                "rows={n} threads={threads} create_us={create} build_us={build} read_us={read}"
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn tc_237_cached_dictionary_rows_keep_exact_root_spelling() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let roots = ["", ".", "dir", "./dir/", "/", "/資料", "/資料//"].map(Path::new);
    let non_utf8 = Path::new(OsStr::from_bytes(b"/dir/\xff"));
    for portable in [false, true] {
        let last = if portable { r"sub\二" } else { "sub/二" };
        let rows = ["sub/skip", "sub/one", last];
        let (dict, _) = paths::candidates(&rows);
        let mut decoded = Vec::new();
        paths::decode(&dict, rows.len(), false, |_, bytes| {
            decoded.push((std::str::from_utf8(bytes).ok()?.to_owned(), 1));
            Some(())
        })
        .unwrap();
        let hit = Hit::test_rows(decoded.into_iter(), portable);
        for root in roots.into_iter().chain([non_utf8]) {
            // Path equality would overlook changes to repeated separators.
            let expected = ["sub/one", "sub/二"].map(|name| root.join(name).into_os_string());
            let actual = hit.paths_from(root, 1).map(PathBuf::into_os_string);
            assert!(actual.eq(expected), "{root:?} portable={portable}");
        }
    }
}

#[test]
fn tc_237_cached_rows_keep_bounded_path_storage_and_suffix_order() {
    fn storage(hit: &Hit) -> (usize, usize) {
        let largest = hit
            .blocks
            .iter()
            .map(|block| block.text.len())
            .max()
            .unwrap();
        let positions = hit
            .blocks
            .iter()
            .map(|block| std::mem::size_of_val(block.offsets.as_slice()))
            .sum();
        (largest, positions)
    }

    let tmp = TempDir::new("cache-suffix");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let count = 24_037;
    let text = fixture("mixed", count);
    let kinds: Vec<_> = (0..count).map(|i| (i % 6) as u8).collect();
    fs::write(&list, &text).unwrap();
    with_test_dir(&root.join("profile"), || {
        publish_inner(&list, text.as_bytes(), &|| false, None, None, &kinds).unwrap();
        let hit = load(&list, &root, None, &|| false).unwrap().unwrap();
        assert_eq!(hit.row_count(), count);
        for start in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, count - 1, count] {
            let expected = text
                .lines()
                .zip(&kinds)
                .skip(start)
                .map(|(s, &code)| (root.join(s), crate::entry::EntryKind::filelist_hint(code)));
            assert!(hit.rows_from(&root, start).eq(expected), "{start}");
        }
        let longest = text.lines().map(str::len).max().unwrap();
        assert!(hit.fits_relative_limit(longest, &|| false).unwrap());
        assert!(!hit.fits_relative_limit(longest - 1, &|| false).unwrap());
        let (largest, positions) = storage(&hit);
        assert!(
            largest <= BLOCK_BYTES,
            "retained one path string of {largest} bytes"
        );
        assert!(
            positions <= 3 * count,
            "retained {positions} bytes of row positions"
        );
    });
}

#[test]
fn tc_237_ordered_blocks_match_serial_and_cancel_before_publication() {
    let tmp = TempDir::new("block-order");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let text = fixture("mixed", 24_000);
    fs::write(&list, &text).unwrap();
    let kinds: Vec<_> = (0..24_000).map(|i| (i % 6) as u8).collect();
    let build = || {
        encoder::build_with_kinds(&list, [0; 32], text.as_bytes(), &|| false, None, &kinds)
            .unwrap()
            .finish(Stamp::Content([1; 32]), &|| false)
            .unwrap()
    };
    let serial = parallel::serial_for_test(build);
    assert_eq!(serial, build());
    with_test_dir(&root.join("profile"), || {
        publish_inner(&list, text.as_bytes(), &|| false, None, None, &kinds).unwrap();
        for query in [None, Some("item"), Some("資料")] {
            let load_rows = || load(&list, &root, query, &|| false).unwrap().unwrap();
            let baseline = parallel::serial_for_test(load_rows);
            let result = load_rows();
            assert!(result.row_count() > 0);
            assert_eq!(result.blocks, baseline.blocks);
            assert_eq!(result.kinds, baseline.kinds);
        }
        let calls = std::cell::Cell::new(0);
        let before = fs::read(location(&list).unwrap()).unwrap();
        let result = publish_inner(
            &list,
            text.as_bytes(),
            &|| {
                calls.set(calls.get() + 1);
                calls.get() > 12
            },
            None,
            None,
            &kinds,
        );
        assert!(matches!(result, Err(CacheSkip::Canceled)));
        assert_eq!(before, fs::read(location(&list).unwrap()).unwrap());
    });
}

#[test]
fn tc_237_failed_batch_replays_the_exact_text_and_cancellation_stops() {
    let list = Path::new("FileList.txt");
    let original = fixture("mixed", 40_000);
    let kinds = vec![1; 40_000];
    let mut generator = Generator::default();
    let mut text = original.clone();
    generator
        .flush(list, &mut text, &kinds, false, &|| false)
        .unwrap();
    assert!(text.len() < original.len());
    let tail = format!("good\n{}\n", "x".repeat(4097));
    text.push_str(&tail);
    let mut kinds = kinds;
    kinds.extend([1, 1]);
    generator
        .flush(list, &mut text, &kinds, true, &|| false)
        .unwrap();
    assert!(generator.finish(&kinds).is_none());
    assert_eq!(text, original.clone() + &tail);
    let calls = std::cell::Cell::new(0);
    let mut generator = Generator::default();
    let mut text = original;
    let err = generator
        .flush(list, &mut text, &kinds, true, &|| {
            calls.set(calls.get() + 1);
            calls.get() == parallel::BATCH + 4
        })
        .unwrap_err();
    assert!(err.to_string().contains("canceled"));
}

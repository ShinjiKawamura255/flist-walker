use super::*;
use crate::indexer::tests::TempDir;

fn with_list(label: &str, run: impl FnOnce(PathBuf, PathBuf, String) -> Result<()>) -> Result<()> {
    let tmp = TempDir::new(label);
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let source = fixture(12);
    fs::write(&list, &source)?;
    with_test_dir(&root.join("private"), || {
        NO_VERSION.set(true);
        run(root, list, source)
    })
}

#[test]
fn same_size_edit_outside_header_must_override_a_warm_hit() -> Result<()> {
    with_list("share-edit", |root, list, source| {
        seed(&list, source.as_bytes())?;
        assert!(load(&list, &root, None, &|| false)?.is_none());
        let mut source_file = Source::open(&list)?;
        let hit = probe(&mut source_file, Mode::Overlap, Some("改訂"), &|| false)?;
        assert!(hit.reused);
        assert_eq!(hit.total, 12000);
        assert_eq!(hit.paths.len(), 1);
        assert_eq!(source_file.bytes, source.len());

        let modified = list.metadata()?.modified()?;
        let edited = source.replacen("資料_00623", "改訂_00623", 1);
        assert_ne!(source, edited);
        assert_eq!(source.len(), edited.len());
        fs::write(&list, &edited)?;
        fs::File::options()
            .write(true)
            .open(&list)?
            .set_modified(modified)?;
        let mut source_file = Source::open(&list)?;
        let miss = probe(&mut source_file, Mode::Overlap, Some("改訂"), &|| false)?;
        assert!(!miss.reused);
        assert_eq!(
            miss.paths,
            crate::indexer::parse_filelist(&list, &root, true, true)?
        );
        assert!(miss.paths.iter().any(|p| p.ends_with("改訂_00623.xlsx")));
        assert_eq!(source_file.bytes, edited.len());
        Ok(())
    })
}

#[test]
fn identical_samples_and_metadata_cannot_validate_an_unread_gap() -> Result<()> {
    let tmp = TempDir::new("share-samples");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let mut source = fixture(100);
    fs::write(&list, &source)?;
    with_test_dir(&root.join("private"), || {
        NO_VERSION.set(true);
        seed(&list, source.as_bytes())?;
        let before = Observation::of(&fs::File::open(&list)?)?;
        // Includes the management header, middle, end, and 16 other windows.
        let step = (source.len() - CHUNK) / 18;
        assert!(step > CHUNK);
        let sample = |data: &[u8]| {
            let mut hash = Sha256::new();
            for i in 0..=18 {
                let start = (data.len() - CHUNK) * i / 18;
                hash.update(&data[start..start + CHUNK]);
            }
            hash.finalize()
        };
        let old = sample(source.as_bytes());
        let at = source
            .match_indices("資料_00623")
            .map(|(i, _)| i)
            .find(|&i| i >= CHUNK && i + "資料".len() <= step)
            .unwrap();
        source.replace_range(at..at + "資料".len(), "改訂");
        fs::write(&list, &source)?;
        fs::File::options()
            .write(true)
            .open(&list)?
            .set_modified(before.modified)?;
        assert_eq!(sample(&fs::read(&list)?), old);
        let mut input = Source::open(&list)?;
        assert_eq!(input.before, before);
        let read = probe(&mut input, Mode::Directory, Some("改訂"), &|| false)?;
        assert!(!read.reused);
        assert_eq!(input.bytes, source.len());
        assert!(read.paths.iter().any(|p| p.ends_with("改訂_00623.xlsx")));
        Ok(())
    })
}

#[test]
fn proof_must_be_current_at_both_ends_and_cover_settings() -> Result<()> {
    with_list("share-proof", |root, list, source| {
        seed(&list, source.as_bytes())?;
        let good = Some(Sha256::digest(source.as_bytes()).into());
        for (first, last, accepted) in [
            (good, good, true),
            (None, None, false),
            (None, good, false),
            (good, None, false),
            (good, Some([1; 32]), false),
            (Some([1; 32]), good, false),
        ] {
            let mut file = Source::open(&list)?;
            file.proof = [first, last];
            let result = probe(&mut file, Mode::Proof, None, &|| false)?;
            assert_eq!(file.bytes, if accepted { 0 } else { source.len() });
            assert_eq!(result.paths.len(), 12000);
            assert_eq!(
                result.paths,
                crate::indexer::parse_filelist(&list, &root, true, true)?
            );
        }
        let settings = source.replace("Interval=24h", "Interval=48h");
        fs::write(&list, &settings)?;
        let mut file = Source::open(&list)?;
        file.proof = [Some(Sha256::digest(settings.as_bytes()).into()); 2];
        let result = probe(&mut file, Mode::Proof, None, &|| false)?;
        assert!(!result.reused);
        assert_eq!(file.bytes, settings.len());
        Ok(())
    })
}

#[test]
fn rejected_partial_reads_cancel_or_disconnect_do_not_publish() -> Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    for mode in [Mode::Overlap, Mode::StreamingOverlap] {
        with_list("share-errors", |_, list, source| {
            seed(&list, source.as_bytes())?;
            let cache_path = location(&list).unwrap();
            let saved = fs::read(&cache_path)?;
            let owner = std::thread::current().id();
            for disconnect in [false, true] {
                let seen = AtomicBool::new(false);
                let interrupted = AtomicBool::new(false);
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut file = Source::open(&list)?;
                file.on_read = Some(Box::new(|n| {
                    assert_eq!(n, CHUNK);
                    while !seen.load(Relaxed) && Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                    interrupted.store(true, Relaxed);
                    if disconnect {
                        return Err(io::ErrorKind::ConnectionReset.into());
                    }
                    Ok(())
                }));
                let result = probe(&mut file, mode, None, &|| {
                    if std::thread::current().id() != owner {
                        seen.store(true, Relaxed);
                        while !interrupted.load(Relaxed) && Instant::now() < deadline {
                            std::thread::yield_now();
                        }
                    }
                    interrupted.load(Relaxed) && !disconnect
                });
                assert!(seen.load(Relaxed) && interrupted.load(Relaxed));
                assert!(result.is_err());
                assert!(Instant::now() < deadline);
                assert_eq!(file.bytes, CHUNK);
                assert_eq!(fs::read(&cache_path)?, saved);
            }
            let mut file = Source::open(&list)?;
            assert!(probe(&mut file, mode, None, &|| false)?.reused);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn speculative_decoder_failure_is_contained_and_the_next_read_can_retry() -> Result<()> {
    with_list("share-panic", |_, list, original| {
        seed(&list, original.as_bytes())?;
        let owner = std::thread::current().id();
        let mut input = Source::open(&list)?;
        let rejected = probe(&mut input, Mode::StreamingOverlap, None, &|| {
            assert_eq!(
                owner,
                std::thread::current().id(),
                "injected decoder failure"
            );
            false
        });
        assert!(rejected.is_err());
        assert_eq!(fs::read(&list)?, original.as_bytes());
        let retry = probe(
            &mut Source::open(&list)?,
            Mode::StreamingOverlap,
            None,
            &|| false,
        )?;
        assert!(retry.reused);
        assert_eq!(retry.paths.len(), 12000);
        Ok(())
    })
}

#[test]
fn tc_237_sparse_directory_probe_retains_only_selected_path_storage() -> Result<()> {
    with_list("share-sparse-paths", |_, list, source| {
        seed(&list, source.as_bytes())?;
        let (data, hit) = candidate(
            &mut Source::open(&list)?,
            Mode::Directory,
            Some("改訂"),
            &|| false,
        )?;
        let hit = hit.context("expected a sparse cache hit")?;
        assert_eq!(data.len(), source.len());
        assert_eq!(hit.row_count(), 1);
        let block = &hit.blocks[0];
        assert!(block.text.capacity() < BLOCK_BYTES / 2);
        assert!(block.offsets.capacity() < BLOCK / 2);
        Ok(())
    })
}

#[test]
fn directory_only_uses_verified_text_and_never_reads_a_path_frame() -> Result<()> {
    with_list("share-index-only", |_, list, source| {
        seed(&list, source.as_bytes())?;
        let image = fs::read(location(&list).unwrap())?;
        let [frames, ascii, jp] = test_sections(&image);
        for query in [
            None,
            Some("改訂"),
            Some("資料"),
            Some("623"),
            Some("missing"),
            Some("!資料"),
        ] {
            let reference = probe(&mut Source::open(&list)?, Mode::Serial, query, &|| false)?;
            let mut input = Source::open(&list)?;
            let direct = probe(&mut input, Mode::Directory, query, &|| false)?;
            assert_eq!(input.bytes, source.len());
            let map_bytes = match query {
                Some("623" | "missing") => ascii.len(),
                Some("改訂" | "資料") => jp.len(),
                _ => 0,
            };
            assert_eq!(CACHE_BYTES.get(), frames.start + map_bytes);
            assert!(reference.reused && direct.reused);
            assert_eq!(direct.paths, reference.paths);
            assert_eq!(direct.total, reference.total);
        }
        Ok(())
    })
}

#[test]
fn atomic_swap_growth_and_truncation_reject_the_entire_result() -> Result<()> {
    with_list("share-swap", |root, list, original| {
        seed(&list, original.as_bytes())?;
        for (i, mode) in [
            Mode::Serial,
            Mode::Overlap,
            Mode::Directory,
            Mode::Streaming,
            Mode::StreamingOverlap,
        ]
        .into_iter()
        .enumerate()
        {
            for change in ["short", "grow", "swap"] {
                fs::write(&list, &original)?;
                let modified = list.metadata()?.modified()?;
                let replaced = root.join(format!("previous-{i}"));
                let mut fired = false;
                let mut file = Source::open(&list)?;
                file.on_read = Some(Box::new(|size| {
                    if size == CHUNK {
                        fired = true;
                        match change {
                            "short" => {
                                fs::File::options().write(true).open(&list)?.set_len(8192)?
                            }
                            "grow" => fs::File::options()
                                .write(true)
                                .open(&list)?
                                .set_len(original.len() as u64 + 1)?,
                            _ => {
                                fs::rename(&list, &replaced)?;
                                fs::write(&list, original.replacen("改訂", "前回", 1))?;
                                fs::File::options()
                                    .write(true)
                                    .open(&list)?
                                    .set_modified(modified)?;
                            }
                        }
                    }
                    Ok(())
                }));
                let read = probe(&mut file, mode, Some("改訂"), &|| false);
                drop(file);
                assert!(fired && read.is_err(), "{mode:?}/{change}");
                assert_eq!(
                    list.metadata()?.len(),
                    match change {
                        "grow" => original.len() as u64 + 1,
                        "short" => 8192,
                        _ => original.len() as u64,
                    }
                );
                if change == "swap" {
                    let mut retry = Source::open(&list)?;
                    let got = probe(&mut retry, mode, Some("前回"), &|| false)?;
                    assert!(
                        !got.reused && got.paths.iter().any(|p| p.ends_with("前回_00000.xlsx"))
                    );
                }
            }
        }
        Ok(())
    })
}

#[test]
fn damaged_cache_miss_or_invalid_source_never_returns_partial_candidates() -> Result<()> {
    with_list("share-damaged", |root, list, source| {
        let expected = crate::indexer::parse_filelist(&list, &root, true, true)?;
        for mode in [
            Mode::Buffered,
            Mode::Overlap,
            Mode::Directory,
            Mode::Streaming,
            Mode::StreamingOverlap,
        ] {
            let mut input = Source::open(&list)?;
            let result = probe(&mut input, mode, None, &|| false)?;
            assert!(!result.reused);
            assert_eq!(result.paths, expected);
            assert_eq!(input.bytes, source.len());
        }
        seed(&list, source.as_bytes())?;
        let path = location(&list).unwrap();
        let mut image = fs::read(&path)?;
        let last_path = test_sections(&image)[0].end - 1;
        for pos in [8, 44, last_path] {
            let damaged_frame = pos == last_path;
            image[pos] ^= 1;
            fs::write(&path, &image)?;
            for mode in [
                Mode::Serial,
                Mode::Overlap,
                Mode::Directory,
                Mode::Streaming,
                Mode::StreamingOverlap,
            ] {
                let mut input = Source::open(&list)?;
                let read = probe(&mut input, mode, None, &|| false)?;
                assert_eq!(read.reused, mode == Mode::Directory && damaged_frame);
                assert_eq!(read.paths, expected);
                // A broken index is rejected before hashing the source. If a
                // required frame fails, streaming readers have no copy left.
                let reread =
                    damaged_frame && matches!(mode, Mode::Streaming | Mode::StreamingOverlap);
                let passes = if reread { 2 } else { 1 };
                assert_eq!(input.bytes, source.len() * passes, "{mode:?} at {pos}");
            }
            image[pos] ^= 1;
        }
        fs::write(&path, &image)?;
        let mut bad = source.into_bytes();
        for byte in [0xff, 0] {
            *bad.last_mut().unwrap() = byte;
            fs::write(&list, &bad)?;
            for mode in [
                Mode::Text,
                Mode::Directory,
                Mode::Overlap,
                Mode::Streaming,
                Mode::StreamingOverlap,
            ] {
                let mut input = Source::open(&list)?;
                assert!(probe(&mut input, mode, Some("改訂"), &|| false).is_err());
            }
        }
        Ok(())
    })
}

#[test]
fn separate_profiles_and_stale_headers_cannot_authorize_updates() -> Result<()> {
    use crate::indexer::auto::{run, Action};
    let tmp = TempDir::new("share-peers");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let source = fixture(12);
    fs::write(&list, &source)?;
    let a = root.join("client-a");
    let b = root.join("client-b");
    let mut decisions = Vec::new();
    for client in [&a, &b] {
        with_test_dir(client, || -> Result<()> {
            NO_VERSION.set(true);
            let cold = probe(&mut Source::open(&list)?, Mode::Directory, None, &|| false)?;
            assert!(!cold.reused);
            seed(&list, source.as_bytes())?;
            assert!(probe(&mut Source::open(&list)?, Mode::Directory, None, &|| false)?.reused);
            let info = run(&list, client, Action::Permit(true), &|| false)?.info;
            assert!(info.enabled && info.approved && !info.paused);
            let builds = BUILDS.get();
            assert!(load(&list, &root, Some("改訂"), &|| false)?.is_some());
            let checked = run(&list, client, Action::Inspect, &|| false)?.info;
            assert_eq!(info, checked);
            assert_eq!(BUILDS.get(), builds, "do not rebuild on every inspection");
            decisions.push(info);
            Ok(())
        })?;
    }

    let changed = source.replace("資料_00024", "更新_00024");
    assert_eq!(changed.len(), source.len());
    let modified = list.metadata()?.modified()?;
    fs::write(&list, &changed)?;
    fs::File::options()
        .write(true)
        .open(&list)?
        .set_modified(modified)?;
    for (client, expected) in [&a, &b].into_iter().zip(decisions) {
        with_test_dir(client, || -> Result<()> {
            NO_VERSION.set(true);
            let hit = probe(
                &mut Source::open(&list)?,
                Mode::Directory,
                Some("更新"),
                &|| false,
            )?;
            assert!(!hit.reused);
            assert_eq!(
                hit.paths
                    .iter()
                    .filter(|p| p.ends_with("更新_00024.xlsx"))
                    .count(),
                12
            );
            assert!(load(&list, &root, Some("更新"), &|| false)?.is_none());
            let update = run(
                &list,
                client,
                Action::Update {
                    now: true,
                    expected,
                },
                &|| false,
            )?;
            assert!(!update.refresh);
            let info = run(&list, client, Action::Inspect, &|| false)?.info;
            assert!(info.enabled && info.paused && info.approved);
            assert_eq!(info.hours, 24);
            assert_eq!(fs::read(&list)?, changed.as_bytes());
            Ok(())
        })?;
    }
    Ok(())
}

// Negative control. The server returns the *old* first block, then an editor
// changes only those bytes. No digest computed by this read can see that edit.
#[test]
fn rewriting_an_already_read_region_is_indistinguishable_until_reopen() -> Result<()> {
    use std::io::Write;
    with_list("share-late-edit", |_, list, original| {
        seed(&list, original.as_bytes())?;
        let time = list.metadata()?.modified()?;
        let mut file = Source::open(&list)?;
        file.on_read = Some(Box::new(|n| {
            if n == CHUNK {
                let mut editor = fs::File::options().write(true).open(&list)?;
                editor.seek(SeekFrom::Start(original.find("改訂").unwrap() as u64))?;
                editor.write_all("変更".as_bytes())?;
                drop(editor);
                fs::File::options()
                    .write(true)
                    .open(&list)?
                    .set_modified(time)?;
            }
            Ok(())
        }));
        let (seen, digest) = file.snapshot(true, &|| false)?;
        assert_eq!(seen, original.as_bytes());
        assert_eq!(digest, checksum(&seen, &|| false).unwrap());
        assert_eq!(Observation::of(&fs::File::open(&list)?)?, file.before);
        assert_ne!(seen, fs::read(&list)?);
        let retry = probe(
            &mut Source::open(&list)?,
            Mode::Directory,
            Some("変更"),
            &|| false,
        )?;
        assert!(!retry.reused);
        assert!(retry.paths.iter().any(|p| p.ends_with("変更_00000.xlsx")));
        Ok(())
    })
}

#[test]
fn nested_lists_and_noncanonical_text_use_the_existing_interpretation() -> Result<()> {
    let tmp = TempDir::new("share-child");
    let root = tmp.path().canonicalize()?;
    let list = root.join("filelist.txt");
    let sep = std::path::MAIN_SEPARATOR;
    let folder = root.join("child");
    fs::create_dir(&folder)?;
    let source = format!(
        "child{sep}FileList.txt\nchild{sep}old.txt\n{}",
        server_probe::rows(0, 12000, false)
    );
    fs::write(&list, &source)?;
    fs::File::options()
        .write(true)
        .open(&list)?
        .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))?;
    fs::write(folder.join("FileList.txt"), "new.txt\n")?;
    with_test_dir(&root.join("private"), || {
        NO_VERSION.set(true);
        seed(&list, source.as_bytes())?;
        let result = probe(
            &mut Source::open(&list)?,
            Mode::Directory,
            Some("new"),
            &|| false,
        )?;
        assert!(result.reused);
        assert!(result.paths.contains(&folder.join("new.txt")));
        assert!(!result.paths.contains(&folder.join("old.txt")));
        assert_eq!(
            result.paths,
            crate::indexer::build_entries_from_filelist_hierarchy(
                &list,
                &root,
                true,
                true,
                || false
            )?
        );
        fs::write(
            &list,
            "\u{feff}# note\r\n'資料.txt'\r\n資料.txt\r\n未完了.txt",
        )?;
        let result = probe(&mut Source::open(&list)?, Mode::Directory, None, &|| false)?;
        assert!(!result.reused);
        assert_eq!(
            result.paths,
            [root.join("資料.txt"), root.join("未完了.txt")]
        );
        Ok(())
    })
}

#[test]
fn streaming_reuses_only_after_eof_and_rereads_on_a_digest_miss() -> Result<()> {
    with_list("share-stream", |root, list, original| {
        seed(&list, original.as_bytes())?;
        for changed in [false, true] {
            if changed {
                fs::write(&list, original.replace("資料_00998", "追記_00998"))?;
            }
            let paths = crate::indexer::parse_filelist(&list, &root, true, true)?;
            for mode in [Mode::Streaming, Mode::StreamingOverlap] {
                let mut file = Source::open(&list)?;
                let output = probe(&mut file, mode, None, &|| false)?;
                assert_eq!(output.reused, !changed);
                assert_eq!(
                    file.bytes,
                    original.len() * if changed { 2 } else { 1 },
                    "{mode:?}"
                );
                assert_eq!(output.paths, paths);
            }
        }
        Ok(())
    })
}

#[test]
fn tc_237_content_cache_verifies_before_emitting_and_recovers_from_corruption() -> Result<()> {
    use crate::indexer::{parse_filelist, parse_filelist_stream};
    with_list("content-verify", |root, list, source| {
        let paths = parse_filelist(&list, &root, true, true)?;
        publish(&list, source.as_bytes(), &|| false).unwrap();
        let slot = location(&list).unwrap();
        let image = fs::read(&slot)?;
        assert!(image.starts_with(CONTENT));
        let size = source.len();
        SCANNED_BYTES.set(0);
        let mut callbacks = 0;
        assert!(parse_filelist_stream(
            &list,
            &root,
            true,
            true,
            || SCANNED_BYTES.get() >= CHUNK,
            |_, _| callbacks += 1
        )
        .is_err());
        assert_eq!(SCANNED_BYTES.get(), CHUNK);
        assert_eq!(callbacks, 0);
        for (at, scanned) in [(16, 0), (test_sections(&image)[0].end - 1, 2 * size)] {
            let mut broken = image.clone();
            broken[at] ^= 1;
            fs::write(&slot, broken)?;
            SCANNED_BYTES.set(0);
            assert_eq!(parse_filelist(&list, &root, true, true)?, paths);
            assert_eq!(SCANNED_BYTES.get(), scanned);
        }
        fs::write(&slot, &image)?;
        let mut bad = source.into_bytes();
        bad[size - 2] = 0xff;
        fs::write(&list, bad)?;
        SCANNED_BYTES.set(0);
        assert!(
            parse_filelist_stream(&list, &root, true, true, || false, |_, _| callbacks += 1)
                .is_err()
        );
        assert_eq!(SCANNED_BYTES.get(), 2 * size);
        assert_eq!(callbacks, 0);
        Ok(())
    })
}

#[test]
fn tc_237_content_cache_rechecks_name_and_includes_settings() -> Result<()> {
    use crate::indexer::auto::{run, Action};
    with_list("content-change", |root, list, source| {
        publish(&list, source.as_bytes(), &|| false).unwrap();
        let modified = list.metadata()?.modified()?;
        let replacement = root.join("replacement");
        let edited = source.replace("24h", "12h");
        fs::write(&replacement, &edited)?;
        fs::File::options()
            .write(true)
            .open(&replacement)?
            .set_modified(modified)?;
        SCANNED_BYTES.set(0);
        let replaced = std::cell::Cell::new(false);
        let hit = load(&list, &root, None, &|| {
            if SCANNED_BYTES.get() >= CHUNK && !replaced.replace(true) {
                // Keep the original handle alive without overwriting an open
                // destination on Windows.
                fs::rename(&list, root.join("previous")).unwrap();
                fs::rename(&replacement, &list).unwrap();
            }
            false
        })?;
        assert!(replaced.get() && hit.is_none());
        assert!(load(&list, &root, None, &|| false)?.is_none());
        let info = run(&list, &root.join("pc"), Action::Inspect, &|| false)?.info;
        assert_eq!(info.hours, 12);
        assert!(load(&list, &root, None, &|| false)?.is_some());
        assert_eq!(fs::read(&list)?, edited.as_bytes());
        Ok(())
    })
}

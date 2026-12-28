use super::*;
use crate::indexer::filelist_cache as cache;

#[test]
fn tc_238_creation_disables_updates_without_listing_management_files() {
    let tmp = TempDir::new("creation-off");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    fs::write(
        &list,
        "#@FlistWalker AutoUpdate=true\n#@FlistWalker UpdateInterval=7h\nprior.txt\n",
    )
    .unwrap();
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    for name in [
        "a",
        "FileList.txt",
        ".filelist-auto.guard",
        "b",
        ".filelist-auto.checked",
    ] {
        snapshot.push(root.join(name), None);
    }
    let options = FileListWriteOptions {
        allow_root_overwrite: true,
        propagate_to_ancestors: false,
    };
    let pending = plan_walked_rows(
        &root,
        snapshot.rows(),
        options,
        snapshot.walked.as_ref(),
        &|_| true,
        &|| false,
    )
    .unwrap();
    let plan = auto::creation_plan_cancellable(pending, Some(false), &|| false).unwrap();
    assert_eq!(plan.created_entries, 2);
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(
        report.status,
        FileListWriteStatus::Completed,
        "{}",
        report.summary()
    );
    let expected = "#@FlistWalker AutoUpdate=false\n#@FlistWalker UpdateInterval=7h\na\nb\n";
    assert_eq!(fs::read_to_string(&list).unwrap(), expected);
    let preserved = plan_snapshot(&root, &snapshot, options, &|| false).unwrap();
    let report = execute_filelist_write_plan(&preserved, &|| false);
    assert_eq!(
        report.status,
        FileListWriteStatus::Completed,
        "{}",
        report.summary()
    );
    assert_eq!(fs::read_to_string(&list).unwrap(), expected);
}

#[test]
fn tc_238_creation_preserves_shared_interval_through_staged_off_and_on() {
    let tmp = TempDir::new("creation-policy");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let options = FileListWriteOptions {
        allow_root_overwrite: true,
        propagate_to_ancestors: false,
    };
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    for name in [
        "FileList.txt",
        ".filelist-auto.guard",
        ".filelist-auto.checked",
    ] {
        snapshot.push(root.join(name), Some(EntryKind::file()));
    }
    for n in 0..14000 {
        snapshot.push(
            root.join(format!("folder_{n:06}_example.txt")),
            Some(EntryKind::dir()),
        );
    }
    cache::with_test_dir(&root.join("private"), || {
        for (step, (current, change)) in [
            (false, Some(true)),
            (true, Some(false)),
            (false, None),
            (false, Some(true)),
        ]
        .into_iter()
        .enumerate()
        {
            let pending = plan_walked_rows(
                &root,
                snapshot.rows(),
                options,
                snapshot.walked.as_ref(),
                &|_| true,
                &|| false,
            )
            .unwrap();
            assert_eq!(auto::creation_enabled(&pending), Some(current));
            let plan = auto::creation_plan_cancellable(pending, change, &|| false).unwrap();
            assert_eq!(plan.created_entries, 14000);
            let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
            assert_eq!(
                report.status,
                FileListWriteStatus::Completed,
                "{}",
                report.summary()
            );
            assert_eq!(skip, None);
            let text = fs::read_to_string(&list).unwrap();
            let enabled = change.unwrap_or(current);
            assert!(text.starts_with(&format!("#@FlistWalker AutoUpdate={enabled}\n")));
            assert_eq!(text.matches("AutoUpdate=").count(), 1);
            assert_eq!(text.matches("BodySHA256=").count(), usize::from(enabled));
            let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
            assert!(hit.paths(&root).eq(snapshot.paths[3..].iter().cloned()));
            assert!(hit
                .rows(&root)
                .all(|(_, kind)| kind.is_some_and(|k| k.display == EntryKind::dir().display)));
            if step == 0 {
                let interval = text
                    .lines()
                    .find(|s| s.contains("UpdateInterval="))
                    .unwrap();
                fs::write(
                    &list,
                    text.replace(
                        interval,
                        "#@FlistWalker UpdateInterval=7h\n#@FlistWalker ExampleFlag=keep",
                    ),
                )
                .unwrap();
            } else {
                assert!(text.contains("#@FlistWalker UpdateInterval=7h\n"));
                assert!(text.contains("#@FlistWalker ExampleFlag=keep\n"));
            }
        }
    });
}

#[test]
fn tc_237_duplicate_after_many_distinct_lines_is_not_cached() {
    let temp = TempDir::new("late-duplicate");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut text = (0..12000)
        .map(|i| format!("file_{i:05}_example_long_name.txt\n"))
        .collect::<String>();
    text.push_str("file_00000_example_long_name.txt\n");
    fs::write(&list, &text).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        assert!(cache::publish(&list, text.as_bytes(), &|| false).is_none());
        assert_eq!(
            cache::publish_detailed(&list, text.as_bytes(), &|| false, None),
            Err(cache::CacheSkip::DuplicateRow(12001))
        );
        assert!(!cache::location(&list).unwrap().exists());
    });
}

#[test]
fn tc_237_identical_text_from_another_list_cannot_supply_nested_policy() {
    let tmp = TempDir::new("cache-slot");
    let root = tmp.path().canonicalize().unwrap();
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    let list = root.join("filelist.txt");
    let other_list = other.join("FileList.txt");
    let mut text = String::from("filelist.txt\n");
    for i in 0..12000 {
        text.push_str(&format!("image_{i:05}_sample_file.png\n"));
    }
    fs::write(&list, &text).unwrap();
    fs::write(&other_list, &text).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        cache::publish(&list, text.as_bytes(), &|| false).unwrap();
        let original = fs::read(cache::location(&list).unwrap()).unwrap();
        fs::write(cache::location(&other_list).unwrap(), original).unwrap();
        assert!(cache::load(&other_list, &other, Some("img"), &|| false)
            .unwrap()
            .is_none());
    });
}

#[test]
fn tc_237_written_cache_preserves_order_and_rejects_stale_or_corrupt_data() {
    let tmp = TempDir::new("cache");
    let root = tmp.path().canonicalize().unwrap();
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("資料/part_{i:05}/image_{i:05}.png")))
        .collect();
    let list = root.join("FileList.txt");
    cache::with_test_dir(&root.join("private"), || {
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        let side = cache::location(&list).unwrap();
        assert!(side.is_file());
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        let hit = cache::load(&list, &root, Some("11999"), &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.paths(&root).count() < paths.len());
        assert!(hit.paths(&root).any(|p| &p == paths.last().unwrap()));
        assert_eq!(hit.projected_total, Some(paths.len()));
        let saved = fs::read(&side).unwrap();
        fs::write(&side, &saved[..saved.len() / 2]).unwrap();
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        fs::write(&side, saved).unwrap();
        let mut text = fs::read(&list).unwrap();
        let time = list.metadata().unwrap().modified().unwrap();
        let pos = text.iter().position(|&b| b == b'p').unwrap();
        text[pos] = b'z';
        fs::write(&list, &text).unwrap();
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert_ne!(
            parse_filelist(&list, &root, true, true).unwrap()[0],
            paths[0]
        );
        *text.last_mut().unwrap() = 0xff;
        fs::write(&list, text).unwrap();
        let mut count = 0;
        assert!(
            parse_filelist_stream(&list, &root, true, true, || false, |_, _| count += 1).is_err()
        );
        assert_eq!(count, 0);
    });
}

#[test]
fn tc_237_batch_never_hides_nested_lists_and_checks_cancellation() {
    let tmp = TempDir::new("nested-cache");
    let root = tmp.path().canonicalize().unwrap();
    let mut paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("folder/part_{i:05}/image_{i:05}.png")))
        .collect();
    let list = root.join("FileList.txt");
    cache::with_test_dir(&root.join("private"), || {
        paths.push(list.clone());
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        let batch = |q: &str| {
            build_from_discovery(
                &root,
                true,
                Some(list.clone()),
                (true, true),
                WalkOptions::default(),
                Some(q),
                || false,
            )
            .unwrap()
        };
        let (filtered, n) = batch("P11999");
        let filtered = filtered.entries;
        assert_eq!(n, paths.len());
        assert!(filtered.len() < n);
        assert!(filtered.iter().any(|e| e.path == paths[11999]));
        let calls = std::cell::Cell::new(0);
        let mut delivered = 0;
        let result = parse_filelist_stream(
            &list,
            &root,
            true,
            true,
            || {
                calls.set(calls.get() + 1);
                calls.get() >= 4
            },
            |_, _| delivered += 1,
        );
        assert!(result.is_err());
        assert_eq!(delivered, 0);
        paths.push(root.join("folder/FileList.txt"));
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_some());
        let (full, n) = batch("abc");
        assert_eq!(n, paths.len());
        assert_eq!(full.entries.len(), n);
    });
}

#[test]
fn tc_237_valid_full_and_projected_hits_do_not_read_source_data() {
    let tmp = TempDir::new("cache-no-source");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("資料/part_{i:05}/image_{i:05}.png")))
        .collect();
    cache::with_test_dir(&root.join("private"), || {
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        cache::SOURCE_READS.set(0);
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        let hit = cache::load(&list, &root, Some("11999"), &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.paths(&root).any(|p| p == paths[11999]));
        assert_eq!(cache::SOURCE_READS.get(), 0);

        // A previously usable cache must also be ignored when the OS
        // stops returning a valid version, even if nothing was edited.
        cache::NO_VERSION.set(true);
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        assert!(cache::SOURCE_READS.get() > 0);
        cache::NO_VERSION.set(false);
        cache::SOURCE_READS.set(0);

        let original = fs::read(&list).unwrap();
        let mut edited = original.clone();
        edited[0..6].copy_from_slice(b"edited");
        let modified = list.metadata().unwrap().modified().unwrap();
        let replacement = root.join("replacement");
        fs::write(&replacement, edited).unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        fs::rename(&replacement, &list).unwrap();
        assert!(cache::publish(&list, &original, &|| false).is_none());
        assert!(cache::load(&list, &root, Some("11999"), &|| false)
            .unwrap()
            .is_none());
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap()[0],
            root.join("edited/part_00000/image_00000.png")
        );
        assert!(cache::SOURCE_READS.get() > 0);
    });
}

#[test]
fn tc_237_edit_during_decode_discards_the_whole_hit() {
    let tmp = TempDir::new("cache-edit");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("folder/part_{i:05}/image_{i:05}.png")))
        .collect();
    cache::with_test_dir(&root.join("private"), || {
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        // Record the number of cancellation points. The last one is the
        // load wrapper's final check; the preceding one ends decoding.
        let calls = std::cell::Cell::new(0usize);
        let hit = cache::load(&list, &root, None, &|| {
            calls.set(calls.get() + 1);
            false
        })
        .unwrap();
        assert!(hit.is_some());
        let remaining = std::cell::Cell::new(calls.get());
        let stale = cache::load(&list, &root, None, &|| {
            if remaining.get() == 2 {
                fs::write(&list, "edited.txt\n").unwrap();
            }
            remaining.set(remaining.get() - 1);
            false
        })
        .unwrap();
        assert!(stale.is_none());
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap(),
            [root.join("edited.txt")]
        );
    });
}

#[test]
fn tc_237_unavailable_change_indicator_preserves_text_and_edits() {
    let tmp = TempDir::new("cache-no-version");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("folder/part_{i:05}/image_{i:05}.png")))
        .collect();
    cache::with_test_dir(&root.join("private"), || {
        cache::NO_VERSION.set(true);
        cache::SLOT_LOOKUPS.set(0);
        cache::BUILDS.set(0);
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        assert_eq!(cache::BUILDS.get(), 1);
        let slot = cache::location(&list).unwrap();
        let image = fs::read(&slot).unwrap();
        assert!(image.starts_with(b"FWLIST09"));
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        let mut text = fs::read(&list).unwrap();
        cache::SOURCE_READS.set(0);
        let hit = cache::load(&list, &root, Some("11999"), &|| false)
            .unwrap()
            .unwrap();
        assert_eq!(hit.projected_total, Some(paths.len()));
        assert!(hit.paths(&root).any(|p| &p == paths.last().unwrap()));
        assert_eq!(cache::SOURCE_READS.get(), 1);
        let modified = list.metadata().unwrap().modified().unwrap();
        text[..6].copy_from_slice(b"edited");
        fs::write(&list, &text).unwrap();
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert_eq!(fs::read(&slot).unwrap(), image);
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap()[0],
            root.join("edited/part_00000/image_00000.png")
        );
    });
}

#[test]
fn tc_240_japanese_projection_keeps_mixed_terms_and_rejects_operators() {
    let tmp = TempDir::new("cache-jp");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut text = String::from("資料xyz.txt\nカタカナ.txt\nひらがな.txt\n");
    for i in 0..12000 {
        text.push_str(&format!("画像作業写真経理月次_{i:05}.txt\n"));
    }
    fs::write(&list, &text).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        cache::publish(&list, text.as_bytes(), &|| false).unwrap();
        cache::SOURCE_READS.set(0);
        let load = |q| {
            cache::load(&list, &root, Some(q), &|| false)
                .unwrap()
                .unwrap()
        };
        for (q, want) in [
            ("資料x", "資料xyz.txt"),
            ("カナ", "カタカナ.txt"),
            ("ひな", "ひらがな.txt"),
        ] {
            let hit = load(q);
            assert_eq!(hit.projected_total, Some(12003));
            assert!(hit.paths(&root).count() < 1025);
            assert!(hit.paths(&root).any(|p| p == root.join(want)));
        }
        for q in [
            "資料|作業",
            "!資料",
            "'カナ",
            "^画像",
            "がな$",
            "𠮷",
            "a b",
            "",
        ] {
            let hit = load(q);
            assert_eq!(hit.projected_total, None);
            assert_eq!(hit.paths(&root).count(), 12003);
        }
        assert_eq!(cache::SOURCE_READS.get(), 0);
    });
}

#[test]
fn tc_240_sparse_reads_skip_gaps_and_verify_before_delivery() {
    let tmp = TempDir::new("cache-gaps");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("filelist.txt");
    let rows = (0..20000)
        .map(|i| {
            let title = match i {
                0 | 19999 => "資料xyz",
                10000 => "中間",
                _ => "写真",
            };
            let id = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
            format!("{title}_{id:016x}.txt")
        })
        .collect::<Vec<_>>();
    let text = rows.join("\n") + "\n";
    fs::write(&list, &text).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        cache::publish(&list, text.as_bytes(), &|| false).unwrap();
        let side = cache::location(&list).unwrap();
        let mut bytes = fs::read(&side).unwrap();
        assert_eq!(&bytes[..8], b"FWLIST08");
        let [frames, _, jp] = cache::test_sections(&bytes);
        let index = frames.start;
        let load = |q| {
            cache::CACHE_BYTES.set(0);
            cache::load(&list, &root, q, &|| false).unwrap()
        };
        cache::SOURCE_READS.set(0);
        for query in ["資料", "xyz"] {
            let hit = load(Some(query)).unwrap();
            assert!(hit
                .paths(&root)
                .eq([root.join(&rows[0]), root.join(rows.last().unwrap())]));
            assert!(cache::CACHE_BYTES.get() < bytes.len() / 2);
        }
        assert_eq!(load(Some("翻訳")).unwrap().paths(&root).count(), 0);
        assert_eq!(cache::CACHE_BYTES.get(), index + jp.len());
        assert_eq!(load(None).unwrap().paths(&root).count(), rows.len());
        assert_eq!(cache::CACHE_BYTES.get(), frames.end);
        assert_eq!(cache::SOURCE_READS.get(), 0);
        // A bad last payload is not used by a middle-only projection.
        // A projection needing both ends must discard even the valid first hit.
        bytes[frames.end - 1] ^= 1;
        fs::write(&side, &bytes).unwrap();
        assert!(load(Some("中間"))
            .unwrap()
            .paths(&root)
            .any(|p| p == root.join(&rows[10000])));
        assert!(load(Some("資料")).is_none());
        assert!(load(None).is_none());
        let (batch, n) = build_from_discovery(
            &root,
            true,
            Some(list.clone()),
            (true, true),
            WalkOptions::default(),
            Some("資料"),
            || false,
        )
        .unwrap();
        assert_eq!(n, rows.len());
        assert!(batch
            .entries
            .iter()
            .map(Entry::path)
            .eq(rows.iter().map(|r| root.join(r))));
        assert!(cache::SOURCE_READS.get() > 0);
        bytes[frames.end - 1] ^= 1;
        bytes[index - 1] ^= 1;
        fs::write(&side, &bytes).unwrap();
        assert!(load(Some("翻訳")).is_none());
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&side, &bytes).unwrap();
        assert!(load(None).is_none());
    });
}

#[test]
fn tc_237_missing_source_still_skips_compression_and_slot_lookup() {
    let tmp = TempDir::new("missing-source");
    let list = tmp.path().join("FileList.txt");
    cache::with_test_dir(&tmp.path().join("private"), || {
        cache::SLOT_LOOKUPS.set(0);
        cache::BUILDS.set(0);
        assert!(cache::publish(&list, &vec![0; 300000], &|| false).is_none());
        assert_eq!(cache::SLOT_LOOKUPS.get(), 0);
        assert_eq!(cache::BUILDS.get(), 0);
    });
}

#[test]
fn tc_237_blocked_local_cache_still_publishes_shared_and_can_recover() {
    let tmp = TempDir::new("cache-unavailable");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let dir = root.join("private");
    fs::write(&dir, "occupied").unwrap();
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("folder/part_{i:05}/image_{i:05}.png")))
        .collect();
    cache::with_test_dir(&dir, || {
        cache::NO_VERSION.set(true);
        cache::BUILDS.set(0);
        cache::SCANNED_BYTES.set(0);
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        assert_eq!(fs::read_to_string(&dir).unwrap(), "occupied");
        assert_eq!(cache::BUILDS.get(), 1);
        assert_eq!(
            cache::SCANNED_BYTES.get(),
            list.metadata().unwrap().len() as usize
        );
        assert!(root.join("FileList.cache").is_file());
        assert!(root.join("FileList.heatmap").is_file());
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        fs::rename(&dir, root.join("moved")).unwrap();
        cache::publish(&list, &fs::read(&list).unwrap(), &|| false).unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_some());
    });
}

#[test]
fn tc_237_create_and_overwrite_cache_for_varied_filenames() {
    let tmp = TempDir::new("cache-varied");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    cache::with_test_dir(&root.join("private"), || {
        for (seed, overwrite) in [(12, false), (34, true)] {
            cache::NO_VERSION.set(overwrite);
            cache::BUILDS.set(0);
            let entries = (0..12_000u64)
                .map(|i| {
                    use std::hash::{DefaultHasher, Hasher};
                    let mut h = DefaultHasher::new();
                    h.write_u64(i + seed);
                    let hash = h.finish();
                    let dir = if overwrite && i == 11_999 {
                        "資料"
                    } else {
                        "d"
                    };
                    root.join(dir).join(format!("{hash:016x}.jpg"))
                })
                .collect::<Vec<_>>();
            let plan = plan_filelist_write(
                &root,
                &entries,
                FileListWriteOptions {
                    allow_root_overwrite: overwrite,
                    propagate_to_ancestors: false,
                },
            )
            .unwrap();
            let (report, skipped) = execute_filelist_write_plan_with_cache(&plan, &|| false);
            assert_eq!(report.status, FileListWriteStatus::Completed);
            assert_eq!(skipped, None);
            assert_eq!(cache::BUILDS.get(), 1, "no compact retry");
            let bytes = list.metadata().unwrap().len();
            assert!(bytes >= 256 * 1024);
            let slot = cache::location(&list).unwrap();
            assert!(slot.is_file(), "cache missing for {bytes} bytes");
            assert!(slot.metadata().unwrap().len() > bytes);
            let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
            assert!(hit.paths(&root).eq(entries.iter().cloned()));
            let needle = entries[123].file_stem().unwrap().to_str().unwrap();
            let hits = cache::load(&list, &root, Some(needle), &|| false)
                .unwrap()
                .unwrap();
            assert!(hits.paths(&root).any(|p| p == entries[123]));
            if overwrite {
                let hits = cache::load(&list, &root, Some("資料"), &|| false)
                    .unwrap()
                    .unwrap();
                assert!(hits.paths(&root).any(|p| p == entries[11_999]));
            }
        }
    });
}

#[test]
fn tc_237_incompressible_list_publishes_larger_cache_and_hits() {
    let tmp = TempDir::new("cache-budget");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let entries = (0..16_000u64)
        .map(|i| {
            use std::hash::{DefaultHasher, Hasher};
            let mut h = DefaultHasher::new();
            h.write_u64(i);
            root.join(format!("{:016x}", h.finish()))
        })
        .collect::<Vec<_>>();
    cache::with_test_dir(&root.join("private"), || {
        let plan = plan_filelist_write(
            &root,
            &entries,
            FileListWriteOptions {
                allow_root_overwrite: false,
                propagate_to_ancestors: false,
            },
        )
        .unwrap();
        let (report, skipped) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skipped, None);
        let size = list.metadata().unwrap().len();
        assert!(cache::location(&list).unwrap().metadata().unwrap().len() > size);
        cache::CACHE_BYTES.set(0);
        let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
        assert!(hit.paths(&root).eq(entries.iter().cloned()));
        assert!(
            cache::CACHE_BYTES.get() as u64 > size,
            "even the path section exceeds the source"
        );
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), entries);
    });
}

#[test]
fn tc_237_manual_cache_matches_text_for_comments_quotes_and_whitespace() {
    let tmp = TempDir::new("cache-logical-lines");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut paths = (0..12000)
        .map(|i| root.join(format!("images/part_{i:05}/sample_{i:05}.jpg")))
        .collect::<Vec<_>>();
    paths.insert(0, root.join("#work"));
    paths.insert(100, root.join("#work").join("hidden.jpg"));
    paths.insert(1000, root.join("  space.jpg"));
    paths.insert(1024, root.join("'90s"));
    paths.push(root.join("'quoted.jpg'"));
    for overwrite in [false, true] {
        if overwrite {
            paths.push(root.join("資料.jpg"));
        }
        let plan = plan_filelist_write(
            &root,
            &paths,
            FileListWriteOptions {
                allow_root_overwrite: overwrite,
                propagate_to_ancestors: false,
            },
        )
        .unwrap();
        let private = root.join("private");
        cache::with_test_dir(&private, || {
            cache::NO_VERSION.set(overwrite);
            let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
            assert_eq!(report.status, FileListWriteStatus::Completed);
            assert_eq!(skip, None);
        });
        // Without a test store this is the ordinary text parser, even on a hit.
        let expected = parse_filelist(&list, &root, true, true).unwrap();
        assert_eq!(expected, paths);
        cache::with_test_dir(&private, || {
            cache::NO_VERSION.set(overwrite);
            let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
            assert!(hit.paths(&root).eq(expected.iter().cloned()));
            for needle in ["space", "quoted", "90s", "sample"] {
                let hit = cache::load(&list, &root, Some(needle), &|| false)
                    .unwrap()
                    .unwrap();
                assert_eq!(hit.projected_total, Some(expected.len()));
                assert!(hit.paths(&root).any(|p| p
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(needle)));
            }
        });
    }
}

#[test]
fn tc_237_manual_cache_rejects_unsafe_or_duplicate_logical_paths() {
    let tmp = TempDir::new("cache-unsafe-lines");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let body = (0..12000)
        .map(|i| format!("file_{i:05}_example_long_name.txt\n"))
        .collect::<String>();
    cache::with_test_dir(&root.join("private"), || {
        for row in [
            "   ../escape",
            "'..'",
            "   file_00000_example_long_name.txt",
            "#ignored\0",
        ] {
            let text = format!("{body}{row}\n");
            fs::write(&list, &text).unwrap();
            assert!(cache::publish(&list, text.as_bytes(), &|| false).is_none());
            assert!(!cache::location(&list).unwrap().exists());
        }
    });
}

#[test]
fn tc_240_full_read_skips_heatmaps_and_damaged_heatmaps_keep_path_hits() {
    let temp = TempDir::new("lazy-maps");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let paths = (0..16000)
        .map(|i| root.join(format!("資料_{i:05}_example_long_name.txt")))
        .collect::<Vec<_>>();
    cache::with_test_dir(&root.join("private"), || {
        for digest in [false, true] {
            cache::NO_VERSION.set(digest);
            write_filelist(&root, &paths, "FileList.txt", false).unwrap();
            let path = cache::location(&list).unwrap();
            let bytes = fs::read(&path).unwrap();
            let load = |q| {
                cache::CACHE_BYTES.set(0);
                cache::load(&list, &root, q, &|| false)
                    .unwrap()
                    .expect("path cache hit")
            };
            assert!(load(None).paths(&root).eq(paths.iter().cloned()));
            let end = cache::CACHE_BYTES.get();
            let [frames, ascii, jp] = cache::test_sections(&bytes);
            assert_eq!(end, frames.end, "full read fetched the heatmaps");
            assert!(!ascii.is_empty() && !jp.is_empty());
            for q in ["", "!資料", "^image"] {
                assert!(load(Some(q)).paths(&root).eq(paths.iter().cloned()));
                assert_eq!(cache::CACHE_BYTES.get(), end);
            }
            for q in ["example", "資料"] {
                assert_eq!(load(Some(q)).projected_total, Some(paths.len()));
                assert_eq!(
                    cache::CACHE_BYTES.get(),
                    end + if q.is_ascii() { ascii.len() } else { jp.len() }
                );
            }
            for (at, broken, valid) in [
                (end, "example", "資料"),
                (bytes.len() - 1, "資料", "example"),
            ] {
                let mut damaged = bytes.clone();
                damaged[at] ^= 1;
                fs::write(&path, damaged).unwrap();
                assert!(load(None).paths(&root).eq(paths.iter().cloned()));
                assert_eq!(cache::CACHE_BYTES.get(), end);
                let hit = load(Some(broken));
                assert_eq!(hit.projected_total, None);
                assert!(hit.paths(&root).eq(paths.iter().cloned()));
                assert_eq!(load(Some(valid)).projected_total, Some(paths.len()));
            }
            fs::write(&path, &bytes[..end]).unwrap();
            for q in [None, Some("example"), Some("資料")] {
                let hit = load(q);
                assert_eq!(hit.projected_total, None);
                assert!(hit.paths(&root).eq(paths.iter().cloned()));
            }
        }
    });
}

#[test]
fn tc_237_generated_names_round_trip_in_text_and_cache() {
    let temp = TempDir::new("generated-names");
    let root = temp.path().canonicalize().unwrap();
    let mut paths: Vec<_> = [
        "#todo.md",
        "#work",
        "#work/actual.md",
        " memo",
        "memo",
        "trailing ",
        "'quoted'",
        "\"double\"",
        "\u{feff}bom",
        "#@FlistWalker AutoUpdate=true",
    ]
    .map(|name| root.join(name.replace('/', std::path::MAIN_SEPARATOR_STR)))
    .to_vec();
    cache::with_test_dir(&root.join("private"), || {
        for n in [0, 12000] {
            paths.extend((0..n).map(|i| root.join(format!("regular_{i:05}_inventory_record.csv"))));
            let list = write_filelist(&root, &paths, "FileList.txt", false).unwrap();
            assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
            assert_eq!(cache::location(&list).unwrap().is_file(), n != 0);
        }
    });
}

#[test]
fn tc_237_depth_limited_batch_counts_candidates_before_query_with_cached_kinds() {
    use crate::entry::EntryKind;
    let tmp = TempDir::new("depth-progress");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut text = String::from("needle.txt\nchild\n");
    for i in 0..12000 {
        text.push_str(&format!(
            "child{}needle_{i:05}_inventory_record.csv\n",
            std::path::MAIN_SEPARATOR
        ));
    }
    fs::write(&list, &text).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        let batch = || {
            build_from_discovery(
                &root,
                true,
                Some(list.clone()),
                (true, true),
                WalkOptions {
                    max_depth: MaxDepth::limited(1).unwrap(),
                    ..Default::default()
                },
                Some("needle"),
                || false,
            )
            .unwrap()
        };
        let (plain, total) = batch();
        assert_eq!(total, 2);
        let mut kinds = vec![kind_code(Some(EntryKind::file())); 12002];
        kinds[1] = kind_code(Some(EntryKind::dir()));
        cache::publish_inner(&list, text.as_bytes(), &|| false, None, None, &kinds).unwrap();
        cache::CACHE_BYTES.set(0);
        let (cached, count) = batch();
        assert!(cache::CACHE_BYTES.get() > 0);
        assert_eq!(count, total);
        assert!(cached
            .entries
            .iter()
            .map(|e| &e.path)
            .eq(plain.entries.iter().map(|e| &e.path)));
        // Batch discovery collects paths. The streaming reader also exposes kind hints.
        let mut hints = Vec::new();
        filelist_reader::FileListSelection::stream_hierarchy_level(
            &list,
            &root,
            (true, true),
            MaxDepth::limited(1).unwrap(),
            || false,
            |row| {
                if let filelist_reader::FileListRow::Entry(_, hint) = row {
                    hints.push(hint.unwrap().display);
                }
            },
        )
        .unwrap();
        assert_eq!(hints, [EntryKind::file().display, EntryKind::dir().display]);
    });
}

#[test]
fn tc_237_typed_batch_prunes_before_kind_checks_and_revalidates_live_types() {
    let temp = TempDir::new("typed-batch");
    let root = temp.path().canonicalize().unwrap();
    let hit = root.join("release-001.md");
    let folder = root.join("release-folder");
    let other = root.join("budget.csv");
    fs::write(&hit, []).unwrap();
    fs::write(&other, []).unwrap();
    fs::create_dir(&folder).unwrap();
    let mut paths = vec![
        other.clone(),
        hit.clone(),
        folder.clone(),
        root.join("release-missing"),
    ];
    cache::with_test_dir(&root.join("private"), || {
        for (n, cached) in [(0, false), (0, true), (12000, true)] {
            paths.extend((0..n).map(|i| root.join(format!("regular_{i:05}_inventory_record.csv"))));
            let list = write_filelist(&root, &paths, "FileList.txt", false).unwrap();
            if !cached {
                fs::remove_file(root.join("FileList.cache")).unwrap();
                fs::remove_file(root.join("FileList.heatmap")).unwrap();
            }
            let batch = |query, files| {
                build_from_discovery(
                    &root,
                    true,
                    Some(list.clone()),
                    (files, !files),
                    WalkOptions::default(),
                    query,
                    || false,
                )
                .unwrap()
                .0
                .entries
                .into_iter()
                .map(|e| e.path)
                .collect::<Vec<_>>()
            };
            cache::CACHE_BYTES.set(0);
            assert_eq!(
                batch(Some("release !old"), true),
                std::slice::from_ref(&hit)
            );
            assert_eq!(cache::CACHE_BYTES.get() > 0, cached);
            assert_eq!(
                batch(Some("name:^release"), false),
                std::slice::from_ref(&folder)
            );
            assert_eq!(batch(None, true), [other.clone(), hit.clone()]);
            assert_eq!(
                batch(Some("budget|release"), true),
                [other.clone(), hit.clone()]
            );
            fs::remove_file(&hit).unwrap();
            fs::create_dir(&hit).unwrap();
            assert_eq!(batch(Some("release"), false), [hit.clone(), folder.clone()]);
            fs::remove_dir(&hit).unwrap();
            fs::write(&hit, []).unwrap();
        }
    });
}

#[test]
fn tc_237_typed_batch_keeps_newer_child_even_when_its_name_does_not_match() {
    let temp = TempDir::new("typed-child");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    let old = child.join("needle-old");
    let new = child.join("needle-new");
    fs::write(&old, []).unwrap();
    fs::write(&new, []).unwrap();
    fs::write(child.join("FileList.txt"), "needle-new\n").unwrap();
    let mut paths = vec![old, child.join("FileList.txt")];
    paths.extend((0..12000).map(|i| root.join(format!("regular_{i:05}_inventory_record.csv"))));
    cache::with_test_dir(&root.join("private"), || {
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        fs::File::options()
            .write(true)
            .open(child.join("FileList.txt"))
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();
        let (batch, _) = build_from_discovery(
            &root,
            true,
            Some(list.clone()),
            (true, false),
            WalkOptions::default(),
            Some("needle"),
            || false,
        )
        .unwrap();
        assert_eq!(
            batch
                .entries
                .iter()
                .map(|entry| entry.path.clone())
                .collect::<Vec<_>>(),
            std::slice::from_ref(&new)
        );
        // The cache supplies paths, but the live kinds can change between queries.
        for path in [&paths[0], &new] {
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
        }
        cache::CACHE_BYTES.set(0);
        let (folders, count) = build_from_discovery(
            &root,
            true,
            Some(list.clone()),
            (false, true),
            WalkOptions::default(),
            Some("needle"),
            || false,
        )
        .unwrap();
        assert!(cache::CACHE_BYTES.get() > 0);
        assert_eq!(count, 1);
        assert_eq!(folders.entries[0].path, new);
    });
}

#[test]
fn tc_237_handwritten_comments_stay_comments_in_text_and_cache() {
    let temp = TempDir::new("handwritten");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut text = String::from("#comment\n   #ignored\n\n  bare  \n\"#visible\"\n' spaced '\n");
    for i in 0..12000 {
        text.push_str(&format!("section-{i:05}-manual-row.txt\n"));
    }
    fs::write(&list, &text).unwrap();
    let expected = parse_filelist(&list, &root, true, true).unwrap();
    assert_eq!(expected.len(), 12003);
    assert_eq!(
        expected[..3],
        [
            root.join("bare"),
            root.join("#visible"),
            root.join(" spaced ")
        ]
    );
    cache::with_test_dir(&root.join("private"), || {
        cache::publish(&list, text.as_bytes(), &|| false).unwrap();
        let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
        assert!(hit.paths(&root).eq(expected));
    });
}

#[test]
fn tc_237_shared_pair_moves_between_roots_and_validates_once_per_pc() {
    let tmp = TempDir::new("portable-cache");
    let root = tmp.path().canonicalize().unwrap();
    let peer = root.join("peer");
    fs::create_dir(&peer).unwrap();
    let names: Vec<_> = (0..12000)
        .map(|i| format!("資料_{i:05}_manual_record.txt"))
        .collect();
    let paths: Vec<_> = names.iter().map(|name| root.join(name)).collect();
    cache::with_test_dir(&root.join("pc1"), || {
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
    });
    for file in ["FileList.txt", "FileList.cache", "FileList.heatmap"] {
        fs::copy(root.join(file), peer.join(file)).unwrap();
    }
    let list = peer.join("FileList.txt");
    // A freshly copied list can still be in Linux's current ctime tick.
    // Without a reliable generation the peer must use the original text.
    cache::with_test_dir(&root.join("unversioned"), || {
        cache::NO_VERSION.set(true);
        cache::SOURCE_READS.set(0);
        let result = cache::lookup(&list, &peer, None, &|| false).unwrap();
        assert!(
            matches!(result, Some(cache::Lookup::Text(bytes)) if bytes == fs::read(&list).unwrap())
        );
        assert_eq!(cache::SOURCE_READS.get(), 1);
    });
    let size = list.metadata().unwrap().len() as usize;
    let start = std::time::Instant::now();
    while !cache::can_publish(&list, size) {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "no reliable peer generation"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let open = |q| cache::load(&list, &peer, q, &|| false).unwrap();
    let snapshot =
        cache::standalone_inspection(&peer.join("FileList.cache"), &|| false, |_| false).unwrap();
    cache::with_test_dir(&root.join("pc2"), || {
        cache::SOURCE_READS.set(0);
        assert!(!cache::verified_pair(&list, size, &snapshot)
            .unwrap()
            .verified());
        assert!(open(None)
            .unwrap()
            .paths(&peer)
            .eq(names.iter().map(|s| peer.join(s))));
        assert_eq!(cache::SOURCE_READS.get(), 1);
    });
    cache::with_test_dir(&root.join("pc2"), || {
        cache::SOURCE_READS.set(0);
        let pair = cache::verified_pair(&list, size, &snapshot).unwrap();
        assert!(pair.verified());
        assert_eq!(
            open(Some("資料")).unwrap().projected_total,
            Some(names.len())
        );
        assert_eq!(cache::SOURCE_READS.get(), 0);
        fs::write(peer.join("FileList.heatmap"), b"broken").unwrap();
        assert_eq!(
            open(Some("資料")).unwrap().paths(&peer).count(),
            names.len()
        );
        let mtime = list.metadata().unwrap().modified().unwrap();
        let mut data = fs::read(&list).unwrap();
        let i = data.len() / 2;
        data[i..i + 6].copy_from_slice(b"edited");
        fs::write(&list, data).unwrap();
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert!(open(None).is_none());
        assert!(!pair.verified());
        assert!(!cache::verified_pair(&list, size, &snapshot).is_some_and(|p| p.verified()));
    });
}

#[test]
fn tc_237_shared_outputs_are_excluded_and_preserve_foreign_files() {
    let tmp = TempDir::new("portable-write");
    let root = tmp.path().canonicalize().unwrap();
    let mut paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("regular_{i:05}_inventory_record.csv")))
        .collect();
    let cache_path = root.join("FileList.cache");
    let map_path = root.join("FileList.heatmap");
    cache::with_test_dir(&root.join("local"), || {
        let list = write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        assert!(cache_path.is_file() && map_path.is_file());
        paths.extend([cache_path.clone(), map_path.clone(), list.clone()]);
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        let saved = fs::read_to_string(&list).unwrap();
        assert_eq!(saved.lines().count(), 12001);
        assert!(saved.ends_with("FileList.txt\n"));
        let previous_cache = fs::read(&cache_path).unwrap();
        fs::write(&map_path, b"FWMAPS01 unrelated").unwrap();
        // A standalone list must follow the text or both must stay intact.
        assert!(write_filelist(&root, &paths, "FileList.txt", false).is_err());
        assert_eq!(fs::read_to_string(&list).unwrap(), saved);
        assert_eq!(fs::read(&cache_path).unwrap(), previous_cache);
        assert_eq!(fs::read(&map_path).unwrap(), b"FWMAPS01 unrelated");
        // Without a prior list, text-only creation still preserves foreign files.
        fs::remove_file(&cache_path).unwrap();
        paths.retain(|p| p != &cache_path);
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        assert_eq!(fs::read(map_path).unwrap(), b"FWMAPS01 unrelated");
        assert!(fs::read_to_string(list)
            .unwrap()
            .contains("FileList.heatmap"));
    });
}

#[test]
fn tc_237_shared_pair_rejects_mismatched_frames_and_links() {
    let tmp = TempDir::new("shared-tamper");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let path = root.join("FileList.cache");
    let entries: Vec<_> = (0..12000)
        .map(|i| root.join(format!("report_{i:06}_from_inventory.txt")))
        .collect();
    cache::with_test_dir(&root.join("pc1"), || {
        write_filelist(&root, &entries, "FileList.txt", false).unwrap();
    });
    cache::with_test_dir(&root.join("pc2"), || {
        let original = fs::read(&path).unwrap();
        assert!(cache::load(&list, &root, None, &|| true).is_err());
        assert!(!root.join("pc2").exists());
        let mut broken = original.clone();
        *broken.last_mut().unwrap() ^= 1;
        fs::write(&path, &broken).unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), entries);
        // Recomputing the untrusted directory checksum cannot authorize unrelated rows.
        use sha2::{Digest, Sha256};
        let mut forged = original.clone();
        let mut text = fs::read(&list).unwrap();
        text[0] = b'z';
        fs::write(&list, &text).unwrap();
        let end = u32::from_le_bytes(forged[8..12].try_into().unwrap()) as usize;
        forged[48..80].copy_from_slice(&Sha256::digest(&text));
        let tag = Sha256::digest(&forged[..end]);
        forged[end..end + 32].copy_from_slice(&tag);
        fs::write(&path, &forged).unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert!(!root.join("pc2").exists());
        #[cfg(unix)]
        {
            let other = root.join("unrelated");
            fs::rename(&path, &other).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            write_filelist(&root, &entries, "FileList.txt", false).unwrap();
            assert!(path.is_symlink());
            assert_eq!(fs::read(other).unwrap(), forged);
        }
    });
}

#[test]
fn tc_237_staged_kinds_keep_first_occurrence_and_projected_row_alignment() {
    use crate::entry::EntryKind;
    let tmp = TempDir::new("packed-hints");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    let kinds = [
        EntryKind::file(),
        EntryKind::dir(),
        EntryKind::link_unknown(),
    ];
    for i in 0..14000 {
        let path = root.join(format!(
            "#{}_file_name_{i:06}.data",
            if i % 337 == 0 { "probe" } else { "plain" }
        ));
        snapshot.push(path.clone(), Some(kinds[i % 3]));
        if i % 337 == 0 {
            snapshot.push(path, Some(kinds[(i + 1) % 3]));
        }
    }
    let plan = plan_snapshot(&root, &snapshot, Default::default(), &|| false).unwrap();
    assert_eq!(plan.created_entries, 14000);
    assert!(!list.exists());
    cache::with_test_dir(&root.join("private"), || {
        cache::BUILDS.set(0);
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skip, None);
        assert_eq!(
            cache::BUILDS.get(),
            0,
            "publication must not re-encode staged blocks"
        );
    });
    for client in ["private", "peer"] {
        cache::with_test_dir(&root.join(client), || {
            for query in [None, Some("probe")] {
                let hit = cache::load(&list, &root, query, &|| false)
                    .unwrap()
                    .unwrap();
                let mut n = 0;
                for (path, hint) in hit.rows(&root) {
                    let name = path.file_stem().unwrap().to_str().unwrap();
                    let index = name.rsplit('_').next().unwrap().parse::<usize>().unwrap();
                    let hint = hint.unwrap();
                    assert_eq!(hint.display, kinds[index % 3].display);
                    assert_eq!(hint.is_dir, None);
                    assert!(hint.needs_resolution());
                    if name.contains("probe") {
                        n += 1;
                    }
                }
                assert_eq!(n, 42);
            }
            let codes = cache::preserved_kinds(&list, &|| false).unwrap();
            assert_eq!(codes.len(), 14000);
            assert!(codes
                .iter()
                .enumerate()
                .all(|(i, &k)| k == kind_code(Some(kinds[i % 3]))));
        });
    }
    // Never return a prefix of the kind column if a late frame is corrupt.
    fs::rename(root.join("FileList.cache"), root.join("offline")).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        let local = cache::location(&list).unwrap();
        let mut image = fs::read(&local).unwrap();
        let last = cache::test_sections(&image)[0].end - 1;
        image[last] ^= 1;
        fs::write(&local, image).unwrap();
        assert!(cache::preserved_kinds(&list, &|| false).is_none());
    });
}

#[test]
fn tc165_staged_overwrite_cancel_and_sync_failure_restore_large_original() {
    let temp = TempDir::new("spilled-rollback");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let prior = b"old-row.txt\n".repeat(100000);
    fs::write(&list, &prior).unwrap();
    let rows = (0..18000)
        .map(|i| root.join(format!("new_entry_{i:06}_long.txt")))
        .collect::<Vec<_>>();
    let plan = plan_filelist_write(
        &root,
        &rows,
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let count = AtomicUsize::new(0);
    let canceled =
        execute_filelist_write_plan(&plan, &|| count.fetch_add(1, Ordering::Relaxed) >= 5);
    assert_eq!(canceled.status, FileListWriteStatus::Canceled);
    assert_eq!(fs::read(&list).unwrap(), prior);
    let report =
        execute_filelist_write_plan_with(&plan, &|| false, &mut |target, bytes, phase, fp| {
            if matches!(phase, FileListReplacementPhase::Commit) {
                write_filelist_target_with_sync_for_test(target, bytes, phase, fp, |_| {
                    Err(std::io::Error::other("injected sync failure"))
                })
            } else {
                write_filelist_target_atomically(target, bytes, phase, fp)
            }
        });
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(report.rolled_back.as_slice(), std::slice::from_ref(&list));
    assert_eq!(fs::read(&list).unwrap(), prior);
    assert!(!root.join("FileList.cache").exists());
}

#[test]
fn tc165_cancel_during_large_backup_preserves_original() {
    let temp = TempDir::new("cancel-backup");
    let root = temp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let prior = b"old-row.txt\n".repeat(100000);
    fs::write(&list, &prior).unwrap();
    let calls = AtomicUsize::new(0);
    let result = plan_filelist_write_cancellable(
        &root,
        &[root.join("new.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
        &|| calls.fetch_add(1, Ordering::Relaxed) >= 8,
    );
    let report = result.expect_err("canceled during backup");
    assert_eq!(report.exit_code(), 130);
    assert_eq!(fs::read(list).unwrap(), prior);
}

#[test]
fn tc_165_partial_creation_and_rebuild_preserve_known_kinds() {
    use crate::entry::EntryKind;
    let tmp = TempDir::new("partial-kind");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let denied = || auto::Warning {
        path: "blocked".into(),
        reason: "Access denied".into(),
    };
    cache::with_test_dir(&root.join("local"), || {
        let save = |snapshot: &WalkSnapshot| {
            let plan = plan_snapshot(
                &root,
                snapshot,
                FileListWriteOptions {
                    allow_root_overwrite: true,
                    propagate_to_ancestors: false,
                },
                &|| false,
            )
            .unwrap();
            let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
            assert_eq!(report.status, FileListWriteStatus::Completed);
            assert_eq!(skip, None);
        };
        let mut fresh = WalkSnapshot::for_root(&root).unwrap();
        for n in 0..11000 {
            fresh.push(
                root.join(format!("public/document_{n:06}_test.txt")),
                Some(EntryKind::file()),
            );
        }
        fresh.walked.as_mut().unwrap().warnings.push(denied());
        save(&fresh);
        assert!(fs::read_to_string(&list)
            .unwrap()
            .lines()
            .any(|l| l == "blocked"));
        fresh.walked.as_mut().unwrap().warnings.clear();
        fresh.push(root.join("blocked/old"), Some(EntryKind::link_unknown()));
        fresh.push(root.join("blocked2/remove"), Some(EntryKind::file()));
        save(&fresh);
        fresh.retain(|p| !p.ends_with("old") && !p.ends_with("remove"));
        fresh.walked.as_mut().unwrap().warnings.push(denied());
        cache::KIND_PATH_BYTES.set(usize::MAX);
        save(&fresh);
        assert!(cache::KIND_PATH_BYTES.get() <= 2 * 40 * 1024);
        let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
        let row = hit.rows(&root).find(|(p, _)| p.ends_with("old")).unwrap();
        assert_eq!(row.1.unwrap().display, EntryKind::link_unknown().display);
        assert!(!hit.paths(&root).any(|p| p.ends_with("remove")));

        // Edit the same file after kind verification, hiding the change
        // from length/mtime checks. A stale plan must never publish.
        let before = fs::read_to_string(&list).unwrap();
        let peer = before.replace("old", "new");
        assert_ne!(before, peer);
        let modified = list.metadata().unwrap().modified().unwrap();
        let changed = std::cell::Cell::new(false);
        cache::KIND_PATH_BYTES.set(usize::MAX);
        let pending = plan_snapshot(
            &root,
            &fresh,
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
            &|| {
                if cache::KIND_PATH_BYTES.get() != usize::MAX && !changed.replace(true) {
                    fs::write(&list, &peer).unwrap();
                    fs::File::options()
                        .write(true)
                        .open(&list)
                        .unwrap()
                        .set_modified(modified)
                        .unwrap();
                }
                false
            },
        );
        assert!(changed.get());
        if let Ok(plan) = pending {
            assert_eq!(
                execute_filelist_write_plan(&plan, &|| false).status,
                FileListWriteStatus::Failed
            );
        }
        assert_eq!(fs::read_to_string(&list).unwrap(), peer);
        fs::write(&list, before).unwrap();
        save(&fresh);

        // The cache read and rollback snapshot must share one preflight.
        cache::CACHE_BYTES.set(0);
        let edited = std::cell::Cell::new(false);
        let plan = plan_snapshot(
            &root,
            &fresh,
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
            &|| {
                if cache::CACHE_BYTES.get() > 0 && !edited.replace(true) {
                    fs::write(&list, "peer-edit\n").unwrap();
                }
                false
            },
        );
        assert!(edited.get());
        assert!(plan.is_err());
        assert_eq!(fs::read_to_string(&list).unwrap(), "peer-edit\n");
    });
}

#[test]
fn tc_165_partial_rebuild_filters_retained_rows_incrementally() {
    let tmp = TempDir::new("partial-retain");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    snapshot
        .walked
        .as_mut()
        .unwrap()
        .warnings
        .push(auto::Warning {
            path: "blocked".into(),
            reason: "Access denied".into(),
        });
    let options = FileListWriteOptions {
        allow_root_overwrite: true,
        propagate_to_ancestors: false,
    };
    let old = "blocked/first\n../outside\n";
    fs::write(&list, old).unwrap();
    let stopped = std::cell::Cell::new(false);
    let err = plan_walked_rows(
        &root,
        snapshot.rows(),
        options,
        snapshot.walked.as_ref(),
        &|path| {
            assert_eq!(path, root.join("blocked").join("first"));
            stopped.set(true);
            false
        },
        &|| stopped.get(),
    )
    .unwrap_err();
    assert_eq!(err.status, FileListWriteStatus::Canceled);
    assert_eq!(fs::read_to_string(&list).unwrap(), old);
    // Without cancellation the unsafe suffix must still prevent a write.
    assert!(plan_snapshot(&root, &snapshot, options, &|| false).is_err());
    assert_eq!(fs::read_to_string(&list).unwrap(), old);
}

#[test]
fn tc_165_partial_rebuild_normalizes_legacy_rows_once_in_first_seen_order() {
    let tmp = TempDir::new("partial-legacy");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let blocked = root.join("blocked");
    let first = blocked.join("first");
    let old = format!(
        "\u{feff}# comment\r\nblocked/first\r\n{}\n./blocked/second\nblocked\\second\n\"blocked/with space \"\nblocked2/other\n",
        blocked.join("second").display()
    );
    fs::write(&list, old).unwrap();
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    snapshot.push(first, None);
    snapshot
        .walked
        .as_mut()
        .unwrap()
        .warnings
        .push(auto::Warning {
            path: "blocked".into(),
            reason: "Access denied".into(),
        });
    let plan = plan_snapshot(
        &root,
        &snapshot,
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(plan.created_entries, 4);
    let (report, _) = execute_filelist_write_plan_with_cache(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Completed);
    assert_eq!(
        fs::read_to_string(list).unwrap(),
        "blocked/first\nblocked/second\n\"blocked/with space \"\nblocked\n"
            .replace('/', std::path::MAIN_SEPARATOR_STR)
    );
}

#[cfg(unix)]
#[test]
fn tc_237_cached_link_target_survives_publication_and_partial_rebuild() {
    use crate::entry::EntryKind;
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("link-kind-cache");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    fs::write(root.join("plain"), []).unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::create_dir(root.join("hidden")).unwrap();
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    for (name, target) in [
        ("to-file", "../plain"),
        ("to-dir", "../folder"),
        ("broken", "../missing"),
    ] {
        let path = root.join("hidden").join(name);
        symlink(target, &path).unwrap();
        snapshot.push(path, Some(EntryKind::link_unknown()));
    }
    for n in 0..12000 {
        snapshot.push(
            root.join(format!("ordinary_entry_{n:06}.txt")),
            Some(EntryKind::file()),
        );
    }
    let publish = |snapshot: &WalkSnapshot| {
        let plan = plan_snapshot(
            &root,
            snapshot,
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
            &|| false,
        )
        .unwrap();
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skip, None);
    };
    cache::with_test_dir(&root.join("local"), || publish(&snapshot));
    fs::remove_file(root.join("plain")).unwrap();
    fs::remove_dir(root.join("folder")).unwrap();
    for client in ["peer", "peer2"] {
        if client == "peer2" {
            snapshot.retain(|p| !p.starts_with(root.join("hidden")));
            snapshot
                .walked
                .as_mut()
                .unwrap()
                .warnings
                .push(auto::Warning {
                    path: "hidden".into(),
                    reason: "denied".into(),
                });
            cache::with_test_dir(&root.join("local"), || publish(&snapshot));
        }
        cache::with_test_dir(&root.join(client), || {
            let codes = cache::preserved_kinds(&list, &|| false).unwrap();
            let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
            let links = hit
                .rows(&root)
                .zip(codes)
                .filter_map(|((p, k), code)| {
                    let k = k?;
                    if !k.is_link() {
                        return None;
                    }
                    assert_eq!(
                        k.is_dir, None,
                        "a snapshot must not authorize a live action"
                    );
                    Some((p.file_name().unwrap().to_string_lossy().into_owned(), code))
                })
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(links["to-file"], 4);
            assert_eq!(links["to-dir"], 5);
            assert_eq!(links["broken"], 3);
        });
    }
}

#[test]
fn tc_237_cached_stream_skips_discovery_only_without_child_candidates() {
    let tmp = TempDir::new("cached-discovery");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    cache::with_test_dir(&root.join("private"), || {
        let mut paths: Vec<_> = (0..12000)
            .map(|i| root.join(format!("資料_{i:05}_inventory_record.csv")))
            .collect();
        paths.push(list.clone());
        let root_count = paths.len();
        paths.extend([
            root.join("sub/FILELIST.TXT"),
            root.join("sub/CopyFileList.txt"),
        ]);
        let read = |depth| {
            let mut got = Vec::<PathBuf>::new();
            cache::CACHE_BYTES.set(0);
            let total = filelist_reader::read_stream(
                &list,
                &root,
                &mut FileListSelection::hierarchy((true, true)),
                depth,
                None,
                || false,
                |row| row.collect_into(&mut got),
            )
            .unwrap();
            assert!(cache::CACHE_BYTES.get() > 0);
            (got, total)
        };
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        let (rows, total) = read(MaxDepth::unlimited());
        assert_eq!(rows, paths);
        assert_eq!(total, Some(paths.len()), "no child discovery pass needed");

        // A cancellation at the last callback must survive skipping discovery.
        let emitted = std::cell::Cell::new(0);
        let result = filelist_reader::read_stream(
            &list,
            &root,
            &mut FileListSelection::hierarchy((true, true)),
            MaxDepth::unlimited(),
            None,
            || emitted.get() == paths.len(),
            |_| emitted.set(emitted.get() + 1),
        );
        assert_eq!(emitted.get(), paths.len());
        assert!(result.is_err());

        for name in ["FileList.txt", "filelist.txt", "FileList.cache"] {
            let mut with_child = paths.clone();
            with_child.push(root.join("sub").join(name));
            write_filelist(&root, &with_child, "FileList.txt", false).unwrap();
            let (rows, total) = read(MaxDepth::unlimited());
            assert_eq!(rows, with_child);
            assert_eq!(total, None, "late child must trigger hierarchy discovery");
            let (limited, total) = read(MaxDepth::limited(1).unwrap());
            assert_eq!(limited, paths[..root_count]);
            assert_eq!(total, Some(limited.len()));
        }
    });
}

#[test]
fn tc_237_nested_cache_reference_survives_projection() {
    use sha2::{Digest, Sha256};
    for count in [0, 12000] {
        let tmp = TempDir::new("cache-child-projection");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.cache");
        let mut rows = (0..count)
            .map(|i| root.join(format!("inventory_record_{i:05}.txt")))
            .collect::<Vec<_>>();
        rows.push(root.join("sub").join("FileList.cache"));
        plan_filelist_write(&root, &rows, Default::default())
            .unwrap()
            .write_standalone(&|| false)
            .unwrap();
        cache::with_test_dir(&root.join("private"), || {
            let read = || {
                let hit = cache::load(&list, &root, Some("zzzz"), &|| false)
                    .unwrap()
                    .unwrap();
                assert!(hit.has_child_candidate);
                assert_eq!(hit.projected_total, None);
                assert!(hit.paths(&root).eq(rows.iter().cloned()));
            };
            read();
            read();
            // A forged flag cannot inherit the previous verification record.
            let mut old = fs::read(&list).unwrap();
            let end = u32::from_le_bytes(old[8..12].try_into().unwrap()) as usize;
            let prefix = u32::from_le_bytes(old[156..160].try_into().unwrap()) as usize;
            old[160 + prefix] &= !1;
            let tag = Sha256::digest(&old[..end]);
            old[end..end + 32].copy_from_slice(&tag);
            fs::write(&list, old).unwrap();
            assert!(cache::load(&list, &root, Some("zzzz"), &|| false).is_err());
        });
    }
}

#[test]
fn tc_235_flat_cache_builds_requested_paths_only_without_hierarchy() {
    let temp = TempDir::new("direct-cache");
    let root = temp.path().canonicalize().unwrap();
    let requested = root.join("linked");
    let list = root.join("FileList.txt");
    let mut paths: Vec<_> = (0..12000)
        .map(|i| root.join("資料").join(format!("entry-{i:06}-report.csv")))
        .collect();
    paths.push(list.clone());
    paths.push(root.join("sub").join("copyfilelist.txt"));
    cache::with_test_dir(&root.join("private"), || {
        for nested in [false, true] {
            if nested {
                paths.push(root.join("sub").join("filelist.txt"));
            }
            write_filelist(&root, &paths, "FileList.txt", false).unwrap();
            let mut seen = 0;
            let mut direct = None;
            FileListSelection::stream_gui_root(
                &list,
                &root,
                Some(crate::indexer::GuiRoot {
                    requested: &requested,
                    try_send: &|_| Ok(false),
                }),
                (true, true),
                MaxDepth::unlimited(),
                || false,
                |row| match row {
                    FileListRow::CacheCapacity { rows, projected } => {
                        assert_eq!(seen, 0);
                        assert_eq!(rows, paths.len());
                        assert!(direct.replace(projected).is_none());
                    }
                    FileListRow::Entry(path, _) => {
                        let expected = if nested {
                            paths[seen].clone()
                        } else {
                            requested.join(paths[seen].strip_prefix(&root).unwrap())
                        };
                        assert_eq!(path.as_os_str(), expected.as_os_str());
                        seen += 1;
                    }
                    FileListRow::NestedReference => unreachable!(),
                },
            )
            .unwrap();
            assert_eq!(direct, Some(!nested));
            assert_eq!(seen, paths.len());
        }
    });
}

#[test]
fn tc_237_standalone_policy_roundtrips_small_and_staged_rows() {
    for count in [0, 2, 12000] {
        let tmp = TempDir::new("standalone-policy");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.cache");
        let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
        for i in 0..count {
            let name = format!("#report_{i:06}_from_inventory.txt");
            snapshot.push(root.join(name), Some(EntryKind::file()));
        }
        let plan =
            plan_snapshot(&root, &snapshot, FileListWriteOptions::default(), &|| false).unwrap();
        let plan = auto::managed_plan(plan).unwrap();
        plan.write_standalone(&|| false).unwrap();
        assert!(!root.join("FileList.txt").exists());
        let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
        assert!(hit.header.starts_with(b"#@FlistWalker AutoUpdate=true\n"));
        assert_eq!(
            cache::standalone_header(&list, &|| false).unwrap(),
            hit.header
        );
        let (text, kinds) = cache::standalone_snapshot(&list, &|| false).unwrap();
        assert_eq!(auto::cache_prefix(&text), Some(hit.header.len()));
        assert_eq!(&text[..hit.header.len()], hit.header);
        assert_eq!(kinds, snapshot.kinds);
        if count > 0 {
            assert!(
                text[hit.header.len()..].starts_with(b"\"#report_000000_from_inventory.txt\"\n")
            );
        }
        assert!(hit.paths(&root).eq(snapshot.paths.iter().cloned()));
        assert!(hit
            .rows(&root)
            .all(|(_, kind)| kind.is_some_and(|kind| kind.display == EntryKind::file().display)));
    }
}

#[test]
fn tc_237_small_plain_paths_skip_peer_but_keep_stream_hints_and_queries() {
    let tmp = TempDir::new("small-paths");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    for n in 0..100 {
        snapshot.push(
            root.join(format!("item-{n:03}.txt")),
            Some(EntryKind::file()),
        );
    }
    let plan = plan_snapshot(&root, &snapshot, Default::default(), &|| false).unwrap();
    cache::with_test_dir(&root.join("private"), || {
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skip, None);
        cache::CACHE_BYTES.set(0);
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap(),
            snapshot.paths
        );
        assert_eq!(cache::CACHE_BYTES.get(), 0);
        let mut hints = Vec::new();
        let selection = FileListSelection::stream_hierarchy_level(
            &list,
            &root,
            (true, true),
            MaxDepth::unlimited(),
            || false,
            |row| {
                if let FileListRow::Entry(_, hint) = row {
                    hints.push(hint.unwrap().display);
                }
            },
        )
        .unwrap();
        assert!(selection.from_cache);
        assert_eq!(hints, vec![EntryKind::file().display; 100]);
        cache::CACHE_BYTES.set(0);
        let (paths, total) = filelist_reader::read_hierarchy(
            &list,
            &root,
            (true, true),
            MaxDepth::unlimited(),
            Some("item"),
            || false,
        )
        .unwrap();
        assert_eq!(paths, snapshot.paths);
        assert_eq!(total, 100);
        assert!(cache::CACHE_BYTES.get() > 0);
        fs::remove_file(list).unwrap();
        cache::CACHE_BYTES.set(0);
        assert_eq!(
            parse_filelist(&root.join("FileList.cache"), &root, true, true).unwrap(),
            snapshot.paths
        );
        assert!(cache::CACHE_BYTES.get() > 0);
    });
}

#[test]
fn tc_237_shared_cache_accelerates_small_text_and_stands_alone() {
    let tmp = TempDir::new("shared-small");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let cache = root.join("FileList.cache");
    let mut snapshot = WalkSnapshot::for_root(&root).unwrap();
    snapshot.push(root.join("#quoted"), Some(EntryKind::file()));
    let plan = plan_snapshot(&root, &snapshot, Default::default(), &|| false).unwrap();
    plan.write_standalone(&|| false).unwrap();
    let text = String::from_utf8(cache::standalone_snapshot(&cache, &|| false).unwrap().0).unwrap();
    assert!(text.ends_with("\"#quoted\"\n"));
    fs::write(&list, &text).unwrap();
    cache::with_test_dir(&root.join("pc2"), || {
        cache::NO_VERSION.set(true);
        cache::SOURCE_READS.set(0);
        let hit = cache::load(&list, &root, None, &|| false).unwrap().unwrap();
        assert!(hit.paths(&root).eq(snapshot.paths.iter().cloned()));
        assert_eq!(cache::SOURCE_READS.get(), 1);
        fs::write(&list, text.replace("#quoted", "#edited")).unwrap();
        assert!(cache::load(&list, &root, None, &|| false)
            .unwrap()
            .is_none());
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap(),
            [root.join("#edited")]
        );
    });
    fs::remove_file(&list).unwrap();
    assert_eq!(find_filelist(&root), Some(cache));
    assert_eq!(
        build_index(&root, true, true, true).unwrap(),
        snapshot.paths
    );
}

#[test]
fn tc_237_small_publication_seeds_shared_only() {
    for (text, kinds) in [
        (&b""[..], &b""[..]),
        (&b"#@FlistWalker AutoUpdate=false\n"[..], &b""[..]),
        (&b"#@FlistWalker AutoUpdate=false\nitem\n"[..], &[1][..]),
    ] {
        let tmp = TempDir::new("small-shared-publication");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.txt");
        let local = root.join("private");
        let cache_path = root.join("FileList.cache");
        let parent = filelist_writer::filelist_directory_identity(&root).unwrap();
        fs::write(&list, text).unwrap();
        cache::with_test_dir(&local, || {
            assert_eq!(
                cache::publish_detailed(&list, text, &|| false, None),
                Err(cache::CacheSkip::TooSmall)
            );
            assert!(!cache_path.exists());
            assert!(!cache::current_kinds(&list, text, kinds, &|| false));
            cache::publish_inner(&list, text, &|| false, None, Some(&parent), kinds).unwrap();
            assert!(cache::current_kinds(&list, text, kinds, &|| false));
            assert!(!local.exists());
            assert!(root.join("FileList.heatmap").is_file());
            let (bytes, codes) = cache::standalone_snapshot(&cache_path, &|| false).unwrap();
            assert_eq!(bytes, text);
            assert_eq!(codes, kinds);
        });
    }
}

#[test]
fn tc_237_noncanonical_text_publication_stays_private() {
    let tmp = TempDir::new("noncanonical-shared");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let text = (0..12000)
        .map(|i| format!("  report_{i:06}_from_inventory.txt  \n"))
        .collect::<String>();
    fs::write(&list, &text).unwrap();
    let parent = filelist_writer::filelist_directory_identity(&root).unwrap();
    cache::with_test_dir(&root.join("pc1"), || {
        assert_eq!(
            cache::publish_created(&list, &parent, text.as_bytes(), &|| false, None),
            Err(cache::CacheSkip::SharedStorage)
        );
        assert!(cache::location(&list).unwrap().is_file());
    });
    assert!(!root.join("FileList.cache").exists());
    assert!(!root.join("FileList.heatmap").exists());

    let canonical = text.replace("  ", "");
    fs::write(&list, &canonical).unwrap();
    cache::publish_created(&list, &parent, canonical.as_bytes(), &|| false, None).unwrap();
    let (decoded, _) = cache::standalone_snapshot(&root.join("FileList.cache"), &|| false).unwrap();
    assert_eq!(decoded, canonical.as_bytes());
}

#[test]
fn tc_237_standalone_projects_verified_rows_but_checks_every_frame() {
    let tmp = TempDir::new("standalone-query");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.cache");
    let entries = (0..4096)
        .map(|i| {
            let name = if i == 1025 { "資料xyz" } else { "写真" };
            root.join(format!("{name}_{i:05}.txt"))
        })
        .collect::<Vec<_>>();
    plan_filelist_write(&root, &entries, Default::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    cache::with_test_dir(&root.join("private"), || {
        let load = |q| {
            cache::load(&list, &root, Some(q), &|| false)
                .unwrap()
                .unwrap()
        };
        cache::ROW_CHECKS.set(0);
        assert!(load("xyz").paths(&root).any(|p| p == entries[1025]));
        assert_eq!(cache::ROW_CHECKS.get(), 1);
        for q in ["xyz", "資料"] {
            let hit = load(q);
            assert_eq!(hit.projected_total, Some(entries.len()));
            assert!(hit.paths(&root).eq([entries[1025].clone()]));
        }
        assert_eq!(load("qqq").row_count(), 0);
        assert!(load("!xyz").paths(&root).eq(entries.iter().cloned()));
        assert_eq!(cache::ROW_CHECKS.get(), 1);

        let mut bytes = fs::read(&list).unwrap();
        let mtime = list.metadata().unwrap().modified().unwrap();
        let restore = |data: &[u8]| {
            fs::write(&list, data).unwrap();
            fs::File::options()
                .write(true)
                .open(&list)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        };
        // Neither query needs the damaged last frame, even when no rows match.
        *bytes.last_mut().unwrap() ^= 1;
        restore(&bytes);
        for q in ["xyz", "qqq"] {
            assert!(cache::load(&list, &root, Some(q), &|| false).is_err());
        }
        *bytes.last_mut().unwrap() ^= 1;
        restore(&bytes);
        cache::CACHE_BYTES.set(0);
        assert!(
            cache::load(&list, &root, Some("xyz"), &|| cache::CACHE_BYTES.get()
                >= bytes.len())
            .is_err()
        );
        fs::write(root.join("FileList.heatmap"), b"broken").unwrap();
        assert!(load("xyz").paths(&root).eq(entries.iter().cloned()));
    });
}

#[test]
fn tc_237_proof_collisions_preserve_two_lists_without_more_private_indexes() {
    let tmp = TempDir::new("proof-collision");
    let base = tmp.path().canonicalize().unwrap();
    let profile = base.join("private");
    let entries = (0..2048)
        .map(|n| base.join(format!("entry_{n:05}.txt")))
        .collect::<Vec<_>>();
    plan_filelist_write(&base, &entries, Default::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    // Find two canonical names sharing their first byte but not their second.
    let mut seen = std::collections::HashMap::new();
    let (a, b) = (0..4096)
        .find_map(|n| {
            let path = base.join(format!("share{n}")).join("FileList.cache");
            let key = cache::slot_key(&path);
            let (prior, second) = seen.insert(key[0], (path.clone(), key[1]))?;
            (second != key[1]).then_some((prior, path))
        })
        .unwrap();
    for path in [&a, &b] {
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::copy(base.join("FileList.cache"), path).unwrap();
    }
    cache::with_test_dir(&profile, || {
        assert_eq!(cache::location(&a), cache::location(&b));
        cache::ROW_CHECKS.set(0);
        for path in [&a, &b, &a, &b] {
            let root = path.parent().unwrap();
            assert_eq!(
                parse_filelist(path, root, true, true).unwrap().len(),
                entries.len()
            );
        }
        assert_eq!(cache::ROW_CHECKS.get(), 2);
    });
}

#[test]
fn tc_237_inspection_rechecks_frames_and_binds_the_body_to_its_record() {
    use sha2::{Digest, Sha256};
    let tmp = TempDir::new("standalone-body");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.cache");
    let rows = (0..2048)
        .map(|n| root.join(format!("item-{n}.txt")))
        .collect::<Vec<_>>();
    auto::managed_plan(plan_filelist_write(&root, &rows, Default::default()).unwrap())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    let (text, _) = cache::standalone_snapshot(&list, &|| false).unwrap();
    let profile = root.join("profile");
    let inspect = || cache::standalone_inspection(&list, &|| false, |_| true);
    cache::ROW_CHECKS.set(0);
    cache::with_test_dir(&profile, || {
        let header = cache::standalone_inspection(&list, &|| false, |_| false).unwrap();
        assert!(header.body.is_none());
        assert!(!header.header.is_empty());
        assert_eq!(cache::ROW_CHECKS.get(), 0);
        let first = inspect().unwrap();
        assert_eq!(first.text, <[u8; 32]>::from(Sha256::digest(&text)));
        assert_eq!(
            first.body.unwrap(),
            <[u8; 32]>::from(Sha256::digest(&text[first.header.len()..]))
        );
        assert_eq!(cache::ROW_CHECKS.get(), 1);
    });
    cache::with_test_dir(&profile, || {
        cache::CACHE_BYTES.set(0);
        let verified = inspect().unwrap();
        assert_eq!(cache::ROW_CHECKS.get(), 1);
        assert_eq!(
            cache::CACHE_BYTES.get() as u64,
            list.metadata().unwrap().len()
        );
        let record = fs::read_dir(&profile)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mut bad = fs::read(&record).unwrap();
        *bad.last_mut().unwrap() ^= 1;
        fs::write(record, bad).unwrap();
        assert_eq!(inspect().unwrap().body, verified.body);
        assert_eq!(cache::ROW_CHECKS.get(), 2);
        let mut broken = fs::read(&list).unwrap();
        *broken.last_mut().unwrap() ^= 1;
        fs::write(&list, broken).unwrap();
        assert!(inspect().is_err());
        assert!(cache::standalone_inspection(&list, &|| true, |_| true).is_err());
    });
}

#[test]
fn tc_237_standalone_reuses_only_fully_checked_content() {
    use sha2::{Digest, Sha256};
    let tmp = TempDir::new("standalone-proof");
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("share");
    fs::create_dir(&root).unwrap();
    let list = root.join("FileList.cache");
    let entries: Vec<_> = (0..4096)
        .map(|i| root.join(format!("資料_{i:05}")))
        .collect();
    plan_filelist_write(&root, &entries, FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    fs::remove_file(root.join("FileList.heatmap")).unwrap();
    let image = fs::read(&list).unwrap();
    let read = || assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), entries);
    let profile = base.join("pc");
    cache::ROW_CHECKS.set(0);
    cache::with_test_dir(&profile, || {
        cache::standalone_header(&list, &|| false).unwrap();
        read();
        assert_eq!(cache::ROW_CHECKS.get(), 1);
    });
    cache::with_test_dir(&profile, || {
        read();
        assert_eq!(cache::ROW_CHECKS.get(), 1, "repeat read rebuilt the list");
        // Maintenance needs the actual text even after an ordinary read.
        let (text, _) = cache::standalone_snapshot(&list, &|| false).unwrap();
        assert!(text.ends_with("資料_04095\n".as_bytes()));
        assert_eq!(cache::ROW_CHECKS.get(), 2);
    });
    cache::with_test_dir(&base.join("second"), || {
        read();
        assert_eq!(cache::ROW_CHECKS.get(), 3);
    });
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    cache::with_test_dir(&profile, || {
        cache::NO_VERSION.set(true);
        let mtime = list.metadata().unwrap().modified().unwrap();
        let reject = |bytes: &[u8]| {
            fs::write(&list, bytes).unwrap();
            fs::File::options()
                .write(true)
                .open(&list)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
            let mut delivered = 0;
            let result =
                parse_filelist_stream(&list, &root, true, true, || false, |_, _| delivered += 1);
            assert!(result.is_err());
            assert_eq!(delivered, 0);
        };
        // The directory still matches, but a late frame has been damaged.
        let mut damaged = image.clone();
        *damaged.last_mut().unwrap() ^= 1;
        reject(&damaged);
        // A different, internally consistent directory with a wrong text digest
        // must never inherit the old verification result.
        let mut changed = image.clone();
        changed[48] ^= 1;
        let end = u32::from_le_bytes(changed[8..12].try_into().unwrap()) as usize;
        let tag = Sha256::digest(&changed[..end]);
        changed[end..end + 32].copy_from_slice(&tag);
        reject(&changed);
        assert_eq!(cache::ROW_CHECKS.get(), 4);
    });
}

#[test]
fn tc_237_standalone_small_proof_stays_in_memory() {
    let tmp = TempDir::new("standalone-small-proof");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.cache");
    let entries = [root.join("small")];
    plan_filelist_write(&root, &entries, FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    let profile = root.join("private");
    cache::with_test_dir(&profile, || {
        cache::ROW_CHECKS.set(0);
        for _ in 0..2 {
            assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), entries);
        }
        assert_eq!(cache::ROW_CHECKS.get(), 1);
        assert!(!profile.exists());
        let mut image = fs::read(&list).unwrap();
        *image.last_mut().unwrap() ^= 1;
        fs::write(&list, image).unwrap();
        assert!(parse_filelist(&list, &root, true, true).is_err());
    });
}

#[test]
fn tc_237_standalone_proof_is_optional_and_never_published_on_cancel() {
    let tmp = TempDir::new("standalone-proof-fallback");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.cache");
    let entries: Vec<_> = (0..4096)
        .map(|i| root.join(format!("folder/entry_{i:05}.txt")))
        .collect();
    plan_filelist_write(&root, &entries, FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    let read = || assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), entries);
    let unavailable = root.join("blocked");
    fs::write(&unavailable, "occupied").unwrap();
    cache::with_test_dir(&unavailable, || {
        cache::ROW_CHECKS.set(0);
        read();
        read();
        assert_eq!(cache::ROW_CHECKS.get(), 2);
        assert_eq!(fs::read(&unavailable).unwrap(), b"occupied");
    });
    cache::with_test_dir(&root.join("private"), || {
        let key = cache::slot_key(&list.canonicalize().unwrap());
        let proof = root
            .join("private")
            .join(format!("{:02x}.verified", key[0]));
        cache::ROW_CHECKS.set(0);
        assert!(cache::load(&list, &root, None, &|| cache::ROW_CHECKS.get() > 0).is_err());
        assert!(!proof.exists());
        read();
        let original = fs::read(&proof).unwrap();
        fs::write(&proof, b"invalid").unwrap();
        read();
        assert_eq!(fs::read(&proof).unwrap(), original);
        read();
        assert_eq!(cache::ROW_CHECKS.get(), 3);
    });
    // Simulate a replacement while preparing to save the verification record.
    let profile = root.join("new-profile");
    cache::with_test_dir(&profile, || {
        let moved = root.join("old.cache");
        let result = cache::load(&list, &root, None, &|| {
            if profile.is_dir() && !moved.exists() {
                fs::rename(&list, &moved).unwrap();
                fs::write(&list, b"replaced").unwrap();
            }
            false
        });
        assert!(moved.exists());
        assert!(result.is_err(), "returned rows from a replaced list");
    });
}

#[test]
fn tc_237_standalone_requires_its_own_key_and_validates_before_delivery() {
    let tmp = TempDir::new("standalone-key");
    let root = tmp.path().canonicalize().unwrap();
    let cache = root.join("FileList.cache");
    let entries: Vec<_> = (0..12000)
        .map(|i| root.join(format!("report_{i:06}_from_inventory.txt")))
        .collect();
    let list = write_filelist(&root, &entries, "FileList.txt", false).unwrap();
    assert!(cache.is_file());
    let bytes = fs::read(&list).unwrap();
    fs::remove_file(list).unwrap();
    assert_eq!(find_filelist(&root).as_ref(), Some(&cache));
    assert_eq!(
        cache::standalone_snapshot(&cache, &|| false).unwrap().0,
        bytes
    );
    assert_eq!(build_index(&root, true, true, true).unwrap(), entries);

    // Older text-only accelerators cannot stand in for the original.
    use sha2::{Digest, Sha256};
    let mut legacy = fs::read(&cache).unwrap();
    legacy[16..48].copy_from_slice(&Sha256::digest(b"FileList.txt"));
    let end = u32::from_le_bytes(legacy[8..12].try_into().unwrap()) as usize;
    let tag = Sha256::digest(&legacy[..end]);
    legacy[end..end + 32].copy_from_slice(&tag);
    fs::write(&cache, legacy).unwrap();
    assert!(cache::standalone_header(&cache, &|| false).is_err());
    assert!(cache::standalone_snapshot(&cache, &|| false).is_err());
    assert_eq!(
        find_filelist(&root),
        None,
        "a leftover accelerator is not a list"
    );

    plan_filelist_write(&root, &entries, FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    fs::remove_file(root.join("FileList.heatmap")).unwrap();
    assert!(cache::standalone_snapshot(&cache, &|| true).is_err());
    assert_eq!(find_filelist(&root).as_ref(), Some(&cache));
    assert_eq!(build_index(&root, true, true, true).unwrap(), entries);

    let check = |cancel: &dyn Fn() -> bool| {
        let mut delivered = 0;
        let result =
            parse_filelist_stream(&cache, &root, true, true, cancel, |_, _| delivered += 1);
        assert!(result.is_err());
        assert_eq!(delivered, 0);
    };
    let calls = std::cell::Cell::new(0);
    check(&|| {
        calls.set(calls.get() + 1);
        calls.get() >= 8
    });
    let mut image = fs::read(&cache).unwrap();
    *image.last_mut().unwrap() ^= 1;
    fs::write(&cache, image).unwrap();
    assert!(cache::standalone_snapshot(&cache, &|| false).is_err());
    check(&|| false);
}

#[test]
fn tc_237_standalone_roundtrip_preserves_text_priority_and_live_filters() {
    let tmp = TempDir::new("standalone-filters");
    let root = tmp.path().canonicalize().unwrap();
    let dir = root.join("資料");
    let file = root.join("#note.txt");
    let inner = dir.join("deep.txt");
    fs::create_dir(&dir).unwrap();
    fs::write(&file, "").unwrap();
    fs::write(&inner, "").unwrap();
    let entries = [dir.clone(), file.clone(), inner.clone()];
    plan_filelist_write(&root, &entries, FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    assert!(!root.join("FileList.txt").exists());
    assert_eq!(find_filelist(&root), Some(root.join("FileList.cache")));
    fs::write(root.join("added-later.txt"), "").unwrap();
    assert_eq!(build_index(&root, true, true, true).unwrap(), entries);
    assert_eq!(build_index(&root, true, false, true).unwrap(), [dir]);
    assert_eq!(
        build_index_with_max_depth(&root, true, true, false, MaxDepth::limited(1).unwrap())
            .unwrap(),
        [file]
    );
    fs::write(root.join("FILELIST.TXT"), "replacement.txt\n").unwrap();
    assert_eq!(
        build_index(&root, true, true, true).unwrap(),
        [root.join("replacement.txt")]
    );
}

#[test]
fn tc_237_standalone_empty_list_is_a_snapshot() {
    let tmp = TempDir::new("standalone-empty");
    let root = tmp.path().canonicalize().unwrap();
    plan_filelist_write(&root, &[], FileListWriteOptions::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    assert_eq!(find_filelist(&root), Some(root.join("FileList.cache")));
    assert!(build_index(&root, true, true, true).unwrap().is_empty());
}

#[test]
fn tc_165_standalone_cancel_before_cache_commit_restores_maps() {
    let tmp = TempDir::new("cache-cancel");
    let root = tmp.path().canonicalize().unwrap();
    let plan =
        plan_filelist_write(&root, &[root.join("item")], FileListWriteOptions::default()).unwrap();
    let maps = root.join("FileList.heatmap");
    let result = plan.write_standalone(&|| maps.exists());
    assert!(result.is_err());
    assert!(!root.join("FileList.cache").exists());
    assert!(!maps.exists(), "canceled creation left the heatmap");
}

#[test]
fn tc_165_standalone_directory_sync_error_restores_both_files() {
    let tmp = TempDir::new("cache-sync");
    let root = tmp.path().canonicalize().unwrap();
    let plan = |entry: &str| {
        plan_filelist_write(&root, &[root.join(entry)], FileListWriteOptions::default()).unwrap()
    };
    plan("old").write_standalone(&|| false).unwrap();
    let snapshot =
        || ["FileList.cache", "FileList.heatmap"].map(|name| fs::read(root.join(name)).unwrap());
    let old = snapshot();
    for fail_at in 0..=1 {
        let plan = plan("new").standalone_plan(&|| false).unwrap();
        let mut writes = 0;
        let report =
            execute_filelist_write_plan_with(&plan, &|| false, &mut |target, bytes, phase, fp| {
                if matches!(phase, FileListReplacementPhase::Commit) {
                    writes += 1;
                    if writes == fail_at + 1 {
                        return write_filelist_target_with_sync_for_test(
                            target,
                            bytes,
                            phase,
                            fp,
                            |_| Err(std::io::Error::other("injected sync failure")),
                        );
                    }
                }
                write_filelist_target_atomically(target, bytes, phase, fp)
            });
        assert_eq!(report.status, FileListWriteStatus::Failed);
        assert!(
            report.summary().contains("injected sync failure"),
            "{report:?}"
        );
        assert_eq!(report.rolled_back.len(), fail_at + 1);
        assert!(report.rollback_failed.is_empty());
        assert_eq!(snapshot(), old);
    }
}

#[test]
fn tc_165_standalone_final_cancel_check_follows_root_enumeration() {
    let tmp = TempDir::new("cache-late-cancel");
    let root = tmp.path().canonicalize().unwrap();
    let entries: Vec<_> = (0..32).map(|i| root.join(format!("entry{i}"))).collect();
    for entry in &entries {
        fs::write(entry, "").unwrap();
    }
    let plan = plan_filelist_write(&root, &entries, Default::default())
        .unwrap()
        .standalone_plan(&|| false)
        .unwrap();
    let maps = root.join("FileList.heatmap");
    let cache = root.join("FileList.cache");
    // Root selection may use direct name checks or enumerate the directory.
    // Cancel after selection and preparation, immediately before the rename.
    let canceled = std::cell::Cell::new(false);
    let report = execute_filelist_write_plan_with(
        &plan,
        &|| canceled.get(),
        &mut |target, bytes, phase, fp| {
            filelist_writer::write_filelist_target_guarded(
                target,
                bytes,
                phase,
                fp,
                None,
                || filelist_writer::check_canceled(&|| canceled.get()),
                || {
                    if target.path == cache {
                        assert!(maps.is_file() && !cache.exists());
                        canceled.set(true);
                    }
                    Ok(())
                },
            )
        },
    );
    assert!(canceled.get());
    assert_eq!(report.exit_code(), 130);
    assert_eq!(report.rolled_back, std::slice::from_ref(&maps));
    assert!(report.rollback_failed.is_empty());
    assert!(!cache.exists() && !maps.exists());
}

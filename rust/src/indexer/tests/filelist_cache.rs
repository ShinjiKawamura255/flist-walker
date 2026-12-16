use super::*;
use crate::indexer::filelist_cache as cache;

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
        write_filelist(&root, &paths, "FileList.txt", false).unwrap();
        let slot = cache::location(&list).unwrap();
        assert!(!slot.exists());
        assert_eq!(parse_filelist(&list, &root, true, true).unwrap(), paths);
        let mut text = fs::read(&list).unwrap();
        text[..6].copy_from_slice(b"edited");
        fs::write(&list, text).unwrap();
        assert_eq!(
            parse_filelist(&list, &root, true, true).unwrap()[0],
            root.join("edited/part_00000/image_00000.png")
        );
    });
}

use super::*;
use crate::indexer::{filelist_cache, tests::TempDir};

fn prepare(root: &Path, name: &str, boundary: &Path, propagate: bool) -> FileListWritePlan {
    plan_filelist_write_cancellable_with_ancestor_boundary(
        root,
        &[root.join(name)],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: propagate,
        },
        boundary,
        &|| false,
    )
    .unwrap()
}

fn save(plan: &FileListWritePlan, cache_only: bool) {
    if cache_only {
        plan.write_standalone(&|| false).unwrap();
    } else {
        let report = execute_filelist_write_plan(plan, &|| false);
        assert_eq!(report.exit_code(), 0, "{}", report.summary());
    }
}

fn parent_rows(dir: &Path) -> String {
    let (text, _) =
        filelist_cache::standalone_snapshot(&dir.join("FileList.cache"), &|| false).unwrap();
    String::from_utf8(text).unwrap().replace('\\', "/")
}

#[test]
fn tc165_ancestor_portable_cache_matches_every_manual_append() {
    for parent_cache in [false, true] {
        for child_cache in [false, true] {
            let tmp = TempDir::new("ancestor-copy");
            let root = tmp.path().canonicalize().unwrap();
            let boundary = root.parent().unwrap();
            let child = root.join("child");
            fs::create_dir(&child).unwrap();
            save(&prepare(&root, "original", boundary, false), parent_cache);
            save(&prepare(&child, "entry", boundary, true), child_cache);
            let reference = if child_cache {
                "child/FileList.cache"
            } else {
                "child/FileList.txt"
            };
            let expected = format!("original\n{reference}\n");
            assert_eq!(parent_rows(&root), expected);
            assert_eq!(child.join("FileList.txt").exists(), !child_cache);
            if parent_cache {
                assert!(!root.join("FileList.txt").exists());
            } else {
                assert_eq!(
                    fs::read_to_string(root.join("FileList.txt"))
                        .unwrap()
                        .replace('\\', "/"),
                    expected
                );
            }
            assert_eq!(prepare(&child, "next", boundary, true).targets().len(), 1);
        }
    }
}

#[test]
fn tc165_ancestor_portable_cache_restores_all_parents_on_cancellation() {
    let tmp = TempDir::new("ancestor-copy-cancel");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let parent = root.join("parent");
    let child = parent.join("child");
    fs::create_dir_all(&child).unwrap();
    save(&prepare(&root, "original", boundary, false), false);
    save(&prepare(&parent, "second", boundary, false), true);
    let files = [
        root.join("FileList.txt"),
        root.join("FileList.cache"),
        root.join("FileList.heatmap"),
        parent.join("FileList.cache"),
        parent.join("FileList.heatmap"),
    ];
    let snapshot = || files.each_ref().map(|path| fs::read(path).unwrap());
    let before = snapshot();
    let plan = prepare(&child, "fresh", boundary, true);
    let canceled = plan.write_standalone(&|| fs::read(&files[1]).unwrap() != before[1]);
    assert_eq!(canceled.unwrap_err().exit_code(), 130);
    assert_eq!(snapshot(), before);
    assert!(!child.join("FileList.cache").exists());
}

#[test]
fn tc165_ancestor_portable_cache_detects_peer_changes_before_commit() {
    let tmp = TempDir::new("ancestor-copy-peer");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(&prepare(&root, "original", boundary, false), false);
    let plan = prepare(&child, "fresh", boundary, true);
    let cache = root.join("FileList.cache");
    fs::write(&cache, b"peer").unwrap();
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(fs::read(&cache).unwrap(), b"peer");
    assert_eq!(fs::read(root.join("FileList.txt")).unwrap(), b"original\n");
    assert!(!child.join("FileList.txt").exists());
}

#[test]
fn tc165_ancestor_portable_cache_keeps_cache_only_child_in_parent_walk() {
    let tmp = TempDir::new("ancestor-cache-walk");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(&prepare(&child, "entry", boundary, false), true);
    let entries = [child.join("FileList.cache"), child.join("FileList.heatmap")];
    let plan = plan_filelist_write(&root, &entries, Default::default()).unwrap();
    save(&plan, false);
    assert_eq!(parent_rows(&root), "child/FileList.cache\n");
}

#[test]
fn tc165_ancestor_portable_cache_accepts_manual_creation_with_automatic_child_only() {
    for auto_parent in [false, true] {
        for cache in [false, true] {
            let tmp = TempDir::new("ancestor-managed");
            let root = tmp.path().canonicalize().unwrap();
            let child = root.join("child");
            fs::create_dir(&child).unwrap();
            let boundary = root.parent().unwrap();
            let parent_plan = prepare(&root, "original", boundary, false);
            let parent_plan = if auto_parent {
                auto::managed_plan(parent_plan).unwrap()
            } else {
                parent_plan
            };
            save(&parent_plan, cache);
            let before = parent_rows(&root);
            let plan = auto::creation_plan_cancellable(
                prepare(&child, "new", boundary, true),
                Some(true),
                &|| false,
            )
            .unwrap();
            let result = plan.write_standalone(&|| false);
            if auto_parent {
                assert!(result
                    .unwrap_err()
                    .summary()
                    .contains("automatically maintained ancestor"));
                assert_eq!(parent_rows(&root), before);
                assert!(!child.join("FileList.cache").exists());
            } else {
                result.unwrap();
                assert_eq!(parent_rows(&root), "original\nchild/FileList.cache\n");
                assert!(parent_rows(&child).contains("AutoUpdate=true"));
            }
        }
    }
}

#[test]
fn tc165_ancestor_portable_cache_tracks_only_highest_priority_text() {
    let tmp = TempDir::new("ancestor-priority");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(&prepare(&root, "preferred", boundary, false), false);
    let secondary = root.join("filelist.txt");
    if secondary.exists() {
        return;
    }
    fs::write(&secondary, "other\n").unwrap();
    save(&prepare(&child, "child-entry", boundary, true), false);
    assert_eq!(parent_rows(&root), "preferred\nchild/FileList.txt\n");
    assert_eq!(
        fs::read_to_string(secondary).unwrap().replace('\\', "/"),
        "other\nchild/FileList.txt\n"
    );
}

#[test]
fn tc165_ancestor_portable_cache_unrelated_child_file_does_not_hide_text_reference() {
    let tmp = TempDir::new("ancestor-foreign-child");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    let foreign = child.join("FileList.cache");
    fs::write(&foreign, b"other application").unwrap();
    save(
        &prepare(&root, "child/FileList.cache", boundary, false),
        false,
    );
    let parent = root.join("FileList.txt");
    fs::File::options()
        .write(true)
        .open(&parent)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
        .unwrap();
    save(&prepare(&child, "new.txt", boundary, true), false);
    assert_eq!(fs::read(&foreign).unwrap(), b"other application");
    assert_eq!(fs::read(child.join("FileList.txt")).unwrap(), b"new.txt\n");
    let expected = "child/FileList.cache\nchild/FileList.txt\n";
    assert_eq!(
        fs::read_to_string(&parent).unwrap().replace('\\', "/"),
        expected
    );
    assert_eq!(parent_rows(&root), expected);
    let rows =
        crate::indexer::build_entries_from_filelist_hierarchy(&parent, &root, true, true, || false)
            .unwrap();
    assert!(rows.contains(&child.join("new.txt")));
}

#[test]
fn tc165_ancestor_portable_cache_rejects_promoted_secondary_text() {
    let tmp = TempDir::new("ancestor-promoted");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(
        &prepare(&root, "child/FileList.txt", boundary, false),
        false,
    );
    let preferred = root.join("FileList.txt");
    let secondary = root.join("filelist.txt");
    let plan = if secondary.exists() {
        // A case-insensitive volume cannot hold both names. Reproduce the
        // planned secondary target with only the surviving name on disk.
        fs::remove_file(&preferred).unwrap();
        fs::write(&secondary, "other\n").unwrap();
        let mut plan = prepare(&child, "child-entry", boundary, false);
        let target = ancestors::append(&secondary, &child.join("FileList.txt"), false, &|| false)
            .unwrap()
            .unwrap();
        plan.targets.insert(0, target);
        plan
    } else {
        fs::write(&secondary, "other\n").unwrap();
        let plan = prepare(&child, "child-entry", boundary, true);
        fs::remove_file(&preferred).unwrap();
        plan
    };
    assert_eq!(plan.targets.len(), 2);
    assert_eq!(plan.targets[0].path, secondary);
    assert!(plan.write_standalone(&|| false).is_err());
    assert_eq!(fs::read(&secondary).unwrap(), b"other\n");
    assert_eq!(parent_rows(&root), "child/FileList.txt\n");
    assert!(!child.join("FileList.cache").exists());
}

#[test]
fn tc165_ancestor_portable_cache_rejects_new_text_before_commit() {
    let tmp = TempDir::new("ancestor-new-text");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(&prepare(&root, "original", boundary, false), true);
    let plan = prepare(&child, "child-entry", boundary, true);
    fs::write(root.join("FileList.txt"), "peer\n").unwrap();
    assert!(plan.write_standalone(&|| false).is_err());
    assert_eq!(parent_rows(&root), "original\n");
    assert_eq!(fs::read(root.join("FileList.txt")).unwrap(), b"peer\n");
}

#[test]
fn tc165_ancestor_portable_cache_detects_text_appearing_after_parent_commit() {
    let tmp = TempDir::new("ancestor-late-text");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    save(&prepare(&root, "original", boundary, false), true);
    let plan = prepare(&child, "child-entry", boundary, true);
    let cache = root.join("FileList.cache");
    let before = fs::read(&cache).unwrap();
    let text = root.join("FileList.txt");
    let result = plan.write_standalone(&|| {
        if !text.exists() && fs::read(&cache).unwrap() != before {
            fs::write(&text, "peer\n").unwrap();
        }
        false
    });
    assert_eq!(fs::read(&text).unwrap(), b"peer\n");
    assert!(result.is_err());
    assert_eq!(fs::read(&cache).unwrap(), before);
    assert!(!child.join("FileList.cache").exists());
}

#[test]
fn tc165_ancestor_portable_cache_unwritable_pair_stops_only_upper_propagation() {
    let tmp = TempDir::new("ancestor-unwritable");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let upper = root.join("upper");
    let lower = upper.join("lower");
    let child = lower.join("child");
    fs::create_dir_all(&child).unwrap();
    for dir in [&root, &upper, &lower] {
        save(&prepare(dir, "original", boundary, false), false);
    }
    let heatmap = upper.join("FileList.heatmap");
    let original = fs::metadata(&heatmap).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&heatmap, readonly).unwrap();
    let plan = prepare(&child, "child-entry", boundary, true);
    let result = plan.write_standalone(&|| false);
    fs::set_permissions(&heatmap, original).unwrap();
    result.unwrap();
    assert_eq!(parent_rows(&root), "original\n");
    assert_eq!(parent_rows(&upper), "original\n");
    assert_eq!(parent_rows(&lower), "original\nchild/FileList.cache\n");
    assert_eq!(parent_rows(&child), "child-entry\n");
}

#[test]
fn tc165_ancestor_portable_cache_dedupes_previous_lowercase_text_after_conversion() {
    let tmp = TempDir::new("ancestor-lowercase");
    let root = tmp.path().canonicalize().unwrap();
    let boundary = root.parent().unwrap();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    let text = child.join("filelist.txt");
    fs::write(&text, "original\n").unwrap();
    fs::write(root.join("FileList.txt"), "child/filelist.txt\n").unwrap();
    let plan = prepare(&child, "next", boundary, false);
    plan.write_cache_replacing_text(&|| false).unwrap();
    assert!(!text.exists());
    let plan = prepare(&child, "final", boundary, true);
    save(&plan, true);
    assert_eq!(
        fs::read(root.join("FileList.txt")).unwrap(),
        b"child/filelist.txt\n"
    );
    assert_eq!(parent_rows(&child), "final\n");
}

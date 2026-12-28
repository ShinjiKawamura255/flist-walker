use super::*;
use crate::indexer::tests::TempDir;

#[test]
fn tc_238_next_update_uses_newer_save_or_verified_check() {
    let saved = SystemTime::now() - Duration::from_secs(7200);
    let checked = saved + Duration::from_secs(5400);
    let mut info = Info {
        enabled: true,
        hours: 1,
        modified: Some(saved),
        ..Default::default()
    };
    assert!(info.due());
    info.checked = Some(checked);
    assert_eq!(
        info.next_update_at(),
        Some(checked + Duration::from_secs(3600))
    );
    assert!(!info.due());
    info.modified = Some(checked + Duration::from_secs(300));
    assert_eq!(
        info.next_update_at(),
        Some(checked + Duration::from_secs(3900))
    );
    info.paused = true;
    assert!(info.next_update_at().is_none());
    info.paused = false;
    info.enabled = false;
    assert!(info.next_update_at().is_none());
}

#[test]
fn tc_238_directive_defaults_and_opt_in() {
    for header in [
        "",
        "# ordinary comment\n",
        "#@FlistWalker AutoUpdate=false\n",
        "#@FlistWalker AutoUpdate=1\n",
        "#@FlistWalker AutoUpdate=true\n#@FlistWalker AutoUpdate=false\n",
        "#@FlistWalker AutoUpdate=true\n#@FlistWalker UpdateInterval=0h\n",
        "file\n#@FlistWalker AutoUpdate=true\n",
    ] {
        assert!(!Policy::parse(header.as_bytes()).enabled);
    }
    let p = Policy::parse(b"\xef\xbb\xbf#@FlistWalker AutoUpdate=true\r\nfile\r\n");
    assert!(p.enabled);
    assert_eq!(p.interval, None);
    assert_eq!(
        Policy::parse(b"#@FlistWalker AutoUpdate=true\n#@FlistWalker UpdateInterval=6h\n").interval,
        Some(6)
    );
}

fn fixture(tmp: &TempDir) -> (PathBuf, PathBuf) {
    let base = tmp.path().canonicalize().unwrap();
    let dir = base.join("shared");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("FileList.txt");
    fs::write(dir.join("one"), []).unwrap();
    fs::write(&file, "one\n").unwrap();
    let pc = base.join("pc1");
    let marked = run(
        &file,
        &pc,
        Action::Enable {
            reviewed: run(&file, &pc, Action::Inspect, &|| false)
                .unwrap()
                .info
                .reviewed,
        },
        &|| false,
    )
    .unwrap();
    assert!(marked.info.enabled && !marked.info.due());
    expire(&file);
    (file, pc)
}

fn expire(file: &Path) {
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(90000))
        .unwrap();
}

fn standalone_fixture(tmp: &TempDir) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let base = tmp.path().canonicalize()?;
    let root = base.join("shared");
    fs::create_dir(&root)?;
    let first = root.join("one");
    fs::write(&first, [])?;
    plan_filelist_write(
        &root,
        &[first],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: false,
        },
    )
    .unwrap()
    .write_standalone(&|| false)
    .unwrap();
    Ok((
        root.join("FileList.cache"),
        base.join("pc"),
        base.join("peer"),
    ))
}

fn managed_standalone_fixture(tmp: &TempDir) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let (cache, pc, peer) = standalone_fixture(tmp)?;
    let reviewed = run(&cache, &pc, Action::Review, &|| false)?.info.reviewed;
    run(&cache, &pc, Action::Enable { reviewed }, &|| false)?;
    expire(&cache);
    Ok((cache, pc, peer))
}

#[test]
fn tc_238_inspection_rechecks_selection_before_returning_cache_settings() -> Result<()> {
    let tmp = TempDir::new("inspection-text-appears");
    let (source, pc, _) = managed_standalone_fixture(&tmp)?;
    let root = tmp.path().canonicalize()?.join("other");
    fs::create_dir(&root)?;
    let cache = root.join("FileList.cache");
    let text = root.join("FileList.txt");
    fs::copy(&source, &cache)?;
    filelist_cache::ROW_CHECKS.set(0);
    let result = run(&cache, &pc, Action::Inspect, &|| {
        if filelist_cache::ROW_CHECKS.get() > 0 && !text.exists() {
            fs::write(&text, "other\n").unwrap();
        }
        false
    });
    assert!(text.exists());
    assert_eq!(
        result.unwrap_err().to_string(),
        "FileList selection changed"
    );
    Ok(())
}

#[test]
fn tc_238_superseded_text_cannot_clear_cache_conflicts() -> Result<()> {
    let tmp = TempDir::new("higher-priority-list");
    let (cache, pc, _) = managed_standalone_fixture(&tmp)?;
    let upper = cache.with_file_name("FileList.txt");
    let lower = cache.with_file_name("filelist.txt");
    fs::write(
        &lower,
        filelist_cache::standalone_snapshot(&cache, &|| false)?.0,
    )?;
    let inspect = || run(&lower, &pc, Action::Inspect, &|| false);
    assert!(inspect()?.info.enabled);
    let same_file = upper.exists();
    fs::write(&upper, "replacement\n")?;
    run(&upper, &pc, Action::Inspect, &|| false)?;
    if same_file {
        assert!(!inspect()?.info.enabled);
    } else {
        assert_eq!(
            inspect().unwrap_err().to_string(),
            "FileList selection changed"
        );
        fs::remove_file(&lower)?;
    }
    fs::remove_file(&upper)?;
    let info = run(&cache, &pc, Action::Inspect, &|| false)?.info;
    assert!(info.stale_cache() && !info.due());
    Ok(())
}

#[test]
fn tc_238_disabled_pair_reuses_verified_text_until_either_side_changes() -> Result<()> {
    let tmp = TempDir::new("off-pair-verify");
    let base = tmp.path().canonicalize()?;
    let root = base.join("shared");
    fs::create_dir(&root)?;
    let list = root.join("FileList.txt");
    let cache = root.join("FileList.cache");
    let paths: Vec<_> = (0..3000)
        .map(|i| root.join(format!("item_{i:05}")))
        .collect();
    plan_filelist_write(&root, &paths, Default::default())
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
    let original = filelist_cache::standalone_snapshot(&cache, &|| false)?.0;
    fs::write(&list, &original)?;
    filelist_cache::with_test_dir(&base.join("local"), || -> Result<()> {
        let pc = base.join("pc");
        let inspect = || run(&list, &pc, Action::Inspect, &|| false).map(|o| o.info);
        // A fresh Linux write can still be in the current coarse clock tick.
        // Without a reliable generation, even matching text must be reread.
        filelist_cache::NO_VERSION.set(true);
        let info = inspect()?;
        assert!(!info.enabled && !info.paused);
        filelist_cache::SOURCE_READS.set(0);
        assert_eq!(inspect()?, info);
        assert_eq!(filelist_cache::SOURCE_READS.get(), 1);
        filelist_cache::NO_VERSION.set(false);

        // Only a comparison made with an eligible generation can seed reuse.
        let snapshot = filelist_cache::standalone_inspection(&cache, &|| false, |_| false)?;
        let start = std::time::Instant::now();
        while filelist_cache::verified_pair(&list, original.len(), &snapshot).is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "no stable FileList generation"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        filelist_cache::SOURCE_READS.set(0);
        assert_eq!(inspect()?, info);
        assert_eq!(filelist_cache::SOURCE_READS.get(), 1);
        filelist_cache::SOURCE_READS.set(0);
        assert_eq!(inspect()?, info);
        assert_eq!(filelist_cache::SOURCE_READS.get(), 0);
        // Replacing only the cache must also invalidate the text proof.
        let other = TempDir::new("off-pair-other");
        let (different, _, _) = standalone_fixture(&other)?;
        let saved = fs::read(&cache)?;
        fs::copy(different, &cache)?;
        inspect()?;
        fs::rename(&list, root.join("backup"))?;
        assert!(run(&cache, &pc, Action::Inspect, &|| false)?
            .info
            .stale_cache());
        fs::write(&cache, saved)?;
        fs::rename(root.join("backup"), &list)?;
        inspect()?;
        let changed = String::from_utf8(original)?.replace("item_00001", "item_30001");
        fs::write(&list, changed)?;
        fs::File::options()
            .write(true)
            .open(&list)?
            .set_modified(info.modified.unwrap())?;
        inspect()?;
        fs::remove_file(&list)?;
        assert!(run(&cache, &pc, Action::Inspect, &|| false)?
            .info
            .stale_cache());
        Ok(())
    })
}

#[test]
fn tc_238_cache_only_pauses_after_observing_a_different_text_list() -> Result<()> {
    for edit in ["disabled", "interval", "body", "unverified"] {
        let tmp = TempDir::new("cache-source-conflict");
        let (cache, pc, peer) = managed_standalone_fixture(&tmp)?;
        let root = cache.parent().unwrap();
        let list = root.join("FileList.txt");
        let original = filelist_cache::standalone_snapshot(&cache, &|| false)?.0;
        let text = std::str::from_utf8(&original)?;
        let prior = run(&cache, &pc, Action::Inspect, &|| false)?.info;
        assert!(prior.due());
        let changed = match edit {
            "disabled" => text.replace("AutoUpdate=true", "AutoUpdate=false"),
            "interval" => text.replace(
                &format!("UpdateInterval={}h", prior.hours),
                "UpdateInterval=777h",
            ),
            "body" => String::from_utf8(Policy::default().render(root, true, b"", b"other\n")?)?,
            _ => text.replace("one\n", "hand-edited\n"),
        };
        assert_ne!(text, changed);
        fs::write(&list, changed)?;
        run(&list, &pc, Action::Inspect, &|| false)?;
        fs::remove_file(&list)?;
        let inspect = || run(&cache, &pc, Action::Inspect, &|| false).map(|o| o.info);
        let paused = inspect()?;
        assert!(paused.enabled && paused.paused && !paused.due(), "{edit}");
        assert!(paused
            .problems
            .iter()
            .any(|p| p.error && p.reason.contains("FileList.cache")));
        assert_eq!(inspect()?, paused);
        assert!(run(&cache, &peer, Action::Inspect, &|| false)?.info.due());
        let stale = run_with(
            &cache,
            &pc,
            Action::Update {
                now: false,
                expected: prior,
            },
            &|| false,
            |_, _, _| panic!("a stale schedule must not run"),
        )?;
        assert!(stale.info.paused && !stale.refresh);
        assert!(!root.join(CHECK).exists());
        match edit {
            "disabled" => {
                run(&cache, &pc, Action::Disable { expected: paused }, &|| false)?;
                assert!(!inspect()?.enabled && !inspect()?.paused);
            }
            "interval" => {
                fs::write(&list, &original)?;
                run(&list, &pc, Action::Inspect, &|| false)?;
                fs::remove_file(&list)?;
                assert!(inspect()?.due());
            }
            _ => {
                let reviewed = paused.reviewed;
                let before = fs::read(&cache)?;
                assert!(
                    run(&cache, &pc, Action::AcceptCache { reviewed: None }, &|| {
                        false
                    })
                    .is_err()
                );
                run(&cache, &pc, Action::AcceptCache { reviewed }, &|| false)?;
                assert_eq!(fs::read(&cache)?, before);
                assert!(inspect()?.enabled && !inspect()?.paused);
            }
        }
    }
    Ok(())
}

#[test]
fn tc_238_cache_only_disabled_conflict_requires_explicit_review_for_manual_updates() -> Result<()> {
    let tmp = TempDir::new("cache-disabled-conflict");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let text = cache.with_file_name("filelist.txt");
    fs::write(&text, "changed\n")?;
    run(&text, &pc, Action::Inspect, &|| false)?;
    fs::remove_file(&text)?;
    let review = run(&cache, &pc, Action::Review, &|| false)?.info;
    assert!(review.stale_cache() && review.paused && !review.enabled);
    let accepted = run(
        &cache,
        &pc,
        Action::AcceptCache {
            reviewed: review.reviewed,
        },
        &|| false,
    )?
    .info;
    assert!(!accepted.enabled && !accepted.paused && accepted.reviewed.is_some());
    fs::write(cache.with_file_name("new"), [])?;
    let updated = run(
        &cache,
        &pc,
        Action::Update {
            now: true,
            expected: accepted,
        },
        &|| false,
    )?;
    assert!(updated.refresh && !updated.info.enabled);
    Ok(())
}

#[test]
fn tc_238_cache_only_reuses_verified_inspection_but_rechecks_before_writing() -> Result<()> {
    let tmp = TempDir::new("cache-verify-once");
    let (source, pc, peer) = managed_standalone_fixture(&tmp)?;
    let root = tmp.path().canonicalize()?.join("other");
    fs::create_dir(&root)?;
    let cache = root.join("FileList.cache");
    fs::copy(&source, &cache)?;
    filelist_cache::with_test_dir(&peer, || -> Result<()> {
        filelist_cache::ROW_CHECKS.set(0);
        let inspect = || run(&cache, &pc, Action::Inspect, &|| false).map(|o| o.info);
        let expected = inspect()?;
        assert!(expected.enabled && !expected.paused);
        assert_eq!(filelist_cache::ROW_CHECKS.get(), 1);
        assert_eq!(inspect()?, expected);
        assert_eq!(filelist_cache::ROW_CHECKS.get(), 1);
        let result = run(
            &cache,
            &pc,
            Action::SetInterval { hours: 7, expected },
            &|| false,
        )?;
        assert_eq!(result.info.hours, 7);
        assert!(filelist_cache::ROW_CHECKS.get() >= 2);
        Ok(())
    })
}

#[test]
fn tc_238_text_sync_settings_keep_standalone_ready_for_fallback() -> Result<()> {
    let tmp = TempDir::new("text-sync-settings");
    let (cache, pc, peer) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let list = root.join("filelist.txt");
    let maps = root.join("FileList.heatmap");
    let old_maps = fs::read(&maps)?;
    fs::rename(root.join("one"), root.join("two"))?;
    fs::write(&list, "two\n")?;
    let reviewed = run(&list, &pc, Action::Review, &|| false)?.info.reviewed;
    let check = || -> Result<()> {
        let (snapshot, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
        assert_eq!(snapshot, fs::read(&list)?);
        Ok(())
    };
    let enabled = run(&list, &pc, Action::Enable { reviewed }, &|| false)?;
    check()?;
    assert_ne!(fs::read(&maps)?, old_maps);
    let changed = run(
        &list,
        &pc,
        Action::SetInterval {
            hours: 7,
            expected: enabled.info,
        },
        &|| false,
    )?;
    check()?;
    run(
        &list,
        &pc,
        Action::Disable {
            expected: changed.info,
        },
        &|| false,
    )?;
    check()?;
    fs::remove_file(&list)?;
    let info = run(&cache, &peer, Action::Inspect, &|| false)?.info;
    assert!(!info.enabled && info.hours == 7);
    assert_eq!(
        crate::indexer::build_index(root, true, true, true)?,
        [root.join("two")]
    );
    Ok(())
}

#[test]
fn tc_238_text_sync_small_text_only_creates_standalone_on_check_or_settings_save() -> Result<()> {
    for change_settings in [false, true] {
        for body in ["", "one\n"] {
            let tmp = TempDir::new("text-sync-first-cache");
            let base = tmp.path().canonicalize()?;
            let root = base.join("shared");
            fs::create_dir(&root)?;
            let list = root.join("FileList.txt");
            let cache = root.join("FileList.cache");
            if !body.is_empty() {
                fs::write(root.join("one"), [])?;
            }
            let text = Policy::default().render(&root, true, b"", body.as_bytes())?;
            fs::write(&list, &text)?;
            expire(&list);
            let before = list.metadata()?.modified()?;
            let pc = base.join("pc");
            let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
            assert!(expected.due() && !cache.exists());
            let action = if change_settings {
                Action::SetInterval { hours: 7, expected }
            } else {
                Action::Update {
                    now: false,
                    expected,
                }
            };
            let result = run(&list, &pc, action, &|| false)?;
            if change_settings {
                assert_eq!(result.info.hours, 7);
            } else {
                assert_eq!(fs::read(&list)?, text);
                assert_eq!(list.metadata()?.modified()?, before);
                assert!(result.info.checked.is_some());
            }
            let (snapshot, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
            assert_eq!(snapshot, fs::read(&list)?);
            fs::remove_file(&list)?;
            assert_eq!(crate::indexer::find_filelist(&root), Some(cache.clone()));
            let peer = run(&cache, &base.join("peer"), Action::Inspect, &|| false)?.info;
            assert!(peer.enabled && !peer.paused && !peer.due());
            assert_eq!(peer.hours, result.info.hours);
            assert_eq!(
                crate::indexer::build_index(&root, true, true, true)?,
                body.lines().map(|name| root.join(name)).collect::<Vec<_>>()
            );
        }
    }
    Ok(())
}

#[test]
fn tc_238_text_sync_due_scan_repairs_stale_cache_even_with_unchanged_rows() -> Result<()> {
    for changed in [false, true] {
        let tmp = TempDir::new("text-sync-scan");
        let (cache, pc, peer) = standalone_fixture(&tmp)?;
        let root = cache.parent().unwrap();
        let list = root.join("FileList.txt");
        let maps = root.join("FileList.heatmap");
        fs::rename(root.join("one"), root.join("two"))?;
        fs::remove_file(&maps)?;
        let body = if changed { b"one\n" } else { b"two\n" };
        let policy = Policy::parse(b"#@FlistWalker UpdateInterval=7h\n");
        fs::write(&list, policy.render(root, true, body, body)?)?;
        expire(&list);
        let before = list.metadata()?.modified()?;
        let updated = update_list(&list, &pc, false)?;
        assert!(updated.info.enabled && !updated.info.due());
        if !changed {
            assert_eq!(list.metadata()?.modified()?, before);
            assert!(updated.info.checked.is_some());
        }
        let (snapshot, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
        assert_eq!(snapshot, fs::read(&list)?);
        assert!(filelist_cache::generated(&maps));
        fs::remove_file(&list)?;
        let info = run(&cache, &peer, Action::Inspect, &|| false)?.info;
        assert!(info.enabled && !info.paused && info.hours == 7);
        assert_eq!(
            crate::indexer::build_index(root, true, true, true)?,
            [root.join("two")]
        );
    }
    Ok(())
}

#[test]
fn tc_238_text_sync_repairs_shorter_cache_once_without_touching_text() -> Result<()> {
    let tmp = TempDir::new("text-sync-short");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let list = root.join("FileList.txt");
    let body = b"one\n";
    let policy = Policy::parse(format!("#@FlistWalker Future={}\n", "x".repeat(256)).as_bytes());
    fs::write(&list, policy.render(root, true, body, body)?)?;
    expire(&list);
    let before = list.metadata()?.modified()?;
    update_list(&list, &pc, false)?;
    assert_eq!(
        filelist_cache::standalone_snapshot(&cache, &|| false)?.0,
        fs::read(&list)?
    );
    let saved = file_metadata_fingerprint(&cache, &cache.metadata()?)?;
    update_list(&list, &pc, true)?;
    assert_eq!(
        saved,
        file_metadata_fingerprint(&cache, &cache.metadata()?)?
    );
    assert_eq!(list.metadata()?.modified()?, before);
    Ok(())
}

#[test]
fn tc_238_text_sync_keeps_text_format_and_a_readable_fallback() -> Result<()> {
    let tmp = TempDir::new("text-sync-manual");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let list = cache.with_file_name("FileList.txt");
    let body = "# notes\r\n\"one\"\r\n";
    fs::write(&list, body)?;
    let reviewed = run(&list, &pc, Action::Review, &|| false)?.info.reviewed;
    run(&list, &pc, Action::Enable { reviewed }, &|| false)?;
    assert!(fs::read_to_string(&list)?.ends_with(body));
    let (snapshot, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
    let policy = Policy::parse(&snapshot);
    assert!(policy.matches(&snapshot));
    assert_eq!(&snapshot[policy.offset..], b"one\n");
    Ok(())
}

#[test]
fn tc_238_text_sync_cancel_before_text_commit_restores_pair() -> Result<()> {
    let tmp = TempDir::new("text-sync-cancel");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let list = cache.with_file_name("FileList.txt");
    let maps = cache.with_file_name("FileList.heatmap");
    fs::write(&list, "two\n")?;
    let before = fs::read(&cache)?;
    let prior_maps = fs::read(&maps)?;
    let reviewed = run(&list, &pc, Action::Review, &|| false)?.info.reviewed;
    let canceled = std::cell::Cell::new(false);
    let result = run(&list, &pc, Action::Enable { reviewed }, &|| {
        if fs::read(&cache).is_ok_and(|data| data != before) {
            canceled.set(true);
        }
        canceled.get()
    });
    assert!(result.is_err() && canceled.get());
    assert_eq!(fs::read(&list)?, b"two\n");
    assert_eq!(fs::read(&cache)?, before);
    assert_eq!(fs::read(&maps)?, prior_maps);
    Ok(())
}

#[test]
fn tc_238_text_sync_canceled_before_check_marker_restores_pair() -> Result<()> {
    let tmp = TempDir::new("text-sync-cancel-check");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let list = root.join("FileList.txt");
    let maps = root.join("FileList.heatmap");
    fs::rename(root.join("one"), root.join("two"))?;
    fs::write(&list, Policy::parse(b"").render(root, true, b"", b"two\n")?)?;
    expire(&list);
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    let before = fs::read(&cache)?;
    let prior_maps = fs::read(&maps)?;
    let stopped = std::cell::Cell::new(false);
    let result = run(
        &list,
        &pc,
        Action::Update {
            now: false,
            expected,
        },
        &|| {
            if fs::read(&cache).is_ok_and(|data| data != before) {
                stopped.set(true);
            }
            stopped.get()
        },
    );
    assert!(stopped.get() && result.is_err());
    assert!(!root.join(CHECK).exists());
    assert_eq!(fs::read(&cache)?, before);
    assert_eq!(fs::read(&maps)?, prior_maps);
    Ok(())
}

#[test]
fn tc_238_text_sync_empty_manual_header_remains_readable() -> Result<()> {
    for text in [
        "#@FlistWalker AutoUpdate=false",
        "  #@FlistWalker AutoUpdate=false\n  #@FlistWalker Future=abc\n",
    ] {
        let tmp = TempDir::new("text-sync-empty");
        let (cache, pc, _) = standalone_fixture(&tmp)?;
        let list = cache.with_file_name("FileList.txt");
        fs::remove_file(cache.with_file_name("one"))?;
        fs::write(&list, text)?;
        let expected = run(&list, &pc, Action::Review, &|| false)?.info;
        run(
            &list,
            &pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
        )?;
        assert_eq!(fs::read_to_string(&list)?, text);
        fs::remove_file(list)?;
        let (bytes, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
        let policy = Policy::parse(&bytes);
        assert!(!policy.enabled && !policy.invalid && policy.offset == bytes.len());
        assert_eq!(policy.problems.len(), usize::from(text.contains("Future")));
    }
    Ok(())
}

#[test]
fn tc_238_creation_ignore_rules_survive_shared_refresh_and_reenable() -> Result<()> {
    use crate::ignore_list::IgnoreSource;

    for cache_only in [false, true] {
        for ignore_case in [false, true] {
            let tmp = TempDir::new("shared-ignore");
            let base = tmp.path().canonicalize()?;
            let root = base.join("shared");
            fs::create_dir(&root)?;
            let pc = base.join("pc");
            let peer = base.join("peer");
            let rules_path = base.join("rules");
            fs::write(&rules_path, "*.tmp\n/private/\nplain/\n")?;
            let source = IgnoreSource::Explicit {
                path: rules_path.clone(),
                v2: true,
            };
            let mut rules = source.load(&root, true)?;
            rules.legacy.push("legacy".into());
            let mut plan = ignore_preflight(&root)?;
            set_creation_ignore(&mut plan, Some(&rules), ignore_case)?;
            drop(rules);
            fs::remove_file(rules_path)?;

            // Cover creation with scheduling on as well as later opt-in.
            let initially_on = ignore_case;
            let plan = creation_plan_cancellable(plan, Some(initially_on), &|| false)?;
            let list = if cache_only {
                plan.write_standalone(&|| false).unwrap();
                root.join("FileList.cache")
            } else {
                assert_eq!(
                    execute_filelist_write_plan(&plan, &|| false).status,
                    FileListWriteStatus::Completed
                );
                root.join("FileList.txt")
            };
            drop(plan);
            let check = |names: &[&str]| -> Result<()> {
                let mut expected = names.iter().map(|name| root.join(name)).collect::<Vec<_>>();
                if !ignore_case {
                    expected.push(root.join("UPPER.TMP"));
                }
                let mut actual = crate::indexer::build_index(&root, true, true, true)?;
                actual.sort();
                expected.sort();
                assert_eq!(
                    actual, expected,
                    "cache_only={cache_only}, ignore_case={ignore_case}"
                );
                Ok(())
            };
            let review = || run(&list, &peer, Action::Review, &|| false).map(|o| o.info);
            let initial = review()?;
            assert_eq!(initial.enabled, initially_on);
            if !initially_on {
                run(
                    &list,
                    &peer,
                    Action::Enable {
                        reviewed: initial.reviewed,
                    },
                    &|| false,
                )?;
            }
            fs::create_dir(root.join("private"))?;
            for name in [
                "private/secret",
                "legacy",
                "lower.tmp",
                "UPPER.TMP",
                "plain",
            ] {
                fs::write(root.join(name), [])?;
            }
            expire(&list);
            let scheduled = update_list(&list, &peer, false)?;
            assert!(scheduled.refresh);
            check(&["one", "plain"])?;

            run(
                &list,
                &peer,
                Action::Disable {
                    expected: scheduled.info,
                },
                &|| false,
            )?;
            fs::write(root.join("manual"), [])?;
            fs::write(root.join("manual.tmp"), [])?;
            let manual = run(
                &list,
                &peer,
                Action::Update {
                    now: true,
                    expected: review()?,
                },
                &|| false,
            )?;
            assert!(manual.refresh && !manual.info.enabled);
            check(&["one", "plain", "manual"])?;

            run(
                &list,
                &peer,
                Action::Enable {
                    reviewed: review()?.reviewed,
                },
                &|| false,
            )?;
            fs::write(root.join("later"), [])?;
            fs::write(root.join("later.tmp"), [])?;
            expire(&list);
            assert!(update_list(&list, &pc, false)?.refresh);
            check(&["one", "plain", "manual", "later"])?;
            assert_eq!(root.join("FileList.txt").exists(), !cache_only);
        }
    }
    Ok(())
}

fn ignore_preflight(root: &Path) -> Result<FileListWritePlan> {
    let first = root.join("one");
    fs::write(&first, [])?;
    Ok(plan_walked_rows(
        root,
        [(first.as_path(), 1)],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
        Some(&WalkedRoot::capture(root)?),
        &|_| true,
        &|| false,
    )
    .unwrap())
}

#[test]
fn tc_238_creation_ignore_rules_cleared_when_recreated_without_filter() -> Result<()> {
    let tmp = TempDir::new("reset-ignore");
    let base = tmp.path().canonicalize()?;
    let root = base.join("shared");
    fs::create_dir(&root)?;
    let pc = base.join("pc");
    let list = root.join("FileList.txt");
    let rules = crate::ignore_list::IgnoreRules::from(vec!["legacy".into()]);
    for filter in [Some(&rules), None] {
        let mut plan = ignore_preflight(&root)?;
        set_creation_ignore(&mut plan, filter, true)?;
        let plan = creation_plan_cancellable(plan, Some(true), &|| false)?;
        assert_eq!(
            execute_filelist_write_plan(&plan, &|| false).status,
            FileListWriteStatus::Completed
        );
        fs::write(root.join("legacy"), [])?;
        update_list(&list, &pc, true)?;
        let actual = crate::indexer::build_index(&root, true, true, true)?;
        assert_eq!(actual.contains(&root.join("legacy")), filter.is_none());
        fs::remove_file(root.join("legacy"))?;
    }
    Ok(())
}

#[test]
fn tc_238_creation_ignore_rules_reject_oversize_and_invalid_settings() -> Result<()> {
    let tmp = TempDir::new("reject-unsafe-ignore");
    let base = tmp.path().canonicalize()?;
    let root = base.join("shared");
    fs::create_dir(&root)?;
    let mut plan = ignore_preflight(&root)?;
    let oversized = crate::ignore_list::IgnoreRules::from(vec!["x".repeat(65536)]);
    let result = set_creation_ignore(&mut plan, Some(&oversized), true)
        .and_then(|()| creation_plan_cancellable(plan, Some(true), &|| false));
    assert!(result.is_err());
    assert!(!root.join("FileList.cache").exists());
    let list = root.join("FileList.txt");
    assert!(!list.exists());

    let pc = base.join("pc");
    let original = Policy::default().render(&root, true, b"", b"one\n")?;
    fs::write(&list, &original)?;
    expire(&list);
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert!(expected.due());
    let damaged = format!("{PREFIX}IgnoreRules=!\n{}", std::str::from_utf8(&original)?);
    fs::write(&list, &damaged)?;
    fs::File::options()
        .write(true)
        .open(&list)?
        .set_modified(expected.modified.unwrap())?;
    let info = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert!(info.paused && !info.due() && info.problems.iter().any(|p| p.error));
    assert!(info
        .problems
        .iter()
        .any(|p| p.error && p.fix.contains("Repair") && p.fix.contains("IgnoreRules")));
    for now in [true, false] {
        let result = run_with(
            &list,
            &pc,
            Action::Update {
                now,
                expected: expected.clone(),
            },
            &|| false,
            |_, _, _| panic!("invalid rules must not fall back to an unfiltered scan"),
        );
        assert!(result.is_err() || result.is_ok_and(|out| out.info.paused && !out.refresh));
        assert_eq!(fs::read_to_string(&list)?, damaged);
    }
    Ok(())
}

#[test]
fn tc_238_text_sync_recreation_applies_checkbox_to_existing_pair() -> Result<()> {
    let tmp = TempDir::new("text-sync-recreate");
    let (cache, _, _) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "one\n")?;
    for (enabled, name) in [(true, "two"), (false, "three")] {
        // GUI preflight defers header generation until the checkbox is confirmed.
        let entry = root.join(name);
        let plan = plan_walked_rows(
            root,
            [(entry.as_path(), 1)],
            FileListWriteOptions {
                allow_root_overwrite: true,
                propagate_to_ancestors: false,
            },
            Some(&WalkedRoot::capture(root)?),
            &|_| true,
            &|| false,
        )
        .unwrap();
        let plan = creation_plan_cancellable(plan, Some(enabled), &|| false)?;
        assert_eq!(
            execute_filelist_write_plan(&plan, &|| false).status,
            FileListWriteStatus::Completed
        );
        let (snapshot, _) = filelist_cache::standalone_snapshot(&cache, &|| false)?;
        assert_eq!(snapshot, fs::read(&list)?);
        let policy = Policy::parse(&snapshot);
        assert_eq!(policy.enabled, enabled);
        assert_eq!(&snapshot[policy.offset..], format!("{name}\n").as_bytes());
    }
    Ok(())
}

#[test]
fn tc_238_text_sync_refuses_unrelated_heatmap_before_enabling() -> Result<()> {
    let tmp = TempDir::new("text-sync-unrelated");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let list = cache.with_file_name("FileList.txt");
    let maps = cache.with_file_name("FileList.heatmap");
    fs::write(&list, "one\n")?;
    fs::write(&maps, "unrelated")?;
    let before = fs::read(&cache)?;
    let reviewed = run(&list, &pc, Action::Review, &|| false)?.info.reviewed;
    assert!(run(&list, &pc, Action::Enable { reviewed }, &|| false).is_err());
    assert_eq!(fs::read(&list)?, b"one\n");
    assert_eq!(fs::read(&maps)?, b"unrelated");
    assert_eq!(fs::read(&cache)?, before);
    Ok(())
}

#[test]
fn tc_238_text_sync_rechecks_cache_replaced_during_scan() -> Result<()> {
    let other = TempDir::new("text-sync-other");
    let (replacement, _, _) = managed_standalone_fixture(&other)?;
    let incoming = fs::read(&replacement)?;
    let tmp = TempDir::new("text-sync-conflict");
    let (cache, pc, _) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let list = root.join("FileList.txt");
    let maps = root.join("FileList.heatmap");
    let before = Policy::parse(b"").render(root, true, b"", b"one\n")?;
    fs::write(&list, &before)?;
    expire(&list);
    fs::write(root.join("two"), [])?;
    let prior_maps = fs::read(&maps)?;
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    let result = run_with(
        &list,
        &pc,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
        |dir, body, stop| {
            let changes = refresh::scan(dir, body, stop)?;
            fs::rename(&replacement, &cache)?;
            Ok(changes)
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&cache)?, incoming);
    assert_eq!(fs::read(&maps)?, prior_maps);
    assert_eq!(fs::read(&list)?, before);
    assert!(!root.join(CHECK).exists());
    Ok(())
}

#[test]
fn tc_238_cache_only_shares_schedule_and_refreshes_search_without_text() -> Result<()> {
    let tmp = TempDir::new("standalone-schedule");
    let (cache, pc, peer) = standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let search = || crate::indexer::build_index(root, true, true, true);
    let inspect = |profile: &Path| run(&cache, profile, Action::Inspect, &|| false).map(|o| o.info);
    assert_eq!(search()?, [root.join("one")]);
    assert!(!inspect(&pc)?.enabled);
    let reviewed = run(&cache, &pc, Action::Review, &|| false)?.info.reviewed;
    let enabled = run(&cache, &pc, Action::Enable { reviewed }, &|| false)?;
    assert!(enabled.info.enabled && !enabled.info.paused);
    run(
        &cache,
        &pc,
        Action::SetInterval {
            hours: 7,
            expected: enabled.info,
        },
        &|| false,
    )?;
    expire(&cache);
    let expected = inspect(&peer)?;
    assert_eq!(expected.hours, 7);
    assert!(expected.due());
    fs::rename(root.join("one"), root.join("two"))?;
    assert_eq!(search()?, [root.join("one")]);
    let updated = run(
        &cache,
        &peer,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
    )?;
    assert!(updated.refresh && !updated.info.due());
    assert_eq!(crate::indexer::find_filelist(root).as_ref(), Some(&cache));
    assert_eq!(search()?, [root.join("two")]);
    run(
        &cache,
        &pc,
        Action::Disable {
            expected: inspect(&pc)?,
        },
        &|| false,
    )?;
    expire(&cache);
    let off = inspect(&peer)?;
    assert!(!off.enabled && !off.due());
    assert_eq!(off.hours, 7);
    assert_eq!(search()?, [root.join("two")]);
    fs::rename(root.join("two"), root.join("three"))?;
    let expected = run(&cache, &peer, Action::Review, &|| false)?.info;
    let manual = run(
        &cache,
        &peer,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(manual.refresh && !manual.info.enabled);
    assert_eq!(inspect(&pc)?.hours, 7);
    assert_eq!(search()?, [root.join("three")]);
    assert!(!root.join("FileList.txt").exists());
    Ok(())
}

#[test]
fn tc_238_cache_only_copy_without_heatmap_can_search_inspect_and_refresh() -> Result<()> {
    let tmp = TempDir::new("standalone-portable");
    let (source, pc, peer) = managed_standalone_fixture(&tmp)?;
    let expected = run(&source, &pc, Action::Inspect, &|| false)?.info;
    run(
        &source,
        &pc,
        Action::SetInterval { hours: 7, expected },
        &|| false,
    )?;
    let root = tmp.path().canonicalize()?.join("copy");
    fs::create_dir(&root)?;
    let cache = root.join("FileList.cache");
    fs::copy(&source, &cache)?;
    expire(&cache);
    fs::write(root.join("two"), [])?;
    let search = || crate::indexer::build_index(&root, true, true, true);
    assert_eq!(search()?, [root.join("one")]);
    let expected = run(&cache, &peer, Action::Inspect, &|| false)?.info;
    assert!(expected.enabled && expected.due());
    assert_eq!(expected.hours, 7);
    assert!(!root.join("FileList.heatmap").exists());
    let updated = run(
        &cache,
        &peer,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
    )?;
    assert!(updated.refresh && !updated.info.due());
    assert_eq!(updated.info.hours, 7);
    assert_eq!(search()?, [root.join("two")]);
    assert!(!root.join("FileList.txt").exists());
    Ok(())
}

#[test]
fn tc_238_cache_only_unchanged_scan_shares_check_across_peers() -> Result<()> {
    let tmp = TempDir::new("standalone-check");
    let (cache, pc, peer) = managed_standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    // Start the unchanged scan with both paths and kind hints from a real refresh.
    fs::rename(root.join("one"), root.join("two"))?;
    assert!(update_list(&cache, &pc, false)?.refresh);
    expire(&cache);
    let before = fs::read(&cache)?;
    let modified = cache.metadata()?.modified()?;
    let expected = run(&cache, &peer, Action::Inspect, &|| false)?.info;
    assert!(expected.due());
    let checked = update_list(&cache, &pc, false)?;
    assert!(!checked.refresh && !checked.info.due());
    let stamp = root.join(CHECK).metadata()?.modified()?;
    assert_eq!(checked.info.checked, Some(stamp));
    let late = run_with(
        &cache,
        &peer,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
        |_, _, _| panic!("peer must wait for the next interval"),
    )?;
    let reopened = run(&cache, &peer, Action::Inspect, &|| false)?.info;
    assert!(!late.refresh && !reopened.due());
    assert_eq!(late.info, reopened);
    assert_eq!(
        reopened.next_update_at(),
        Some(stamp + Duration::from_secs(reopened.hours * 3600))
    );
    assert_eq!(cache.metadata()?.modified()?, modified);
    assert_eq!(fs::read(&cache)?, before);
    Ok(())
}

#[test]
fn tc_238_cache_only_peer_disable_blocks_stale_writes() -> Result<()> {
    let tmp = TempDir::new("standalone-stale");
    let (cache, pc, peer) = managed_standalone_fixture(&tmp)?;
    let expected = run(&cache, &peer, Action::Inspect, &|| false)?.info;
    assert!(expected.due());
    run(
        &cache,
        &pc,
        Action::Disable {
            expected: expected.clone(),
        },
        &|| false,
    )?;
    let before = fs::read(&cache)?;
    for now in [false, true] {
        let stale = run_with(
            &cache,
            &peer,
            Action::Update {
                now,
                expected: expected.clone(),
            },
            &|| false,
            |_, _, _| panic!("stale peer must not scan"),
        )?;
        assert!(!stale.refresh && !stale.info.enabled);
    }
    assert!(run(
        &cache,
        &peer,
        Action::SetInterval { hours: 3, expected },
        &|| false
    )
    .is_err());
    assert_eq!(fs::read(&cache)?, before);
    Ok(())
}

#[test]
fn tc_238_cache_only_cancel_or_new_text_during_scan_preserves_both_artifacts() -> Result<()> {
    for cancel in [true, false] {
        let tmp = TempDir::new("standalone-interrupted");
        let (cache, pc, _) = managed_standalone_fixture(&tmp)?;
        let root = cache.parent().unwrap();
        let maps = root.join("FileList.heatmap");
        let text = root.join("filelist.txt");
        let before = (fs::read(&cache)?, fs::read(&maps)?);
        let expected = run(&cache, &pc, Action::Inspect, &|| false)?.info;
        let scanned = std::cell::Cell::new(false);
        fs::write(root.join("two"), [])?;
        let result = run_with(
            &cache,
            &pc,
            Action::Update {
                now: false,
                expected,
            },
            &|| cancel && scanned.get(),
            |dir, body, stop| {
                let changes = refresh::scan(dir, body, stop)?;
                if !cancel {
                    fs::write(&text, "preferred\n")?;
                }
                scanned.set(true);
                Ok(changes)
            },
        );
        assert!(scanned.get() && result.is_err());
        assert_eq!((fs::read(&cache)?, fs::read(&maps)?), before);
        assert!(!root.join(LOCK).exists() && !root.join(CHECK).exists());
        if cancel {
            assert!(!text.exists());
        } else {
            assert_eq!(fs::read(&text)?, b"preferred\n");
            assert_eq!(
                crate::indexer::build_index(root, true, true, true)?,
                [root.join("preferred")]
            );
        }
    }
    Ok(())
}

#[test]
fn tc_238_cache_only_revalidates_damaged_body_before_writing() -> Result<()> {
    let tmp = TempDir::new("standalone-damaged");
    let (cache, pc, _) = managed_standalone_fixture(&tmp)?;
    let root = cache.parent().unwrap();
    let expected = run(&cache, &pc, Action::Inspect, &|| false)?.info;
    let modified = cache.metadata()?.modified()?;
    let mut damaged = fs::read(&cache)?;
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&cache, &damaged)?;
    fs::File::options()
        .write(true)
        .open(&cache)?
        .set_modified(modified)?;
    for action in [
        Action::Review,
        Action::SetInterval {
            hours: 7,
            expected: expected.clone(),
        },
        Action::Disable {
            expected: expected.clone(),
        },
        Action::Update {
            now: false,
            expected,
        },
    ] {
        let result = run_with(&cache, &pc, action, &|| false, |_, _, _| {
            panic!("corrupt cache must not initiate a scan")
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&cache)?, damaged);
    }
    assert!(!root.join(LOCK).exists() && !root.join(CHECK).exists());
    Ok(())
}

#[test]
fn tc_238_separate_clients_share_one_scan_and_one_commit() {
    use std::process::Command;
    use std::time::Instant;
    let wait = |path: &Path| {
        let until = Instant::now() + Duration::from_secs(20);
        while !path.exists() {
            assert!(
                Instant::now() < until,
                "Barrier timed out: {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    if let Some(base) = std::env::var_os("FW_TEST_SHARED_FIXTURE") {
        let base = PathBuf::from(base);
        assert!(base.starts_with(std::env::temp_dir().canonicalize().unwrap()));
        assert!(base
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("fff-rs-shared-pcs-"));
        let file = base.join("shared/FileList.txt");
        let pc = base.join("pc1");
        let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
        assert!(expected.due());
        run_with(
            &file,
            &pc,
            Action::Update {
                now: false,
                expected,
            },
            &|| false,
            |root, body, cancel| {
                fs::File::create_new(base.join("scan"))?;
                wait(&base.join("resume"));
                refresh::scan(root, body, cancel)
            },
        )
        .unwrap();
        return;
    }
    for (changed, crash) in [(false, false), (true, false), (false, true), (true, true)] {
        let tmp = TempDir::new("shared-pcs");
        let (file, _) = fixture(&tmp);
        let base = tmp.path().canonicalize().unwrap();
        let root = file.parent().unwrap();
        let original = fs::read(&file).unwrap();
        if changed {
            fs::write(root.join("two"), []).unwrap();
        }
        let pc = base.join("pc2");
        let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
        let try_update = || {
            run_with(
                &file,
                &pc,
                Action::Update {
                    now: false,
                    expected: expected.clone(),
                },
                &|| false,
                |_, _, _| panic!("duplicate scan"),
            )
        };
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["tc_238_separate_clients_share_one_scan_and_one_commit"])
            .env("FW_TEST_SHARED_FIXTURE", &base)
            .spawn()
            .unwrap();
        wait(&base.join("scan"));
        let busy = try_update();
        if crash {
            child.kill().unwrap();
        } else {
            fs::write(base.join("resume"), []).unwrap();
        }
        let until = Instant::now() + Duration::from_secs(20);
        let result = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child failed to settle");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(busy.unwrap().message.contains("lock"));
        if crash {
            assert!(!result.success());
            // The OS cannot run Drop in the killed process. Both contenders
            // must still respect its last heartbeat and the winner's new one.
            assert!(root.join(LOCK).exists());
            assert!(try_update().unwrap().message.contains("lock"));
            age_lease(root, 901);
            let scans = std::sync::atomic::AtomicUsize::new(0);
            let start = std::sync::Barrier::new(2);
            let race = || {
                start.wait();
                run_with(
                    &file,
                    &pc,
                    Action::Update {
                        now: false,
                        expected: expected.clone(),
                    },
                    &|| false,
                    |dir, body, cancel| {
                        scans.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        refresh::scan(dir, body, cancel)
                    },
                )
                .unwrap()
            };
            std::thread::scope(|scope| {
                let a = scope.spawn(race);
                let b = race();
                let a = a.join().unwrap();
                assert_eq!(
                    usize::from(a.refresh) + usize::from(b.refresh),
                    usize::from(changed)
                );
            });
            assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 1);
        } else {
            assert!(result.success());
        }
        assert!(!root.join(LOCK).exists());
        assert_eq!(fs::read(&file).unwrap() != original, changed);
        let stamp = fs::metadata(&file).unwrap().modified().unwrap();
        let late = try_update().unwrap();
        assert!(!late.refresh && !late.info.due());
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), stamp);
        let paths = crate::indexer::parse_filelist(&file, root, true, true).unwrap();
        assert_eq!(paths.len(), 1 + usize::from(changed));
        if changed {
            assert_eq!(paths[1], root.join("two"));
        }
    }
}

#[test]
fn tc_238_bad_check_record_blocks_updates_but_allows_shared_disable() -> Result<()> {
    for marker in [CHECK, LEGACY_CHECK] {
        let tmp = TempDir::new("broken-check");
        let (file, pc) = fixture(&tmp);
        let root = file.parent().unwrap();
        let before = fs::read(&file)?;
        let inspect = || run(&file, &pc, Action::Inspect, &|| false).map(|out| out.info);
        let expected = inspect()?;
        assert!(expected.due());
        fs::write(root.join(marker), "broken")?;
        let paused = inspect()?;
        assert!(paused.enabled && paused.paused && !paused.due());
        assert!(paused
            .problems
            .iter()
            .any(|p| p.error && p.reason.contains(marker)));
        for now in [false, true] {
            let action = Action::Update {
                now,
                expected: expected.clone(),
            };
            let result = run_with(&file, &pc, action, &|| false, |_, _, _| {
                panic!("unsafe scan")
            })?;
            assert_eq!(result.info, paused);
            assert!(!result.refresh);
        }
        assert_eq!(fs::read(root.join(marker))?, b"broken");
        fs::remove_file(root.join(marker))?;
        assert_eq!(inspect()?, expected);
        fs::create_dir(root.join(marker))?;
        assert_eq!(inspect()?, paused);
        assert_eq!(fs::read(&file)?, before);
        let off = run(&file, &pc, Action::Disable { expected: paused }, &|| false)?;
        assert!(!off.info.enabled && !inspect()?.enabled);
        assert!(fs::read_to_string(&file)?.ends_with("one\n"));
        fs::remove_dir(root.join(marker))?;
        assert!(!inspect()?.enabled);
        let reviewed = run(&file, &pc, Action::Review, &|| false)?.info.reviewed;
        run(&file, &pc, Action::Enable { reviewed }, &|| false)?;
        expire(&file);
        assert!(inspect()?.due());
    }
    Ok(())
}

#[test]
fn tc_238_bad_check_record_during_scan_prevents_replacement() -> Result<()> {
    let tmp = TempDir::new("broken-during-scan");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let before = fs::read(&file)?;
    let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
    let action = Action::Update {
        now: false,
        expected,
    };
    let result = run_with(&file, &pc, action, &|| false, |_, _, _| {
        fs::write(root.join(CHECK), "broken")?;
        Ok(refresh::Changes {
            added: 1,
            body: "one\ntwo\n".into(),
            ..Default::default()
        })
    });
    assert_eq!(fs::read(&file)?, before);
    assert_eq!(fs::read(root.join(CHECK))?, b"broken");
    assert!(result.is_err());
    let info = run(&file, &pc, Action::Inspect, &|| false)?.info;
    assert!(info.enabled && info.paused && !info.due());
    Ok(())
}

#[test]
fn tc_238_manual_edits_errors_and_cancellation_do_not_publish() {
    let tmp = TempDir::new("shared-edits");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let original = fs::read(&file).unwrap();
    let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    let action = Action::Update {
        now: false,
        expected,
    };
    let reader = tmp.path().canonicalize().unwrap().join("reader");
    assert!(run(&file, &reader, Action::Inspect, &|| false)
        .unwrap()
        .info
        .due());
    assert!(
        run_with(&file, &pc, action.clone(), &|| false, |_, _, _| bail!(
            "unreadable subtree"
        ))
        .is_err()
    );
    let stopped = std::cell::Cell::new(false);
    assert!(
        run_with(&file, &pc, action.clone(), &|| stopped.get(), |_, _, _| {
            stopped.set(true);
            Ok(refresh::Changes {
                body: "other\n".into(),
                added: 1,
                ..Default::default()
            })
        })
        .is_err()
    );
    assert!(!root.join(LOCK).exists());
    assert_eq!(fs::read(&file).unwrap(), original);
    let edited = String::from_utf8(original)
        .unwrap()
        .replace("one\n", "new\n");
    assert!(run_with(&file, &pc, action, &|| false, |_, _, _| {
        fs::write(&file, &edited)?;
        Ok(refresh::Changes {
            body: "one\ntwo\n".into(),
            added: 1,
            ..Default::default()
        })
    })
    .is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
    assert!(
        run(&file, &pc, Action::Inspect, &|| false)
            .unwrap()
            .info
            .paused
    );
    assert!(!root.join(LOCK).exists());
    assert!(
        !run(
            &file,
            &pc,
            Action::Disable {
                expected: run(&file, &pc, Action::Inspect, &|| false).unwrap().info,
            },
            &|| false
        )
        .unwrap()
        .info
        .enabled
    );
    assert!(fs::read_to_string(file).unwrap().ends_with("new\n"));
}

#[test]
fn tc_238_manual_rebuild_observes_lock_and_preserves_shared_policy() {
    let tmp = TempDir::new("shared-rebuild");
    let (file, _) = fixture(&tmp);
    let root = file.parent().unwrap();
    let prior = fs::read_to_string(&file)
        .unwrap()
        .replace("UpdateInterval=1h", "UpdateInterval=12h");
    fs::write(&file, &prior).unwrap();
    let entries = [
        root.join("two"),
        file.clone(),
        root.join(LOCK),
        root.join(GUARD),
        root.join(CHECK),
    ];
    let plan = plan_filelist_write(
        root,
        &entries,
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let lock = Claim::take(root).unwrap().unwrap();
    assert_eq!(
        execute_filelist_write_plan(&plan, &|| false).status,
        FileListWriteStatus::Failed
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), prior);
    drop(lock);
    assert_eq!(
        execute_filelist_write_plan(&plan, &|| false).status,
        FileListWriteStatus::Completed
    );
    let bytes = fs::read(&file).unwrap();
    let policy = Policy::parse(&bytes);
    assert!(policy.matches(&bytes));
    assert_eq!(policy.interval, Some(12));
    assert_eq!(&bytes[policy.offset..], b"two\n");
}

#[test]
fn tc_238_managed_cache_keeps_policy_and_paths_without_source_reads() {
    let tmp = TempDir::new("shared-cache");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("資料/part_{i:05}/image_{i:05}.png")))
        .collect();
    filelist_cache::with_test_dir(&root.join("private"), || {
        let plan =
            managed_plan(plan_filelist_write(&root, &paths, Default::default()).unwrap()).unwrap();
        assert_eq!(
            execute_filelist_write_plan(&plan, &|| false).status,
            FileListWriteStatus::Completed
        );
        filelist_cache::SOURCE_READS.set(0);
        let info = run(&list, &root.join("pc"), Action::Inspect, &|| false)
            .unwrap()
            .info;
        assert!(info.enabled && !info.paused);
        let hit = filelist_cache::load(&list, &root, None, &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.paths(&root).eq(paths));
        assert_eq!(filelist_cache::SOURCE_READS.get(), 0);
    });
}

#[test]
fn tc_238_discovered_lowercase_name_is_preserved_on_update() {
    let tmp = TempDir::new("shared-lowercase");
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("shared");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("filelist.txt"), b"one\n").unwrap();
    fs::write(root.join("one"), []).unwrap();
    fs::write(root.join("two"), []).unwrap();
    let file = crate::indexer::find_filelist(&root).unwrap();
    let pc = base.join("profile");
    run(
        &file,
        &pc,
        Action::Enable {
            reviewed: run(&file, &pc, Action::Inspect, &|| false)
                .unwrap()
                .info
                .reviewed,
        },
        &|| false,
    )
    .unwrap();
    let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    let result = run(
        &file,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )
    .unwrap();
    assert!(result.refresh);
    assert_eq!(
        find_all_filelists_in_directory(&root).unwrap(),
        vec![root.join("filelist.txt")]
    );
    assert!(fs::read_to_string(file).unwrap().contains("two\n"));
}

#[test]
fn tc_238_resume_does_not_approve_a_later_same_size_same_mtime_edit() {
    let tmp = TempDir::new("shared-resume");
    let (file, pc) = fixture(&tmp);
    let first = fs::read_to_string(&file).unwrap().replace("one\n", "two\n");
    fs::write(&file, &first).unwrap();
    let review = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    assert!(review.paused);
    let second = first.replace("two\n", "six\n");
    fs::write(&file, &second).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(review.modified.unwrap())
        .unwrap();
    let resume = Action::Enable {
        reviewed: review.reviewed,
    };
    assert!(run(&file, &pc, resume, &|| false).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), second);
    let reviewed = run(&file, &pc, Action::Inspect, &|| false)
        .unwrap()
        .info
        .reviewed;
    let accepted = run(&file, &pc, Action::Enable { reviewed }, &|| false).unwrap();
    assert!(accepted.info.enabled && !accepted.info.paused);
    assert!(fs::read_to_string(&file).unwrap().ends_with("six\n"));
}

#[test]
fn tc_238_generated_header_overflow_retains_original() {
    let tmp = TempDir::new("shared-overflow");
    let base = tmp.path().canonicalize().unwrap();
    let file = base.join("FileList.txt");
    let original = format!("{PREFIX}Custom={}\none\n", "a".repeat(4000));
    fs::write(&file, &original).unwrap();
    let reviewed = run(&file, &base, Action::Review, &|| false)
        .unwrap()
        .info
        .reviewed;
    let error = run(&file, &base, Action::Enable { reviewed }, &|| false).unwrap_err();
    assert!(error.to_string().contains("4096"));
    assert_eq!(fs::read_to_string(file).unwrap(), original);
}

#[test]
fn tc_238_large_manual_list_only_reads_body_for_explicit_enrollment() {
    let tmp = TempDir::new("shared-review-large");
    let base = tmp.path().canonicalize().unwrap();
    let file = base.join("FileList.txt");
    let original = (0..1200).map(|i| format!("file-{i}\n")).collect::<String>();
    fs::write(&file, &original).unwrap();
    let info = run(&file, &base, Action::Inspect, &|| false).unwrap().info;
    assert!(!info.enabled && info.reviewed.is_none());
    let reviewed = run(&file, &base, Action::Review, &|| false)
        .unwrap()
        .info
        .reviewed;
    assert!(reviewed.is_some());
    let marked = run(&file, &base, Action::Enable { reviewed }, &|| false).unwrap();
    assert!(marked.info.enabled && !marked.info.paused);
    assert!(fs::read_to_string(&file).unwrap().ends_with(&original));
}

pub(super) fn age_lease(root: &Path, seconds: u64) {
    let marker = root.join(LOCK);
    fs::File::options()
        .write(true)
        .open(marker)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(seconds))
        .unwrap();
}

#[test]
fn tc_238_neutral_management_files_and_legacy_check() -> Result<()> {
    let tmp = TempDir::new("neutral-metadata");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    assert!(root.join(".filelist-auto.guard").is_file());
    let claim = Claim::take(root)?.unwrap();
    assert!(root.join(".filelist-auto.lock").is_file());
    assert!(!root.join(".flistwalker-auto.lock").exists());
    drop(claim);
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    let outcome = run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(!outcome.refresh);
    assert!(root.join(".filelist-auto.checked").is_file());
    assert!(!root.join(".flistwalker-auto.guard").exists());
    assert!(!root.join(".flistwalker-auto.checked").exists());
    fs::rename(root.join(CHECK), root.join(".flistwalker-auto.checked"))?;
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert!(expected.checked.is_some() && !expected.due());
    for name in [
        ".flistwalker-auto.guard",
        "..filelist-auto.lock.1.2.3.tmp",
        "..filelist-auto.checked.1.2.3.tmp",
    ] {
        fs::write(root.join(name), [])?;
    }
    let outcome = run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(!outcome.refresh);
    assert!(root.join(CHECK).is_file());
    Ok(())
}

#[test]
fn tc_238_legacy_lease_and_commit_gate_fence_new_writers() -> Result<()> {
    let tmp = TempDir::new("legacy-fence");
    let root = tmp.path();
    let old_guard = fs::File::create(root.join(".flistwalker-auto.guard"))?;
    old_guard.try_lock()?;
    assert!(Claim::take(root)?.is_none());
    assert!(!root.join(GUARD).exists());
    drop(old_guard);
    let old_lock = root.join(".flistwalker-auto.lock");
    let old_token = b"FWLEASE1abcdefghijklmnop";
    fs::write(&old_lock, old_token)?;
    assert!(Claim::take(root)?.is_none());
    fs::File::options()
        .write(true)
        .open(&old_lock)?
        .set_modified(SystemTime::now() - Duration::from_secs(901))?;
    let mut claim = Claim::take(root)?.unwrap();
    fs::write(&old_lock, old_token)?;
    assert!(claim.seal().is_err());
    drop(claim);
    assert_eq!(fs::read(&old_lock)?, old_token);
    assert!(!root.join(LOCK).exists());
    Ok(())
}

#[test]
fn tc_238_manual_rebuild_rechecks_late_legacy_guard() -> Result<()> {
    let tmp = TempDir::new("legacy-manual");
    let (list, _) = fixture(&tmp);
    let root = list.parent().unwrap();
    let original = fs::read(&list)?;
    let plan = plan_filelist_write(
        root,
        &[root.join("other.txt")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let result = execute_filelist_write_plan(&plan, &|| {
        if root.join(LOCK).exists() {
            fs::write(root.join(".flistwalker-auto.guard"), []).unwrap();
        }
        false
    });
    assert_ne!(result.status, FileListWriteStatus::Completed);
    assert_eq!(fs::read(list)?, original);
    Ok(())
}

#[test]
fn tc_238_expired_owner_cannot_release_successor_or_publish() {
    for changed in [false, true] {
        let tmp = TempDir::new("expired-writer");
        let (file, pc) = fixture(&tmp);
        let root = file.parent().unwrap();
        let before = fs::read(&file).unwrap();
        let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
        let next = std::cell::RefCell::new(None);
        let result = run_with(
            &file,
            &pc,
            Action::Update {
                now: false,
                expected,
            },
            &|| false,
            |root, _, _| {
                age_lease(root, 901);
                next.replace(Claim::take(root)?);
                let mut paths = vec!["one".to_owned()];
                if changed {
                    paths.push("two".into());
                }
                Ok(refresh::Changes {
                    body: paths.join("\n") + "\n",
                    added: usize::from(changed),
                    ..Default::default()
                })
            },
        );
        assert!(result.is_err());
        assert!(next.borrow().as_ref().unwrap().current());
        assert!(Claim::take(root).unwrap().is_none());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert!(!root.join(CHECK).exists());
        drop(next);
        assert!(!root.join(LOCK).exists());
    }
}

#[test]
fn tc_238_recovery_ignores_only_root_management_temps_without_removing_them() {
    let tmp = TempDir::new("shared-temp");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let orphan = "..flistwalker-auto.lock.12.345.6.tmp";
    let check = "..flistwalker-auto.checked.123.45.20.tmp";
    let lookalike = "..flistwalker-auto.lock.12.mine.6.tmp";
    fs::create_dir(root.join("sub")).unwrap();
    let nested = Path::new("sub").join(orphan);
    for name in [
        Path::new(orphan),
        Path::new(check),
        Path::new(lookalike),
        &nested,
    ] {
        fs::write(root.join(name), b"leave intact").unwrap();
    }
    let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    let changed = run(
        &file,
        &pc,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
    )
    .unwrap();
    assert!(changed.refresh);
    let verify = || {
        let bytes = fs::read_to_string(&file).unwrap();
        assert!(!bytes.lines().any(|s| s == orphan || s == check));
        assert!(bytes.lines().any(|s| s == lookalike));
        assert!(bytes.lines().any(|s| Path::new(s) == nested));
        assert_eq!(fs::read(root.join(orphan)).unwrap(), b"leave intact");
        assert_eq!(fs::read(root.join(check)).unwrap(), b"leave intact");
    };
    verify();
    let entries = [
        root.join(orphan),
        root.join(check),
        root.join(lookalike),
        root.join(&nested),
    ];
    let plan = plan_filelist_write(
        root,
        &entries,
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let before = fs::read_to_string(&file).unwrap();
    let report = execute_filelist_write_plan(&plan, &|| false);
    assert_eq!(
        report.status,
        FileListWriteStatus::Completed,
        "manual overwrite after automatic update: {report:?}, before={before:?}, after={:?}, remaining={:?}",
        fs::read_to_string(&file),
        fs::read_dir(root).unwrap().map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>()
    );
    verify();
}

#[test]
fn tc_239_local_default_and_flexible_manual_interval() {
    let tmp = TempDir::new("interval");
    let (file, pc) = fixture(&tmp);
    let original = fs::read_to_string(&file).unwrap();
    assert!(original.contains("UpdateInterval=1h"));
    let edited = original
        .replace("AutoUpdate=true", "autoupdate = TRUE")
        .replace("UpdateInterval=1h", "UPDATEINTERVAL = 6H ");
    fs::write(&file, &edited).unwrap();
    let info = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    assert!(info.enabled && !info.paused);
    assert_eq!(info.hours, 6);
    assert_eq!(fs::read_to_string(&file).unwrap(), edited);
}

#[test]
fn tc_239_malformed_settings_report_line_and_block_publication_but_keep_search() {
    let tmp = TempDir::new("policy-issues");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let good = fs::read_to_string(&file).unwrap();
    for invalid in [
        "UpdateInterval=0h",
        "UpdateInterval=8761h",
        "UpdateInterval=2m",
        "UpdateInterval=+2h",
        "UpdateInterval=3",
        "UpdateInterval 6h",
        "AutoUpdate=maybe",
        "autoupdate=true",
        "=1h",
    ] {
        let bad = good.replace("UpdateInterval=1h", invalid);
        fs::write(&file, &bad).unwrap();
        let info = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
        assert!(info.paused && !info.enabled && !info.due(), "{invalid}");
        assert_eq!(info.problems[0].line, Some(2));
        assert!(info.problems[0].error && !info.problems[0].fix.is_empty());
        assert!(info.problems[0].text.contains(invalid));
        assert_eq!(
            crate::indexer::parse_filelist(&file, root, true, true).unwrap(),
            vec![root.join("one")]
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), bad);
    }
}

#[test]
fn tc_239_interval_save_preserves_body_unknown_keys_and_rejects_stale_edits() {
    let tmp = TempDir::new("policy-save");
    let (file, pc) = fixture(&tmp);
    let good = fs::read_to_string(&file).unwrap();
    let edited = good.replace(
        "UpdateInterval=1h",
        "UpdateInterval=24h\n  #@FlistWalker UpdateIntervel=6h  \r",
    );
    fs::write(&file, &edited).unwrap();
    let inspect = || run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    let expected = inspect();
    assert!(expected.enabled && !expected.paused);
    assert_eq!(expected.hours, 24);
    assert_eq!(expected.problems.len(), 1);
    assert!(!expected.problems[0].error);
    assert_eq!(expected.problems[0].line, Some(3));
    assert_eq!(
        expected.problems[0].text,
        "  #@FlistWalker UpdateIntervel=6h  "
    );
    let save = || {
        run(
            &file,
            &pc,
            Action::SetInterval {
                hours: 12,
                expected: expected.clone(),
            },
            &|| false,
        )
    };
    let saved = save().unwrap();
    assert_eq!(saved.info.hours, 12);
    assert!(saved.refresh);
    let new_text = fs::read_to_string(&file).unwrap();
    assert!(
        new_text.contains("  #@FlistWalker UpdateIntervel=6h  \r\n") && new_text.ends_with("one\n")
    );
    assert!(new_text.contains("UpdateInterval=12h\n"));
    assert_eq!(saved.info.problems[0].text, expected.problems[0].text);
    assert_eq!(saved.info.digest, expected.digest);
    assert!(save().is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), new_text);
    let manual = new_text.replace("UpdateInterval=12h", "UpdateInterval=17h");
    fs::write(&file, &manual).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(saved.info.modified.unwrap())
        .unwrap();
    assert!(run(
        &file,
        &pc,
        Action::Disable {
            expected: saved.info.clone()
        },
        &|| false
    )
    .is_err());
    assert!(run(
        &file,
        &pc,
        Action::SetInterval {
            hours: 4,
            expected: saved.info
        },
        &|| false
    )
    .is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), manual);
    let expected = inspect();
    fs::write(file.parent().unwrap().join("new"), []).unwrap();
    let after = run(
        &file,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(after.info.hours, 17);
    assert_eq!(after.info.problems.len(), 1);
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("  #@FlistWalker UpdateIntervel=6h  \r\n") && text.ends_with("one\nnew\n")
    );
}

#[test]
fn server_probe_disk_mutations() -> Result<()> {
    filelist_cache::server_probe::disk::mutations(scan)
}

#[test]
#[ignore = "release comparison with the production serial scan on 100k paths"]
fn perf_server_disk_scan() -> Result<()> {
    filelist_cache::server_probe::disk::measure(scan)
}

#[test]
fn tc_241_full_refresh_keeps_interleaved_order_and_detects_edits() -> Result<()> {
    let tmp = TempDir::new("parallel-managed");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    for d in 0..40 {
        let dir = root.join(format!("d{d}"));
        fs::create_dir(&dir)?;
        fs::write(dir.join("資料"), [])?;
        fs::write(dir.join("残す"), [])?;
    }
    let mut body = String::from("# comment\n\none\n");
    for d in (0..40).rev() {
        body.push_str(&format!("d{d}/残す\n"));
    }
    for d in 0..40 {
        body.push_str(&format!("d{d}\nd{d}/資料\n"));
    }
    let before = fs::read(&file)?;
    let policy = Policy::parse(&before);
    fs::write(&file, policy.render(root, true, &before, body.as_bytes())?)?;
    let update = || {
        let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
        run(
            &file,
            &pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
        )
    };
    assert!(!update()?.refresh);
    let old_time = root.join("d3").metadata()?.modified()?;
    fs::rename(root.join("d3/資料"), root.join("d3/新名"))?;
    #[cfg(unix)]
    fs::File::open(root.join("d3"))?.set_modified(old_time)?;
    #[cfg(not(unix))]
    let _ = old_time;
    fs::rename(root.join("d7/資料"), root.join("d12/移動"))?;
    fs::remove_file(root.join("d22/資料"))?;
    fs::write(root.join("d24/追加"), [])?;
    assert!(update()?.refresh);
    let actual = fs::read(&file)?;
    let p = Policy::parse(&actual);
    assert!(p.matches(&actual));
    let text = std::str::from_utf8(&actual[p.offset..])?;
    let kept = body
        .replace("d3/資料\n", "")
        .replace("d7/資料\n", "")
        .replace("d22/資料\n", "");
    assert!(text.starts_with(&kept));
    let mut added: Vec<_> = text[kept.len()..].lines().collect();
    added.sort_unstable();
    assert_eq!(added, ["d12/移動", "d24/追加", "d3/新名"]);
    assert!(!update()?.refresh);
    fs::write(root.join("d39/FileList.txt"), [])?;
    assert!(update()?.refresh);
    assert!(fs::read_to_string(&file)?.contains("d39/FileList.txt"));
    Ok(())
}

#[test]
#[ignore = "large FileList write and cache round trip"]
fn tc_241_managed_creation_over_128_mib() -> Result<()> {
    let tmp = TempDir::new("large-managed-list");
    let base = tmp.path().canonicalize()?;
    let root = base.join("share");
    fs::create_dir(&root)?;
    let prefix = format!("{}/", "a".repeat(170)).repeat(3);
    let paths: Vec<_> = (0..262_144)
        .map(|i| root.join(format!("{prefix}{i:06}.txt")))
        .collect();
    let plan = managed_plan(plan_filelist_write(&root, &paths, Default::default()).unwrap())?;
    let list = root.join("FileList.txt");
    filelist_cache::with_test_dir(&base.join("private"), || -> Result<()> {
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert!(skip.is_none(), "{skip:?}");
        drop(plan);
        assert!(list.metadata()?.len() > 128 * 1024 * 1024);
        let info = run(&list, &base, Action::Inspect, &|| false)?.info;
        assert!(info.enabled && !info.paused);
        assert_eq!(filelist_cache::test_cached_paths(&list, &root), paths);
        Ok(())
    })
}

#[test]
fn tc_241_oversize_list_cannot_be_enabled() -> Result<()> {
    let tmp = TempDir::new("oversize-list");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let size = LIMIT as u64 + 1;
    fs::File::create(&list)?.set_len(size)?;
    assert!(run(&list, &root, Action::Review, &|| false).is_err());
    assert_eq!(list.metadata()?.len(), size);
    Ok(())
}

#[test]
fn tc_241_large_refresh_limits() -> Result<()> {
    let tmp = TempDir::new("limit-header");
    for partial in [false, true] {
        let mut policy = Policy::parse(b"");
        policy.partial = partial;
        let header = |len| policy.header(tmp.path(), true, b"", len, Some("0".repeat(64)));
        let remaining = LIMIT - header(0)?.len();
        assert_eq!(header(remaining)?.len() + remaining, LIMIT);
        assert!(header(remaining + 1).is_err());
    }
    Ok(())
}

#[test]
fn tc_241_cannot_enable_above_row_limit() -> Result<()> {
    let tmp = TempDir::new("oversize-rows");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let body = "p\n".repeat(filelist_cache::MAX_ROWS + 1);
    fs::write(&list, &body)?;
    let action = Action::Enable {
        reviewed: Some(Sha256::digest(body.as_bytes()).into()),
    };
    let result = run(&list, &root, action, &|| false);
    assert!(matches!(result, Err(e) if e.to_string().contains("row limit")));
    assert_eq!(fs::read(&list)?, body.as_bytes());
    Ok(())
}

#[test]
fn tc_241_reuses_only_validated_blocks_after_early_deletion() -> Result<()> {
    check_reuse_after_deletion(false)
}

#[test]
fn tc_241_content_cache_reuses_verified_blocks_after_early_deletion() -> Result<()> {
    check_reuse_after_deletion(true)
}

fn check_reuse_after_deletion(no_version: bool) -> Result<()> {
    let tmp = TempDir::new("refresh-cache");
    let base = tmp.path().canonicalize()?;
    let root = base.join("share");
    fs::create_dir(&root)?;
    let list = root.join("FileList.txt");
    let pc = base.join("pc");
    let mut body = String::new();
    for i in 0..12288 {
        body.push_str(&format!("資料_{i:06}_report.xlsx\n"));
    }
    let policy = Policy::default();
    fs::write(&list, policy.render(&root, true, b"", body.as_bytes())?)?;
    filelist_cache::with_test_dir(&base.join("private"), || -> Result<()> {
        filelist_cache::NO_VERSION.set(no_version);
        let wait = || {
            if no_version {
                return;
            }
            let start = std::time::Instant::now();
            while !filelist_cache::can_publish(&list, list.metadata().unwrap().len() as usize) {
                assert!(start.elapsed() < Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait();
        let image = filelist_cache::location(&list).unwrap();
        for round in 0..3 {
            if round == 1 {
                let mut bytes = fs::read(&image)?;
                let last_path = filelist_cache::test_sections(&bytes)[0].end - 1;
                bytes[last_path] ^= 1;
                fs::write(&image, bytes)?;
            }
            let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
            let removed = body.lines().nth(round + 2).unwrap();
            let next = body.replace(&format!("{removed}\n"), "") + &format!("新規_{round}.txt\n");
            filelist_cache::REUSED.set(0);
            let result = run_with(
                &list,
                &pc,
                Action::Update {
                    now: true,
                    expected,
                },
                &|| false,
                |_, old, stop| {
                    refresh::enumerate(old, stop, |dir, budget| {
                        assert!(dir.is_empty());
                        let mut listing = refresh::Listing::default();
                        for name in next.lines() {
                            listing.push(dir, name, false, budget)?;
                        }
                        Ok(listing)
                    })
                },
            )?;
            assert!(result.refresh);
            wait();
            let hit = filelist_cache::load(&list, &root, None, &|| false)?.unwrap();
            assert!(hit.paths(&root).eq(next.lines().map(|p| root.join(p))));
            let hit = filelist_cache::load(&list, &root, Some("新規"), &|| false)?.unwrap();
            assert!(hit
                .paths(&root)
                .any(|p| p == root.join(format!("新規_{round}.txt"))));
            if round != 1 {
                assert!(filelist_cache::REUSED.get() >= 10);
            }
            body = next;
        }
        Ok(())
    })
}

#[test]
#[ignore = "real directory enumeration and diff on 100k items"]
fn perf_production_disk_refresh() -> Result<()> {
    use std::time::Instant;
    let tmp = TempDir::new("disk-refresh");
    let root = &tmp.path().canonicalize()?;
    for d in 0..100 {
        let dir = root.join(format!("部門_{d:05}"));
        fs::create_dir(&dir)?;
        for i in 0..999 {
            fs::write(dir.join(format!("資料_{i:05}.xlsx")), [])?;
        }
    }
    let old = scan(root, &|| false)?.join("\n") + "\n";
    let dir = root.join("部門_00000");
    fs::rename(dir.join("資料_00000.xlsx"), dir.join("改訂_00000.xlsx"))?;
    let expected = old.replace("部門_00000/資料_00000.xlsx\n", "") + "部門_00000/改訂_00000.xlsx\n";
    for rep in 0..=7 {
        for i in 0..2 {
            let product = (i + rep) % 2 == 0;
            let start = Instant::now();
            let body = if product {
                refresh::scan(root, &old, &|| false)?
                    .body
                    .replace('\\', "/")
            } else {
                let entries = scan(root, &|| false)?;
                let mut pending: HashSet<_> = entries.iter().map(String::as_str).collect();
                ensure!(pending.len() == entries.len());
                let mut ordered: Vec<_> = old.lines().filter(|s| pending.remove(s)).collect();
                ordered.extend(
                    entries
                        .iter()
                        .map(String::as_str)
                        .filter(|s| pending.contains(s)),
                );
                ordered.join("\n") + "\n"
            };
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            ensure!(expected == body);
            if rep > 0 {
                println!("DISK,{product},{elapsed:.3}");
            }
        }
    }
    Ok(())
}

#[test]
fn tc_241_order_and_failure_across_concurrent_directories() -> Result<()> {
    use std::sync::{Condvar, Mutex};
    let completed = Mutex::new(false);
    let notify = Condvar::new();
    let changes = refresh::enumerate("b/old\na\nb\n", &|| false, |dir, budget| {
        let mut rows = refresh::Listing::default();
        match dir {
            "" => {
                rows.push(dir, "a", true, budget)?;
                rows.push(dir, "b", true, budget)?;
            }
            "a/" => {
                let done = notify
                    .wait_timeout_while(completed.lock().unwrap(), Duration::from_secs(3), |flag| {
                        !*flag
                    })
                    .unwrap();
                ensure!(*done.0, "second directory did not run concurrently");
                rows.push(dir, "new", false, budget)?;
            }
            "b/" => {
                rows.push(dir, "old", false, budget)?;
                rows.push(dir, "later", false, budget)?;
                *completed.lock().unwrap() = true;
                notify.notify_all();
            }
            _ => unreachable!(),
        }
        Ok(rows)
    })?;
    assert_eq!(changes.body, "b/old\na\nb\na/new\nb/later\n");
    for fail in [true, false] {
        let result = refresh::enumerate("", &|| false, |dir, budget| {
            let mut rows = refresh::Listing::default();
            if dir.is_empty() {
                rows.push(dir, "a", true, budget)?;
                rows.push(dir, "b", true, budget)?;
            } else if dir == "b/" {
                if fail {
                    bail!("interrupted enumeration");
                }
                rows.push(dir, "dup", false, budget)?;
                rows.push(dir, "dup", false, budget)?;
            }
            Ok(rows)
        });
        assert!(result.is_err());
    }
    let old = "missing\n".repeat(100);
    assert!(refresh::enumerate(&old, &|| false, |_, _| Ok(refresh::Listing::default())).is_err());
    Ok(())
}

#[test]
fn tc_241_first_scan_failure_survives_earlier_sibling_cancellation() -> Result<()> {
    let tmp = TempDir::new("first-scan-failure");
    let (file, pc) = fixture(&tmp);
    let original = fs::read(&file)?;
    let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
    let result = run_with(
        &file,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
        |_, body, cancel| {
            refresh::enumerate(body, cancel, |dir, budget| {
                let mut rows = refresh::Listing::default();
                match dir {
                    "" => {
                        rows.push(dir, "a", true, budget)?;
                        rows.push(dir, "b", true, budget)?;
                    }
                    "a/" => {
                        // Force the first slot to observe the second slot's failure.
                        let until = std::time::Instant::now() + Duration::from_secs(3);
                        while !budget.is_stopped() {
                            ensure!(
                                std::time::Instant::now() < until,
                                "b/ did not stop the scan"
                            );
                            std::thread::yield_now();
                        }
                        rows.push(dir, "next", false, budget)?;
                    }
                    "b/" => bail!("Could not scan b/: permission denied"),
                    _ => unreachable!(),
                }
                Ok(rows)
            })
        },
    );
    let error = result.err().context("Partial update accepted")?;
    assert_eq!(error.to_string(), "Could not scan b/: permission denied");
    assert_eq!(fs::read(&file)?, original);
    assert!(!file.parent().unwrap().join(CHECK).exists());
    assert!(!file.parent().unwrap().join(LOCK).exists());
    Ok(())
}

#[test]
fn tc_241_refresh_cancellation_and_legacy_separators() -> Result<()> {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let result = refresh::enumerate(
        "",
        &|| calls.load(std::sync::atomic::Ordering::Relaxed) > 0,
        |dir, budget| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut rows = refresh::Listing::default();
            rows.push(dir, "a", true, budget)?;
            Ok(rows)
        },
    );
    assert!(result.is_err());
    assert_eq!(calls.into_inner(), 1);
    let body = "# comment\r\na\\keep\r\na\r\n\r\na/gone";
    let changes = refresh::enumerate(body, &|| false, |dir, budget| {
        let mut rows = refresh::Listing::default();
        if dir.is_empty() {
            rows.push(dir, "a", true, budget)?;
        } else {
            rows.push(dir, "add", false, budget)?;
            rows.push(dir, "keep", false, budget)?;
        }
        Ok(rows)
    })?;
    assert_eq!(changes.body, "# comment\na\\keep\na\n\na/add\n");
    Ok(())
}

#[test]
#[ignore = "full managed replacement, cache publication and second no-op at 3M rows"]
fn perf_production_managed_three_million() -> Result<()> {
    let tmp = TempDir::new("large-managed");
    let base = tmp.path().canonicalize()?;
    let root = base.join("share");
    fs::create_dir(&root)?;
    let list = root.join("FileList.txt");
    let pc = base.join("profile");
    let mut body = String::new();
    let sep = std::path::MAIN_SEPARATOR;
    for i in 0..3000 {
        let dir = format!("部門_{i:05}");
        body.push_str(&format!("{dir}\n"));
        for j in 0..999 {
            body.push_str(&format!("{dir}{sep}資料_{j:05}.xlsx\n"));
        }
    }
    fs::write(
        &list,
        Policy::default().render(&root, true, b"", body.as_bytes())?,
    )?;
    drop(body);
    filelist_cache::with_test_dir(&base.join("cache"), || -> Result<()> {
        let mut expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
        for changed in [true, false] {
            let start = std::time::Instant::now();
            let result = run_with(
                &list,
                &pc,
                Action::Update {
                    now: true,
                    expected,
                },
                &|| false,
                |_, old, stop| {
                    refresh::enumerate(old, stop, |dir, budget| {
                        let mut rows = refresh::Listing::default();
                        if dir.is_empty() {
                            for i in 0..3000 {
                                rows.push(dir, &format!("部門_{i:05}"), true, budget)?;
                            }
                        } else {
                            for j in 0..999 {
                                let name = if j == 0 && dir.ends_with("00/") {
                                    "改訂"
                                } else {
                                    "資料"
                                };
                                rows.push(dir, &format!("{name}_{j:05}.xlsx"), false, budget)?;
                            }
                        }
                        Ok(rows)
                    })
                },
            )?;
            println!(
                "MANAGED,{changed},{:.3},{}",
                start.elapsed().as_secs_f64() * 1000.,
                filelist_cache::REUSED.get()
            );
            assert_eq!(result.refresh, changed);
            assert!(!result.info.paused && result.info.enabled);
            expected = result.info;
            let bytes = fs::read(&list)?;
            let p = Policy::parse(&bytes);
            assert!(p.matches(&bytes));
            let body = std::str::from_utf8(&bytes[p.offset..])?;
            assert_eq!(body.lines().count(), 3_000_000);
            assert_eq!(body.matches("改訂").count(), 30);
            let hit = filelist_cache::load(&list, &root, None, &|| false)?.unwrap();
            assert!(hit.paths(&root).eq(body.lines().map(|s| root.join(s))));
        }
        Ok(())
    })
}

#[test]
fn tc_241_management_lookalike_folder_keeps_children() -> Result<()> {
    let temp = TempDir::new("management-dir");
    let root = temp.path().canonicalize()?;
    let name = "..flistwalker-auto.lock.1.2.3.tmp";
    let dir = root.join(name);
    fs::create_dir(&dir)?;
    fs::write(dir.join("retain"), [])?;
    let old = format!("{name}/retain\n");
    let changes = refresh::scan(&root, &old, &|| false)?;
    assert!(changes.removed.is_empty() && changes.added == 0);
    fs::write(dir.join("FileList.txt"), [])?;
    assert!(refresh::scan(&root, &old, &|| false)?
        .body
        .contains(&format!("{name}/FileList.txt")));
    Ok(())
}

#[test]
fn tc_238_ancestor_appearing_during_scan_is_not_a_write_target() -> Result<()> {
    for changed in [false, true] {
        let tmp = TempDir::new("late-ancestor");
        let (file, pc) = fixture(&tmp);
        let root = file.parent().unwrap();
        let before = fs::read(&file)?;
        let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
        let ancestor = root.parent().unwrap().join("FileList.txt");
        let result = run_with(
            &file,
            &pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
            |_, _, _| {
                fs::write(&ancestor, "shared/FileList.txt\n")?;
                Ok(refresh::Changes {
                    body: "one\ntwo\n".into(),
                    added: usize::from(changed),
                    ..Default::default()
                })
            },
        );
        result?;
        assert_eq!(fs::read(&file)? != before, changed);
        assert_eq!(fs::read_to_string(&ancestor)?, "shared/FileList.txt\n");
        assert_eq!(root.join(CHECK).exists(), !changed);
        assert!(!root.join(LOCK).exists());
    }
    Ok(())
}

#[test]
fn tc_238_no_change_check_revalidates_selected_list() -> Result<()> {
    let tmp = TempDir::new("late-selection");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let lower = root.join("filelist.txt");
    fs::rename(&file, &lower)?;
    let expected = run(&lower, &pc, Action::Inspect, &|| false)?.info;
    let before = fs::read(&lower)?;
    let result = run_with(
        &lower,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
        |_, _, _| {
            if file.exists() {
                // Same object, different directory spelling on a case-insensitive volume.
                fs::rename(&lower, &file)?;
            } else {
                fs::write(&file, "replacement\n")?;
            }
            Ok(refresh::Changes::default())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&lower)?, before);
    assert!(!root.join(CHECK).exists() && !root.join(LOCK).exists());
    Ok(())
}

#[test]
fn tc_165_initial_creation_rechecks_names_even_for_default_target() -> Result<()> {
    let tmp = TempDir::new("late-first-list");
    let root = tmp.path().canonicalize()?;
    let plan = plan_filelist_write(
        &root,
        &[root.join("one")],
        FileListWriteOptions {
            allow_root_overwrite: false,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let lower = root.join("filelist.txt");
    fs::write(&lower, "peer\n")?;
    // On a case-sensitive volume, the default target is still absent.
    // Verify selection independently of the file identity check.
    assert!(check_root_selection(&plan.targets[0]).is_err());
    Ok(())
}

#[test]
fn tc_238_manual_commit_rechecks_text_after_temporary_write() -> Result<()> {
    let tmp = TempDir::new("late-manual");
    let (file, _) = fixture(&tmp);
    let root = file.parent().unwrap();
    let plan = plan_filelist_write(
        root,
        &[root.join("two")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let edited = fs::read_to_string(&file)?.replace("one\n", "new\n");
    let modified = file.metadata()?.modified()?;
    let report =
        execute_filelist_write_plan_with(&plan, &|| false, &mut |target, bytes, phase, fp| {
            fs::write(&file, &edited)?;
            fs::File::options()
                .write(true)
                .open(&file)?
                .set_modified(modified)?;
            write_filelist_target_atomically(target, bytes, phase, fp)
        });
    assert_eq!(report.status, FileListWriteStatus::Failed);
    assert_eq!(fs::read_to_string(&file)?, edited);
    Ok(())
}

#[test]
fn tc_165_rollback_preserves_edits_made_while_preparing_restore() -> Result<()> {
    let tmp = TempDir::new("late-rollback");
    let (file, _) = fixture(&tmp);
    let root = file.parent().unwrap();
    let plan = plan_filelist_write(
        root,
        &[root.join("two")],
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
    )
    .unwrap();
    let mut report = FileListWriteReport::completed(file.clone());
    let target = &plan.targets[0];
    let mut fp = None;
    write_filelist_target_atomically(
        target,
        &target.content,
        FileListReplacementPhase::Commit,
        &mut fp,
    )?;
    rollback_committed_targets(
        &[(target, fp)],
        &mut report,
        &mut |target, bytes, phase, fp| {
            fs::write(&file, "foreign edit\n")?;
            write_filelist_target_atomically(target, bytes, phase, fp)
        },
    );
    assert_eq!(fs::read_to_string(&file)?, "foreign edit\n");
    assert_eq!(report.rollback_failed.len(), 1);
    Ok(())
}

#[test]
fn tc_238_shared_toggle_reports_the_saved_state() -> Result<()> {
    let tmp = TempDir::new("shared-toggle");
    let (file, pc) = fixture(&tmp);
    let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
    let off = run(&file, &pc, Action::Disable { expected }, &|| false)?;
    assert!(off.refresh && !off.info.enabled);
    assert_eq!(off.message, "FileList auto-update disabled");
    let reviewed = run(&file, &pc, Action::Review, &|| false)?.info.reviewed;
    let on = run(&file, &pc, Action::Enable { reviewed }, &|| false)?;
    assert!(on.refresh && on.info.enabled);
    assert_eq!(on.message, "FileList auto-update enabled");
    Ok(())
}

#[test]
fn tc_241_refresh_preserves_quoted_names_without_repeated_changes() -> Result<()> {
    let tmp = TempDir::new("quoted-update");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let dir = root.join("#work");
    fs::create_dir(&dir)?;
    fs::write(dir.join("memo.txt"), [])?;
    fs::write(root.join(" memo.txt"), [])?;
    fs::write(root.join("#todo"), [])?;
    let changes = refresh::scan(&root, "", &|| false)?;
    assert_eq!(changes.added, 4);
    fs::write(&list, &changes.body)?;
    let mut got = crate::indexer::parse_filelist(&list, &root, true, true)?;
    got.sort();
    let mut expected = vec![
        dir.clone(),
        dir.join("memo.txt"),
        root.join(" memo.txt"),
        root.join("#todo"),
    ];
    expected.sort();
    assert_eq!(got, expected);
    let same = refresh::scan(&root, &changes.body, &|| false)?;
    assert!(same.removed.is_empty() && same.added == 0);
    fs::remove_file(dir.join("memo.txt"))?;
    let fewer = refresh::scan(&root, &changes.body, &|| false)?;
    assert_eq!(fewer.removed.len(), 1);
    assert_eq!(fewer.added, 0);
    Ok(())
}

#[test]
fn tc_238_shared_pair_managed_quotes_and_refresh() {
    let tmp = TempDir::new("shared-managed-quoted");
    let root = tmp.path().canonicalize().unwrap();
    let list = root.join("FileList.txt");
    let mut paths: Vec<_> = (0..12000)
        .map(|i| root.join(format!("record_{i:06}_annual_inventory.txt")))
        .collect();
    paths.push(root.join("#special"));
    filelist_cache::with_test_dir(&root.join("private"), || {
        let plan =
            managed_plan(plan_filelist_write(&root, &paths, Default::default()).unwrap()).unwrap();
        assert_eq!(
            execute_filelist_write_plan_with_cache(&plan, &|| false).1,
            None
        );
        assert!(root.join("FileList.cache").is_file());
        assert!(root.join("FileList.heatmap").is_file());
        let out = refresh::scan(&root, "", &|| false).unwrap();
        assert!(!out.body.contains("FileList.cache") && !out.body.contains("FileList.heatmap"));
    });
    filelist_cache::with_test_dir(&root.join("peer"), || {
        let hit = filelist_cache::load(&list, &root, None, &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.paths(&root).eq(paths));
    });
}

#[test]
fn tc_238_mirror_preserves_native_manual_and_portable_managed_separators() -> Result<()> {
    let temp = TempDir::new("mirror-separators");
    let root = temp.path().canonicalize()?;
    let cache = root.join("FileList.cache");
    let sep = std::path::MAIN_SEPARATOR;
    let manual = format!("child{sep}FileList.txt\n\"#dir{sep}file\"\n").into_bytes();
    let mixed = b"child\\FileList.txt\nother/item\n\"#dir\\nested/file\"\n";
    for text in [
        manual,
        Policy::default().render(&root, false, b"", mixed)?,
        Policy::default().render(&root, true, b"", mixed)?,
    ] {
        let mirror = mirror_text(&root, &text, &|| false)?;
        assert_eq!(mirror.as_ref(), text);
        assert!(matches!(mirror, Cow::Borrowed(_)));
        for part in filelist_cache::standalone_parts(&cache, None, &mirror, &[], &|| false)? {
            part.write(&mut fs::File::create(root.join(part.name))?, &|| false)?;
        }
        assert_eq!(
            filelist_cache::standalone_snapshot(&cache, &|| false)?.0,
            text
        );
    }
    for path in [r"child\..\outside", r"child/..\outside", r"child\\item"] {
        let body = format!("{path}\n");
        let managed = Policy::default().render(&root, true, b"", body.as_bytes())?;
        assert!(mirror_text(&root, body.as_bytes(), &|| false).is_err());
        assert!(mirror_text(&root, &managed, &|| false).is_err());
    }
    Ok(())
}

#[test]
fn tc_238_shared_pair_survives_update_with_mixed_separators() -> Result<()> {
    let tmp = TempDir::new("shared-separators");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let body = (0..12000)
        .map(|i| {
            let sep = if i % 2 == 0 { "/" } else { "\\" };
            format!("dir{sep}record_{i:06}_inventory.csv\n")
        })
        .collect::<String>();
    let text = Policy::default().render(&root, true, b"", body.as_bytes())?;
    fs::write(&list, &text)?;
    let parent = filelist_directory_identity(&root)?;
    let verify = || {
        let hit = filelist_cache::load(&list, &root, None, &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.paths(&root).eq((0..12000).map(|i| root
            .join("dir")
            .join(format!("record_{i:06}_inventory.csv")))));
    };
    filelist_cache::with_test_dir(&root.join("writer"), || {
        filelist_cache::publish_created(&list, &parent, &text, &|| false, None).unwrap();
        verify();
    });
    filelist_cache::with_test_dir(&root.join("reader"), verify);
    Ok(())
}

#[test]
fn tc_238_shared_disable_blocks_stale_peer_writes() -> Result<()> {
    let tmp = TempDir::new("shared-disable");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let other = tmp.path().canonicalize()?.join("pc2");
    let inspect = |profile: &Path| run(&file, profile, Action::Inspect, &|| false).map(|o| o.info);
    let expected = inspect(&other)?;
    assert!(expected.due());
    // Unreadable legacy settings cannot block a change to the shared header.
    let legacy = receipt_path(&pc, root);
    fs::create_dir_all(&legacy)?;
    fs::create_dir(legacy.with_extension("hours"))?;
    let disable = Action::Disable {
        expected: inspect(&pc)?,
    };
    let before = fs::read(&file)?;
    let claim = Claim::take(root)?.unwrap();
    let busy = run(&file, &pc, disable.clone(), &|| false)?;
    assert_eq!(busy.message, LOCK_BUSY);
    assert!(busy.info.enabled && !busy.refresh);
    assert_eq!(fs::read(&file)?, before);
    drop(claim);
    let off = run(&file, &pc, disable, &|| false)?;
    assert!(off.refresh && !off.info.enabled && !inspect(&other)?.enabled);
    assert!(legacy.is_dir() && legacy.with_extension("hours").is_dir());
    let saved = fs::read(&file)?;
    fs::write(root.join("new"), [])?;
    for now in [true, false] {
        let skipped = run_with(
            &file,
            &other,
            Action::Update {
                now,
                expected: expected.clone(),
            },
            &|| false,
            |_, _, _| panic!("stale peer wrote after shared disable"),
        )?;
        assert!(!skipped.refresh && !skipped.info.enabled);
    }
    assert_eq!(fs::read(&file)?, saved);
    let reviewed = run(&file, &pc, Action::Review, &|| false)?.info.reviewed;
    run(&file, &pc, Action::Enable { reviewed }, &|| false)?;
    expire(&file);
    assert!(update_list(&file, &other, false)?.refresh);
    assert!(fs::read_to_string(&file)?.lines().any(|l| l == "new"));
    Ok(())
}

#[test]
fn tc_238_update_now_reports_peer_check_without_scanning_then_retries_once() -> Result<()> {
    let tmp = TempDir::new("manual-after-peer");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let other = tmp.path().canonicalize()?.join("other");
    let original = fs::read(&file)?;
    let local = run(&file, &pc, Action::Inspect, &|| false)?.info;
    let expected = run(&file, &other, Action::Inspect, &|| false)?.info;
    let peer = run(
        &file,
        &other,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
    )?;
    assert!(!peer.refresh && peer.info.checked.is_some());
    fs::write(root.join("new"), [])?;
    let scans = std::cell::Cell::new(0);
    let update = |expected| {
        run_with(
            &file,
            &pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
            |dir, body, cancel| {
                scans.set(scans.get() + 1);
                refresh::scan(dir, body, cancel)
            },
        )
    };
    let skipped = update(local)?;
    assert!(!skipped.refresh);
    assert_eq!(scans.get(), 0);
    assert_eq!(fs::read(&file)?, original);
    assert!(
        skipped.message.contains("check record")
            && skipped.message.contains("No scan")
            && skipped.message.contains("Update Now"),
        "{}",
        skipped.message
    );
    let rechecked = run(&file, &pc, Action::Inspect, &|| false)?.info;
    assert_eq!(skipped.info, rechecked);
    let written = update(rechecked)?;
    assert_eq!(scans.get(), 1);
    assert!(written.refresh);
    assert!(fs::read_to_string(&file)?.lines().any(|l| l == "new"));
    run(
        &file,
        &other,
        Action::Disable {
            expected: written.info.clone(),
        },
        &|| false,
    )?;
    let skipped = update(written.info)?;
    assert!(!skipped.refresh && !skipped.info.enabled);
    assert_eq!(scans.get(), 1);
    Ok(())
}

#[test]
fn tc_241_small_text_refreshes_only_changed_known_kinds() -> Result<()> {
    let tmp = TempDir::new("refresh-small-kinds");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let item = root.join("same");
    let pc = root.join("profile");
    fs::write(&item, [])?;
    fs::write(
        &list,
        Policy::default().render(&root, true, b"", b"same\n")?,
    )?;
    assert!(!update_list(&list, &pc, true)?.refresh);
    assert!(root.join("FileList.cache").is_file());
    fs::remove_file(&item)?;
    fs::create_dir(&item)?;
    assert!(update_list(&list, &pc, true)?.refresh);
    assert!(!update_list(&list, &pc, true)?.refresh);
    Ok(())
}

#[test]
fn tc_241_inspection_retries_one_peer_replacement_and_rejects_churn() -> Result<()> {
    let tmp = TempDir::new("inspect-peer-edit");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    fs::write(&list, "one\n")?;
    expire(&list);
    let changed = std::cell::Cell::new(false);
    let info = inspection::inspect(&root, &list, None, true, &|| {
        if !changed.replace(true) {
            fs::write(&list, "after-peer-change\n").unwrap();
        }
        false
    })?;
    assert!(changed.get());
    assert_eq!(
        info,
        inspection::inspect(&root, &list, None, true, &|| false)?
    );
    let count = std::cell::Cell::new(0);
    let result = inspection::inspect(&root, &list, None, true, &|| {
        count.set(count.get() + 1);
        // Shorten the next version so the test never grows an open stream
        // ahead of the reader on platforms with in-place writes.
        assert!(count.get() < 64);
        fs::write(&list, "x".repeat(64 - count.get())).unwrap();
        false
    });
    assert!(result.is_err());
    Ok(())
}

#[test]
fn tc_241_same_paths_refresh_display_kinds_without_rewriting_list() -> Result<()> {
    let tmp = TempDir::new("refresh-kinds");
    let base = tmp.path().canonicalize()?;
    let root = base.join("share");
    fs::create_dir(&root)?;
    let list = root.join("FileList.txt");
    let pc = base.join("pc");
    let body = (0..12000)
        .map(|i| format!("document_{i:06}_example.txt\n"))
        .collect::<String>();
    let text = Policy::default().render(&root, true, b"", body.as_bytes())?;
    fs::write(&list, &text)?;
    let fingerprint = file_metadata_fingerprint(&list, &list.metadata()?)?;
    filelist_cache::with_test_dir(&base.join("cache"), || -> Result<()> {
        for (directory, collision) in [(false, false), (true, false), (false, true)] {
            if collision {
                fs::remove_file(root.join("FileList.cache"))?;
                fs::write(root.join("FileList.cache"), "foreign")?;
            }
            let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
            let result = run_with(
                &list,
                &pc,
                Action::Update {
                    now: true,
                    expected,
                },
                &|| false,
                |_, old, stop| {
                    refresh::enumerate(old, stop, |dir, budget| {
                        let mut listing = refresh::Listing::default();
                        if dir.is_empty() {
                            for (i, name) in body
                                .lines()
                                .enumerate()
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                            {
                                listing.push(dir, name, directory && i == 1, budget)?;
                            }
                        }
                        Ok(listing)
                    })
                },
            )?;
            assert!(result.refresh, "changed kinds must reload the GUI");
            assert_eq!(
                file_metadata_fingerprint(&list, &list.metadata()?)?,
                fingerprint
            );
            let hit = filelist_cache::load(&list, &root, None, &|| false)?.unwrap();
            let hint = hit.rows(&root).nth(1).unwrap().1.unwrap();
            assert_eq!(
                hint.display,
                if directory {
                    crate::entry::EntryDisplayKind::Dir
                } else {
                    crate::entry::EntryDisplayKind::File
                }
            );
            assert_eq!(hint.is_dir, None);
            if collision {
                assert!(result.message.contains("Shared cache"));
                assert_eq!(fs::read_to_string(root.join("FileList.cache"))?, "foreign");
                continue;
            }
            filelist_cache::NO_VERSION.set(true);
            let verified = filelist_cache::load(&list, &root, None, &|| false)?;
            filelist_cache::NO_VERSION.set(false);
            assert_eq!(
                verified
                    .expect("verified portable kinds")
                    .rows(&root)
                    .nth(1)
                    .unwrap()
                    .1,
                Some(hint)
            );
        }
        Ok(())
    })
}

#[test]
fn tc_241_preserve_cache_hints_across_settings_and_peer_inspection() -> Result<()> {
    let tmp = TempDir::new("settings-hints");
    let base = tmp.path().canonicalize()?;
    let root = base.join("share");
    fs::create_dir(&root)?;
    let pc = base.join("pc");
    let list = root.join("FileList.txt");
    let body = (0..12000)
        .map(|i| format!("document_{i:06}_example.txt\n"))
        .collect::<String>();
    let text = Policy::default().render(&root, true, b"", body.as_bytes())?;
    fs::write(&list, &text)?;
    let parent = filelist_directory_identity(&root)?;
    let seed = |code, shared: bool| {
        filelist_cache::publish_inner(
            &list,
            &text,
            &|| false,
            None,
            shared.then_some(&parent),
            &vec![code; 12000],
        )
        .unwrap()
    };
    let check = || {
        let hit = filelist_cache::load(&list, &root, None, &|| false)
            .unwrap()
            .unwrap();
        assert!(hit.rows(&root).all(
            |(_, k)| k.is_some_and(|kind| kind.display == crate::entry::EntryDisplayKind::Dir)
        ));
    };
    let primary = base.join("primary");
    let peer = base.join("peer");
    filelist_cache::with_test_dir(&primary, || seed(2, true));
    filelist_cache::with_test_dir(&peer, || {
        check();
        // Seed stale hints in the peer's private slot only. The authoritative
        // standalone directory still has the primary's verified hints.
        seed(1, false);
    });
    filelist_cache::with_test_dir(&peer, || {
        check();
        assert!(!filelist_cache::current_kinds(
            &list,
            &text,
            &vec![2; 12000],
            &|| false
        ));
    });
    filelist_cache::with_test_dir(&peer, || -> Result<()> {
        let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
        run(
            &list,
            &pc,
            Action::SetInterval {
                hours: 48,
                expected,
            },
            &|| false,
        )?;
        check();
        Ok(())
    })?;
    filelist_cache::with_test_dir(&base.join("reader"), check);
    filelist_cache::with_test_dir(&peer, || -> Result<()> {
        run(
            &list,
            &pc,
            Action::Disable {
                expected: run(&list, &pc, Action::Inspect, &|| false)?.info,
            },
            &|| false,
        )?;
        check();
        Ok(())
    })
}

#[test]
fn tc_241_staged_managed_overwrite_filters_and_cancels_before_commit() -> Result<()> {
    use crate::entry::EntryKind;
    let tmp = TempDir::new("managed-overwrite");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let prior = Policy::default().render(&root, true, b"", b"prior.txt\n")?;
    fs::write(&list, &prior)?;
    let mut entries = crate::indexer::WalkSnapshot::for_root(&root).unwrap();
    entries.push(list.clone(), Some(EntryKind::file()));
    entries.push(root.join(GUARD), Some(EntryKind::file()));
    for n in 0..14000 {
        entries.push(
            root.join(format!("folder_name_{n:06}_example")),
            Some(EntryKind::dir()),
        );
    }
    let options = FileListWriteOptions {
        allow_root_overwrite: true,
        propagate_to_ancestors: false,
    };
    let calls = std::cell::Cell::new(0usize);
    let plan = plan_snapshot(&root, &entries, options, &|| {
        calls.set(calls.get() + 1);
        false
    })
    .unwrap();
    assert_eq!(plan.created_entries, 14000);
    // Repeat through the last cancellable block of the managed header pass.
    let remaining = std::cell::Cell::new(calls.get());
    let report = plan_snapshot(&root, &entries, options, &|| {
        remaining.set(remaining.get().saturating_sub(1));
        remaining.get() == 0
    })
    .expect_err("cancel managed replay");
    assert_eq!(report.exit_code(), 130);
    assert_eq!(fs::read(&list)?, prior);
    filelist_cache::with_test_dir(&root.join("private"), || -> Result<()> {
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skip, None);
        let hit = filelist_cache::load(&list, &root, None, &|| false)?.unwrap();
        assert!(hit.paths(&root).eq(entries.paths[2..].iter().cloned()));
        assert!(hit
            .rows(&root)
            .all(|(_, kind)| kind.is_some_and(|k| k.display == EntryKind::dir().display)));
        Ok(())
    })
}

#[test]
fn tc_238_case_alias_only_excludes_actual_root_management_files() -> Result<()> {
    let tmp = TempDir::new("case-variants");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    fs::rename(root.join(GUARD), root.join("renaming"))?;
    let upper = GUARD.to_ascii_uppercase();
    fs::rename(root.join("renaming"), root.join(&upper))?;
    let aliases = root.join(GUARD).exists();
    let nested = root.join("sub");
    fs::create_dir(&nested)?;
    fs::write(nested.join(&upper), [])?;
    let temp = "..FILELIST-AUTO.CHECKED.12.345.6.TMP";
    fs::write(root.join(temp), [])?;
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    let body = fs::read_to_string(&list)?.replace('\\', "/");
    for name in [&upper[..], temp] {
        assert_eq!(body.lines().any(|line| line == name), !aliases, "{body}");
    }
    assert!(body.lines().any(|line| line == format!("sub/{upper}")));
    assert!(root.join(temp).is_file());
    Ok(())
}

#[test]
fn tc_241_staged_management_case_alias_keeps_other_kind_rows() -> Result<()> {
    use crate::entry::EntryKind;
    let tmp = TempDir::new("managed-case-stage");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    fs::write(&list, Policy::default().render(&root, true, b"", b"old\n")?)?;
    let mut entries = crate::indexer::WalkSnapshot::for_root(&root).unwrap();
    let upper = GUARD.to_ascii_uppercase();
    fs::write(root.join(&upper), [])?;
    let aliases = root.join(GUARD).exists();
    entries.push(root.join(&upper), Some(EntryKind::file()));
    for i in 0..14000 {
        entries.push(
            root.join(format!("folder_name_{i:06}_example")),
            Some(EntryKind::dir()),
        );
    }
    let plan = plan_snapshot(
        &root,
        &entries,
        FileListWriteOptions {
            allow_root_overwrite: true,
            propagate_to_ancestors: false,
        },
        &|| false,
    )
    .unwrap();
    assert_eq!(plan.created_entries, 14000 + usize::from(!aliases));
    let kinds = &plan.targets[0].kinds;
    assert_eq!(kinds.len(), plan.created_entries);
    assert!(kinds[usize::from(!aliases)..]
        .iter()
        .all(|kind| *kind == crate::indexer::kind_code(Some(EntryKind::dir()))));
    Ok(())
}

#[cfg(unix)]
#[test]
fn tc_238_management_identity_includes_hardlinks() -> Result<()> {
    let tmp = TempDir::new("management-identity");
    let real = tmp.path().join("guard");
    let other = tmp.path().join("other");
    fs::create_dir(&real)?;
    fs::create_dir(&other)?;
    fs::write(real.join(GUARD), [])?;
    let name = GUARD.to_ascii_uppercase();
    fs::hard_link(real.join(GUARD), other.join(&name))?;
    assert_eq!(management_alias(&other, &name), other.join(GUARD).exists());
    if !other.join(GUARD).exists() {
        fs::write(other.join(GUARD), [])?;
        assert!(!management_alias(&other, &name));
        fs::hard_link(real.join(GUARD), real.join(&name))?;
        assert!(management_alias(&real, &name));
    }
    Ok(())
}

#[test]
fn tc_238_list_named_directory_and_nested_file_allow_refresh() -> Result<()> {
    let tmp = TempDir::new("list-named-dir");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let dir = root.join("a/FileList.txt");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("note.txt"), [])?;
    let update = || {
        run(
            &file,
            &pc,
            Action::Update {
                now: true,
                expected: run(&file, &pc, Action::Inspect, &|| false)?.info,
            },
            &|| false,
        )
    };
    let report = update()?;
    let saved = fs::read_to_string(&file)?;
    assert!(saved.contains("note.txt"), "{}", report.message);
    fs::write(dir.join("FileList.txt"), [])?;
    assert!(update()?.refresh);
    let refreshed = fs::read_to_string(&file)?.replace('\\', "/");
    assert!(refreshed.contains("a/FileList.txt/FileList.txt"));
    assert!(refreshed.contains("a/FileList.txt/note.txt"));
    Ok(())
}

#[test]
fn tc_238_recent_unknown_lock_does_not_assert_ownership() -> Result<()> {
    let tmp = TempDir::new("recent-lock");
    let (file, pc) = fixture(&tmp);
    let before = fs::read(&file)?;
    let expected = run(&file, &pc, Action::Inspect, &|| false)?.info;
    let lock = file.parent().unwrap().join(LOCK);
    fs::write(&lock, b"????")?;
    fs::File::options()
        .write(true)
        .open(&lock)?
        .set_modified(SystemTime::now() - Duration::from_secs(15))?;
    let report = run(
        &file,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(
        report.message.contains("recent") && report.message.contains("Retry"),
        "{}",
        report.message
    );
    assert_eq!(fs::read(lock)?, b"????");
    assert_eq!(fs::read(file)?, before);
    Ok(())
}

#[cfg(unix)]
#[test]
fn tc_241_partial_scan_keeps_only_unreadable_subtrees_and_allows_peer_retry() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new("partial-scan");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    let dir = root.join("private");
    fs::create_dir(&dir)?;
    fs::write(dir.join("old"), [])?;
    fs::create_dir(root.join("private2"))?;
    fs::write(root.join("private2/remove"), [])?;
    let update = |pc: &Path| {
        let expected = run(&list, pc, Action::Inspect, &|| false)?.info;
        run(
            &list,
            pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
        )
    };
    update(&pc)?;
    let absolute = dir.join("absolute.txt");
    let body = format!(
        "one\nprivate\nprivate/old\n./private/dot.txt\n{}\nprivate2\nprivate2/remove\n",
        absolute.display()
    );
    fs::write(
        &list,
        Policy::default().render(root, true, b"", body.as_bytes())?,
    )?;
    fs::remove_file(root.join("private2/remove"))?;
    fs::write(root.join("new"), [])?;
    fs::remove_file(dir.join("old"))?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000))?;
    let inaccessible = fs::read_dir(&dir).is_err();
    let partial = update(&pc);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    if inaccessible {
        let partial = partial?;
        let text = fs::read_to_string(&list)?;
        assert!(
            text.contains("private/old")
                && text.contains("new")
                && text.contains("absolute.txt")
                && text.contains("dot.txt")
                && !text.contains("private2/remove")
        );
        assert!(!partial.info.due() && partial.message.contains("warning"));
        let peer = tmp.path().canonicalize()?.join("other");
        assert!(run(&list, &peer, Action::Inspect, &|| false)?.info.due());
        update(&peer)?;
        assert!(!fs::read_to_string(&list)?.contains("private/old"));
    }
    Ok(())
}

#[test]
fn tc_238_shared_settings_ignore_legacy_local_overrides() -> Result<()> {
    let tmp = TempDir::new("shared-interval");
    let (list, pc) = fixture(&tmp);
    let peer = tmp.path().canonicalize()?.join("other");
    let legacy = receipt_path(&pc, list.parent().unwrap());
    assert!(!legacy.exists() && !legacy.with_extension("hours").exists());
    fs::create_dir_all(legacy.parent().unwrap())?;
    fs::write(&legacy, b"allow")?;
    fs::write(legacy.with_extension("hours"), b"42")?;
    let inspect =
        |profile: &Path| run(&list, profile, Action::Inspect, &|| false).map(|out| out.info);
    let expected = inspect(&peer)?;
    assert!(expected.due());
    run(
        &list,
        &peer,
        Action::SetInterval { hours: 7, expected },
        &|| false,
    )?;
    assert_eq!(inspect(&pc)?.hours, 7);
    assert!(fs::read_to_string(&list)?.contains("UpdateInterval=7h"));
    run(
        &list,
        &peer,
        Action::Disable {
            expected: inspect(&peer)?,
        },
        &|| false,
    )?;
    expire(&list);
    let disabled = inspect(&pc)?;
    assert!(!disabled.enabled && !disabled.due());
    assert_eq!(disabled.hours, 7);
    assert_eq!(fs::read(&legacy)?, b"allow");
    assert_eq!(fs::read(legacy.with_extension("hours"))?, b"42");
    Ok(())
}

#[test]
fn tc_238_shared_interval_survives_disable_and_manual_update() -> Result<()> {
    let tmp = TempDir::new("shared-interval-off");
    let (list, pc) = fixture(&tmp);
    let peer = tmp.path().canonicalize()?.join("other");
    let inspect =
        |profile: &Path| run(&list, profile, Action::Inspect, &|| false).map(|out| out.info);
    let expected = inspect(&pc)?;
    run(
        &list,
        &pc,
        Action::SetInterval { hours: 7, expected },
        &|| false,
    )?;
    assert_eq!(inspect(&pc)?.hours, 7);
    assert_eq!(inspect(&peer)?.hours, 7);
    run(
        &list,
        &pc,
        Action::Disable {
            expected: inspect(&pc)?,
        },
        &|| false,
    )?;
    fs::write(list.parent().unwrap().join("added"), [])?;
    let expected = run(&list, &peer, Action::Review, &|| false)?.info;
    assert!(!expected.enabled && !expected.due());
    let updated = run(
        &list,
        &peer,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(updated.refresh && !updated.info.enabled);
    let text = fs::read_to_string(&list)?;
    assert!(text.contains("AutoUpdate=false") && text.contains("UpdateInterval=7h"));
    assert!(text.lines().any(|l| l == "added"));
    let reviewed = run(&list, &peer, Action::Review, &|| false)?.info.reviewed;
    run(&list, &peer, Action::Enable { reviewed }, &|| false)?;
    let enabled = inspect(&pc)?;
    assert!(enabled.enabled && !enabled.paused);
    assert_eq!(enabled.hours, 7);
    Ok(())
}

#[test]
fn tc_238_manual_off_after_complete_check_still_allows_update_now() -> Result<()> {
    let tmp = TempDir::new("manual-off-checked");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    let checked = update_list(&list, &pc, false)?;
    assert!(checked.info.checked.is_some());
    let marker = fs::read(root.join(CHECK))?;
    let text = fs::read_to_string(&list)?.replace("AutoUpdate=true", "AutoUpdate=false");
    fs::write(&list, &text)?;
    fs::write(root.join("new"), [])?;
    let expected = run(&list, &pc, Action::Review, &|| false)?.info;
    assert!(!expected.enabled && !expected.due());
    assert_eq!(expected.digest, checked.info.digest);
    let updated = run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(
        updated.refresh && !updated.info.enabled,
        "{}",
        updated.message
    );
    assert_eq!(fs::read(root.join(CHECK))?, marker);
    assert!(fs::read_to_string(&list)?.lines().any(|line| line == "new"));
    Ok(())
}

#[test]
fn tc_238_update_now_on_plain_text_does_not_opt_in_or_overwrite_edits() -> Result<()> {
    let tmp = TempDir::new("manual-plain");
    let base = tmp.path().canonicalize()?;
    let root = base.join("manual");
    fs::create_dir(&root)?;
    let list = root.join("FileList.txt");
    let profile = base.join("pc");
    let run_action = |a| run(&list, &profile, a, &|| false);
    fs::write(&list, "# comment\nbefore\n")?;
    fs::write(root.join("after"), [])?;
    let expected = run_action(Action::Review)?.info;
    fs::write(&list, "# edited\nbefore\n")?;
    let unchanged = run_action(Action::Update {
        now: true,
        expected,
    })?;
    assert!(!unchanged.refresh);
    assert_eq!(fs::read_to_string(&list)?, "# edited\nbefore\n");
    let expected = run_action(Action::Review)?.info;
    let out = run_action(Action::Update {
        now: true,
        expected,
    })?;
    assert!(out.refresh && !out.info.enabled);
    assert_eq!(fs::read_to_string(&list)?, "# edited\nafter\n");
    assert!(!root.join(CHECK).exists());
    Ok(())
}

#[test]
fn tc_241_interval_save_preserves_local_partial_warnings() -> Result<()> {
    for (with_profile, filtered) in [(true, false), (false, false), (true, true), (false, true)] {
        let tmp = TempDir::new("interval-partial");
        let (list, pc) = fixture(&tmp);
        let root = list.parent().unwrap();
        if filtered {
            let mut plan = ignore_preflight(root)?;
            let rules = crate::ignore_list::IgnoreRules::from(vec!["excluded".into()]);
            set_creation_ignore(&mut plan, Some(&rules), true)?;
            let plan = creation_plan_cancellable(plan, Some(true), &|| false)?;
            assert_eq!(
                execute_filelist_write_plan(&plan, &|| false).status,
                FileListWriteStatus::Completed
            );
            expire(&list);
        }
        let peer = tmp.path().canonicalize()?.join("peer");
        let profile = with_profile.then_some(pc.as_path());
        let local = |action| run_inspected(&list, profile, action, Some(root), &|| false);
        let action = Action::Update {
            now: false,
            expected: local(Action::Inspect)?.info,
        };
        let partial = || {
            Ok(refresh::Changes {
                added: 1,
                body: "one\ntwo\n".into(),
                warnings: vec![Warning {
                    path: "one".into(),
                    reason: "Denied".into(),
                }],
                ..Default::default()
            })
        };
        let scan = if let Some(pc) = profile {
            run_with(&list, pc, action, &|| false, |_, _, _| partial())?
        } else {
            run_checked(&list, None, action, Some(root), &|| false, |_, _, _, _| {
                partial()
            })?
        };
        assert!(scan.info.partial && !scan.info.due());
        assert_eq!(scan.info.ignore_rules.is_some(), filtered);
        assert_eq!(scan.info.warnings.len(), 1);
        let saved = local(Action::SetInterval {
            hours: 7,
            expected: scan.info.clone(),
        })?;
        let mut reopened = local(Action::Inspect)?.info;
        if profile.is_none() {
            reopened.restore_unsaved(&saved.info);
        }
        for info in [&saved.info, &reopened] {
            assert_eq!(info.hours, 7);
            assert_eq!(info.ignore_rules, scan.info.ignore_rules);
            assert_eq!(info.warnings, scan.info.warnings);
            assert_eq!(info.partial_at, scan.info.partial_at);
            assert!(info.partial && !info.due());
        }
        assert!(!root.join(CHECK).exists());
        let other = run(&list, &peer, Action::Inspect, &|| false)?.info;
        assert_eq!(other.hours, 7);
        assert!(other.partial && other.due() && other.warnings.is_empty());
    }
    Ok(())
}

#[test]
fn tc_241_interval_save_preserves_peer_completion() -> Result<()> {
    let tmp = TempDir::new("interval-after-peer-check");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    let peer = tmp.path().canonicalize()?.join("peer");
    let mut policy = Policy::parse(&fs::read(&list)?);
    policy.partial = true;
    fs::write(&list, policy.render(root, true, b"", b"one\n")?)?;
    expire(&list);
    let completed = update_list(&list, &peer, false)?;
    assert!(completed.info.partial && completed.info.checked.is_some());
    // Make the complete check older than the next settings save on every filesystem.
    fs::File::options()
        .write(true)
        .open(root.join(CHECK))?
        .set_modified(SystemTime::now() - Duration::from_secs(60))?;
    let inspect = |profile: &Path| run(&list, profile, Action::Inspect, &|| false).map(|o| o.info);
    let expected = inspect(&pc)?;
    assert!(expected.partial && !expected.due());
    let saved = run(
        &list,
        &pc,
        Action::SetInterval { hours: 7, expected },
        &|| false,
    )?;
    for info in [saved.info, inspect(&pc)?, inspect(&peer)?] {
        assert_eq!(info.hours, 7);
        assert!(info.enabled && !info.paused && !info.due());
    }
    Ok(())
}

#[test]
fn tc_241_unchanged_partial_does_not_publish_a_complete_check() -> Result<()> {
    let tmp = TempDir::new("partial-unchanged");
    let (list, pc) = fixture(&tmp);
    let inspect = || run(&list, &pc, Action::Inspect, &|| false).map(|o| o.info);
    let before = fs::read(&list)?;
    let expected = inspect()?;
    let out = run_with(
        &list,
        &pc,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
        |_, _, _| {
            Ok(refresh::Changes {
                warnings: vec![Warning {
                    path: "one".into(),
                    reason: "Permission denied".into(),
                }],
                ..Default::default()
            })
        },
    )?;
    assert_eq!(out.info.warnings.len(), 1);
    assert!(!inspect()?.due());
    assert!(!list.parent().unwrap().join(CHECK).exists());
    assert_eq!(fs::read(&list)?, before);
    let expected = inspect()?;
    let recovered = run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(recovered.info.checked.is_some() && recovered.info.warnings.is_empty());
    Ok(())
}

#[test]
fn tc_241_local_warning_receipt_cannot_block_an_authorized_update() -> Result<()> {
    let tmp = TempDir::new("damaged-warning-receipt");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    let receipt = receipt_path(&pc, root).with_extension("partial");
    fs::create_dir_all(receipt.parent().unwrap())?;
    fs::write(&receipt, "invalid")?;
    let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert!(expected.due() && !expected.paused);
    assert!(expected
        .problems
        .iter()
        .any(|p| !p.error && p.reason.contains("warning")));
    fs::write(root.join("new"), "")?;
    let result = run(
        &list,
        &pc,
        Action::Update {
            now: false,
            expected,
        },
        &|| false,
    )?;
    assert!(result.refresh);
    assert!(fs::read_to_string(&list)?.lines().any(|s| s == "new"));
    // Do not silently remove an unrecognized receipt.
    assert_eq!(fs::read_to_string(&receipt)?, "invalid");
    Ok(())
}

#[test]
fn tc_241_warning_storage_failure_does_not_discard_the_scan() -> Result<()> {
    let tmp = TempDir::new("blocked-warning-receipt");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    fs::create_dir_all(receipt_path(&pc, root).with_extension("partial"))?;
    for profile in [Some(pc.as_path()), None] {
        let inspect = || {
            run_inspected(&list, profile, Action::Inspect, Some(root), &|| false).map(|o| o.info)
        };
        let expected = inspect()?;
        assert!(expected.due());
        let result = run_checked(
            &list,
            profile,
            Action::Update {
                now: false,
                expected,
            },
            Some(root),
            &|| false,
            |_, _, _, _| {
                Ok(refresh::Changes {
                    warnings: vec![Warning {
                        path: "one".into(),
                        reason: "Denied".into(),
                    }],
                    ..Default::default()
                })
            },
        )?;
        assert!(
            result.message.contains("Could not save warning details"),
            "{}",
            result.message
        );
        assert_eq!(result.info.warnings.len(), 1);
        assert!(!result.info.due());
        assert!(!root.join(CHECK).exists());
        let mut reopened = inspect()?;
        reopened.restore_unsaved(&result.info);
        assert_eq!(reopened, result.info);
    }
    Ok(())
}

#[test]
fn tc_241_unsaved_warnings_allow_retry_over_older_receipt() -> Result<()> {
    let tmp = TempDir::new("old-warning-receipt");
    let (list, pc) = fixture(&tmp);
    let warnings = |path: &str| {
        Warnings::collect(vec![Warning {
            path: path.into(),
            reason: "Denied".into(),
        }])
    };
    save_warnings(&pc, &list, warnings("old")?, false)?;
    let mut expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert_eq!(expected.warnings, warnings("old")?);
    let later = expected.partial_at.unwrap() + Duration::from_secs(1);
    expected.retain_unsaved(warnings("new")?, true, later);
    let current = run(&list, &pc, Action::Inspect, &|| false)?.info;
    for mut other in [
        Info {
            modified: None,
            ..current.clone()
        },
        Info {
            digest: Some("other".into()),
            ..current.clone()
        },
        Info {
            checked: Some(SystemTime::now()),
            ..current.clone()
        },
        Info {
            resolved_root: pc.clone(),
            ..current.clone()
        },
    ] {
        let unchanged = other.clone();
        other.restore_unsaved(&expected);
        assert_eq!(other, unchanged);
    }
    let mut reloaded = current;
    reloaded.restore_unsaved(&expected);
    assert_eq!(reloaded, expected);
    let result = run(
        &list,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(result.info.checked.is_some(), "{}", result.message);
    assert!(result.info.warnings.is_empty());
    Ok(())
}

#[test]
fn tc_241_unsaved_warnings_cannot_follow_a_peer_commit_or_check() -> Result<()> {
    for replace in [true, false] {
        let tmp = TempDir::new("peer-after-partial");
        let (list, pc) = fixture(&tmp);
        let root = list.parent().unwrap();
        fs::create_dir_all(receipt_path(&pc, root).with_extension("partial"))?;
        let expected = run(&list, &pc, Action::Inspect, &|| false)?.info;
        let scanned = std::cell::Cell::new(false);
        let intervened = std::cell::Cell::new(false);
        let result = run_with(
            &list,
            &pc,
            Action::Update {
                now: true,
                expected,
            },
            &|| {
                if scanned.get() && !root.join(LOCK).exists() && !intervened.replace(true) {
                    let committed = fs::read(&list).unwrap();
                    let p = Policy::parse(&committed);
                    assert!(p.partial);
                    if replace {
                        fs::write(
                            &list,
                            Policy::default()
                                .render(root, true, b"", b"peer\n")
                                .unwrap(),
                        )
                        .unwrap();
                    } else {
                        fs::write(root.join(CHECK), format!("FWCHECK1{}", p.digest.unwrap()))
                            .unwrap();
                    }
                }
                false
            },
            |_, _, _| {
                scanned.set(true);
                Ok(refresh::Changes {
                    body: "one\ntwo\n".into(),
                    added: 1,
                    kinds: vec![1, 1],
                    warnings: vec![Warning {
                        path: "private".into(),
                        reason: "Denied".into(),
                    }],
                    ..Default::default()
                })
            },
        )?;
        assert!(
            intervened.get() && result.refresh && result.message.contains("Could not save warning")
        );
        assert_eq!(
            result.info,
            run(&list, &pc, Action::Inspect, &|| false)?.info
        );
        assert!(result.info.warnings.is_empty());
    }
    Ok(())
}

fn update_list(file: &Path, pc: &Path, now: bool) -> Result<Outcome> {
    let expected = run(file, pc, Action::Inspect, &|| false)?.info;
    run(file, pc, Action::Update { now, expected }, &|| false)
}

fn hierarchy(file: &Path) -> Result<Vec<PathBuf>> {
    crate::indexer::build_entries_from_filelist_hierarchy(
        file,
        file.parent().unwrap(),
        true,
        true,
        || false,
    )
}

#[test]
fn tc_238_nested_priority_survives_repeated_parent_saves() -> Result<()> {
    let tmp = TempDir::new("nested-priority");
    filelist_cache::with_test_dir(&tmp.path().join("private"), || {
        let (file, pc) = fixture(&tmp);
        let root = file.parent().unwrap();
        expire(&file);
        let base = file.metadata()?.modified()?;
        // Exceed the 256 KiB cache threshold with short filesystem components.
        let dir = root.join("字".repeat(60));
        fs::create_dir(&dir)?;
        let prefix = "字".repeat(40);
        for i in 0..900 {
            fs::write(dir.join(format!("{prefix}{i}")), [])?;
        }
        for (dir, seconds) in [("new", 10), ("equal", 0), ("old", -10)] {
            fs::create_dir(root.join(dir))?;
            fs::write(root.join(dir).join("disk"), [])?;
            let child = root.join(dir).join("filelist.txt");
            fs::write(&child, "selected\n")?;
            fs::File::options()
                .write(true)
                .open(child)?
                .set_modified(if seconds < 0 {
                    base - Duration::from_secs(10)
                } else {
                    base + Duration::from_secs(seconds as u64)
                })?;
        }
        let child = root.join("new/filelist.txt");
        let modified = child.metadata()?.modified()?;
        for now in [false, true] {
            if now {
                fs::write(root.join("other"), [])?;
            }
            let saved = update_list(&file, &pc, now)?;
            assert!(saved.refresh && !saved.info.paused, "{}", saved.message);
            assert!(file.metadata()?.modified()? > modified);
            assert_eq!(fs::read_to_string(&child)?, "selected\n");
            assert_eq!(child.metadata()?.modified()?, modified);
            assert!(filelist_cache::test_cached_paths(&file, root).contains(&child));
            for cached in [true, false] {
                if !cached {
                    for path in [
                        filelist_cache::location(&file).unwrap(),
                        root.join("FileList.cache"),
                    ] {
                        if path.exists() {
                            fs::remove_file(path)?;
                        }
                    }
                    assert!(filelist_cache::load(&file, root, None, &|| false)?.is_none());
                }
                let rows = hierarchy(&file)?;
                for dir in ["new", "equal", "old"] {
                    assert_eq!(
                        rows.contains(&root.join(dir).join("selected")),
                        dir == "new",
                        "{rows:?}"
                    );
                    assert_eq!(rows.contains(&root.join(dir).join("disk")), dir != "new");
                }
            }
        }
        fs::write(&child, "edited\n")?;
        let before = fs::read(&file)?;
        assert!(update_list(&file, &pc, true)?.refresh);
        assert_eq!(before, fs::read(&file)?);
        assert!(hierarchy(&file)?.contains(&root.join("new/edited")));
        fs::remove_file(&child)?;
        update_list(&file, &pc, true)?;
        assert!(hierarchy(&file)?.contains(&root.join("new/disk")));
        Ok(())
    })
}

#[test]
fn tc_238_unreadable_child_retains_only_its_scope_and_recovers() -> Result<()> {
    let tmp = TempDir::new("child-fallback");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    expire(&file);
    fs::create_dir_all(root.join("sub/deep"))?;
    let child = root.join("sub/FileList.txt");
    let prior = root.join("sub/deep/prior");
    fs::write(&prior, [])?;
    fs::write(&child, "selected\n")?;
    update_list(&file, &pc, false)?;
    fs::remove_file(&prior)?;
    fs::write(&child, [0xff])?;
    fs::write(root.join("outside"), [])?;
    let result = update_list(&file, &pc, true)?;
    assert_eq!(result.info.warnings.len(), 1, "{}", result.message);
    assert!(result.info.partial && !result.info.paused);
    assert!(!root.join(CHECK).exists());
    let rows = hierarchy(&file)?;
    assert!(rows.contains(&prior) && rows.contains(&root.join("outside")));
    assert_eq!(fs::read(&child)?, [0xff]);
    fs::write(&child, "repaired\n")?;
    assert!(update_list(&file, &pc, true)?.info.warnings.is_empty());
    assert!(hierarchy(&file)?.contains(&root.join("sub/repaired")));
    assert!(!fs::read_to_string(&file)?
        .replace('\\', "/")
        .contains("sub/deep/prior"));
    Ok(())
}

#[test]
fn tc_238_scheduled_update_under_ancestor_is_root_only() -> Result<()> {
    let tmp = TempDir::new("ancestor-enabled");
    let (file, pc) = fixture(&tmp);
    let ancestor = tmp.path().join("FileList.txt");
    fs::write(&ancestor, "shared/FileList.txt\n")?;
    let before = ancestor.metadata()?.modified()?;
    expire(&file);
    fs::write(file.parent().unwrap().join("second"), [])?;
    assert!(update_list(&file, &pc, false)?.refresh);
    assert!(fs::read_to_string(&file)?.contains("second"));
    update_list(&file, &pc, true)?;
    assert!(file.parent().unwrap().join(CHECK).is_file());
    assert_eq!(fs::read_to_string(&ancestor)?, "shared/FileList.txt\n");
    assert_eq!(ancestor.metadata()?.modified()?, before);
    Ok(())
}

#[test]
fn tc_238_each_level_uses_its_own_base_after_opt_in_and_full_update() -> Result<()> {
    let tmp = TempDir::new("grandchild-priority");
    let (parent, pc) = fixture(&tmp);
    let root = parent.parent().unwrap();
    let folder = root.join("child");
    fs::create_dir_all(folder.join("grand"))?;
    let child = folder.join("FileList.txt");
    let grand = folder.join("grand/FileList.txt");
    fs::write(&child, "grand/FileList.txt\ngrand/stale\n")?;
    fs::write(&grand, "winner\n")?;
    let base = parent.metadata()?.modified()?;
    for (path, secs) in [(&child, 50), (&grand, 100)] {
        fs::File::options()
            .write(true)
            .open(path)?
            .set_modified(base + Duration::from_secs(secs))?;
    }
    let inspect = || run(&child, &pc, Action::Inspect, &|| false).map(|o| o.info);
    run(
        &child,
        &pc,
        Action::Enable {
            reviewed: inspect()?.reviewed,
        },
        &|| false,
    )?;
    assert!(hierarchy(&child)?.contains(&folder.join("grand/winner")));
    run(
        &child,
        &pc,
        Action::SetInterval {
            hours: 7,
            expected: inspect()?,
        },
        &|| false,
    )?;
    assert!(hierarchy(&child)?.contains(&folder.join("grand/winner")));
    let expected = inspect()?;
    run(&child, &pc, Action::FullUpdate { expected }, &|| false)?;
    let child_bytes = fs::read(&child)?;
    update_list(&parent, &pc, false)?;
    assert_eq!(child_bytes, fs::read(&child)?);
    assert!(hierarchy(&parent)?.contains(&folder.join("grand/winner")));
    fs::File::options()
        .write(true)
        .open(&grand)?
        .set_modified(base + Duration::from_secs(25))?;
    assert!(!hierarchy(&parent)?.contains(&folder.join("grand/winner")));
    Ok(())
}

#[test]
fn tc_238_inactive_invalid_child_does_not_block_inventory() -> Result<()> {
    let tmp = TempDir::new("stale-child");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    fs::create_dir(root.join("sub"))?;
    let child = root.join("sub/FileList.txt");
    fs::write(&child, [0xff])?;
    fs::File::options()
        .write(true)
        .open(&child)?
        .set_modified(file.metadata()?.modified()?)?;
    fs::write(root.join("sub/disk"), [])?;
    let result = update_list(&file, &pc, false)?;
    assert!(result.info.warnings.is_empty());
    assert!(hierarchy(&file)?.contains(&root.join("sub/disk")));
    Ok(())
}

#[test]
fn tc_238_manual_off_keeps_bom_and_child_priority() -> Result<()> {
    let tmp = TempDir::new("manual-hierarchy");
    let root = tmp.path().canonicalize()?.join("manual");
    let pc = tmp.path().canonicalize()?.join("profile");
    fs::create_dir_all(root.join("sub"))?;
    let file = root.join("FileList.txt");
    fs::write(&file, "\u{feff}sub/FileList.txt\r\n")?;
    expire(&file);
    fs::write(root.join("sub/FileList.txt"), "custom\n")?;
    fs::write(root.join("extra"), [])?;
    let expected = run(&file, &pc, Action::Review, &|| false)?.info;
    let saved = run(
        &file,
        &pc,
        Action::Update {
            now: true,
            expected,
        },
        &|| false,
    )?;
    assert!(saved.refresh && !saved.info.enabled);
    assert!(fs::read(&file)?.starts_with(BOM));
    assert!(hierarchy(&file)?.contains(&root.join("sub/custom")));
    Ok(())
}

#[cfg(unix)]
#[test]
fn tc_238_managed_child_link_cannot_redirect_the_inventory() -> Result<()> {
    let tmp = TempDir::new("managed-link");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    fs::create_dir(root.join("sub"))?;
    let child = root.join("sub/FileList.txt");
    fs::write(&child, "selected\n")?;
    fs::write(root.join("sub/disk"), [])?;
    update_list(&file, &pc, false)?;
    let outside = tmp.path().join("outside");
    fs::write(&outside, "redirected\n")?;
    fs::remove_file(&child)?;
    std::os::unix::fs::symlink(&outside, &child)?;
    let outcome = update_list(&file, &pc, true)?;
    assert_eq!(outcome.info.warnings.len(), 1);
    let rows = hierarchy(&file)?;
    assert!(rows.contains(&root.join("sub/disk")));
    assert!(!rows.contains(&root.join("sub/redirected")));
    assert_eq!(fs::read_to_string(outside)?, "redirected\n");
    Ok(())
}

#[test]
fn tc_238_manual_ancestor_keeps_managed_child_fallback() -> Result<()> {
    let tmp = TempDir::new("manual-above-managed");
    let (child, _) = fixture(&tmp);
    let root = child.parent().unwrap();
    let ancestor = root.parent().unwrap().join("FileList.txt");
    fs::write(&ancestor, "shared/FileList.txt\n")?;
    expire(&ancestor);
    let body = b"grand/FileList.txt\ngrand/retained\n";
    fs::write(&child, Policy::default().render(root, true, b"", body)?)?;
    fs::File::options()
        .write(true)
        .open(&child)?
        .set_modified(ancestor.metadata()?.modified()? + Duration::from_secs(25))?;
    fs::create_dir(root.join("grand"))?;
    let grand = root.join("grand/FileList.txt");
    fs::write(&grand, [0xff])?;
    assert!(hierarchy(&ancestor)?.contains(&root.join("grand/retained")));
    #[cfg(unix)]
    {
        let other = root.parent().unwrap().join("other");
        fs::write(&other, "redirected\n")?;
        fs::remove_file(&grand)?;
        std::os::unix::fs::symlink(other, &grand)?;
        assert!(hierarchy(&ancestor)?.contains(&root.join("grand/retained")));
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn tc_238_windows_hides_only_current_management_files() -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let tmp = TempDir::new("hidden-management");
    let (list, pc) = fixture(&tmp);
    let root = list.parent().unwrap();
    let hidden = |name: &str| -> Result<bool> {
        Ok(fs::metadata(root.join(name))?.file_attributes() & 2 != 0)
    };
    assert!(hidden(GUARD)?);
    let claim = Claim::take(root)?.unwrap();
    assert!(hidden(LOCK)?);
    drop(claim);
    assert!(!root.join(LOCK).exists());
    update_list(&list, &pc, true)?;
    assert!(hidden(CHECK)?);
    update_list(&list, &pc, true)?;
    assert!(hidden(CHECK)?);
    // Simulate upgrading an existing visible guard and check record.
    fs::remove_file(root.join(GUARD))?;
    fs::write(root.join(GUARD), [])?;
    let record = fs::read(root.join(CHECK))?;
    fs::remove_file(root.join(CHECK))?;
    fs::write(root.join(CHECK), &record)?;
    let checked = root.join(CHECK).metadata()?.modified()?;
    fs::write(root.join(LEGACY_GUARD), [])?;
    fs::write(root.join("two"), [])?;
    run(&list, &pc, Action::Inspect, &|| false)?;
    assert!(!hidden(GUARD)? && !hidden(CHECK)?);
    assert!(update_list(&list, &pc, true)?.refresh);
    assert!(hidden(GUARD)? && hidden(CHECK)?);
    assert_eq!(fs::read(root.join(CHECK))?, record);
    assert_eq!(root.join(CHECK).metadata()?.modified()?, checked);
    for name in ["FileList.txt", "two", LEGACY_GUARD] {
        assert!(!hidden(name)?);
    }
    Ok(())
}

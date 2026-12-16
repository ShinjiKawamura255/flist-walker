use super::*;
use crate::indexer::tests::TempDir;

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
        Action::Configure {
            enable: true,
            reviewed: run(&file, &pc, Action::Inspect, &|| false)
                .unwrap()
                .info
                .reviewed,
        },
        &|| false,
    )
    .unwrap();
    assert!(marked.info.enabled && !marked.info.approved);
    let approved = run(&file, &pc, Action::Permit(true), &|| false).unwrap();
    assert!(!approved.info.due());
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
            |root, cancel| {
                fs::File::create_new(base.join("scan"))?;
                wait(&base.join("resume"));
                scan(root, cancel)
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
        let expected = run(&file, &pc, Action::Permit(true), &|| false)
            .unwrap()
            .info;
        let try_update = || {
            run_with(
                &file,
                &pc,
                Action::Update {
                    now: false,
                    expected: expected.clone(),
                },
                &|| false,
                |_, _| panic!("duplicate scan"),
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
                    |dir, cancel| {
                        scans.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        scan(dir, cancel)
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
fn tc_238_manual_edits_errors_cancellation_and_permission_do_not_publish() {
    let tmp = TempDir::new("shared-edits");
    let (file, pc) = fixture(&tmp);
    let root = file.parent().unwrap();
    let original = fs::read(&file).unwrap();
    let expected = run(&file, &pc, Action::Inspect, &|| false).unwrap().info;
    let action = Action::Update {
        now: false,
        expected,
    };
    assert!(run(&file, &tmp.path().join("reader"), action.clone(), &|| false).is_err());
    assert!(
        run_with(&file, &pc, action.clone(), &|| false, |_, _| bail!(
            "unreadable subtree"
        ))
        .is_err()
    );
    let stopped = std::cell::Cell::new(false);
    assert!(
        run_with(&file, &pc, action.clone(), &|| stopped.get(), |_, _| {
            stopped.set(true);
            Ok(vec!["other".into()])
        })
        .is_err()
    );
    assert!(!root.join(LOCK).exists());
    assert_eq!(fs::read(&file).unwrap(), original);
    let edited = String::from_utf8(original)
        .unwrap()
        .replace("one\n", "new\n");
    assert!(run_with(&file, &pc, action, &|| false, |_, _| {
        fs::write(&file, &edited)?;
        Ok(vec!["one".into(), "two".into()])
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
            Action::Configure {
                enable: false,
                reviewed: None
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
        assert!(info.enabled && !info.approved && !info.paused);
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
        Action::Configure {
            enable: true,
            reviewed: run(&file, &pc, Action::Inspect, &|| false)
                .unwrap()
                .info
                .reviewed,
        },
        &|| false,
    )
    .unwrap();
    let expected = run(&file, &pc, Action::Permit(true), &|| false)
        .unwrap()
        .info;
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
    let resume = Action::Configure {
        enable: true,
        reviewed: review.reviewed,
    };
    assert!(run(&file, &pc, resume, &|| false).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), second);
    let reviewed = run(&file, &pc, Action::Inspect, &|| false)
        .unwrap()
        .info
        .reviewed;
    let accepted = run(
        &file,
        &pc,
        Action::Configure {
            enable: true,
            reviewed,
        },
        &|| false,
    )
    .unwrap();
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
    let error = run(
        &file,
        &base,
        Action::Configure {
            enable: true,
            reviewed,
        },
        &|| false,
    )
    .unwrap_err();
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
    let marked = run(
        &file,
        &base,
        Action::Configure {
            enable: true,
            reviewed,
        },
        &|| false,
    )
    .unwrap();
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
            |root, _| {
                age_lease(root, 901);
                next.replace(Claim::take(root)?);
                let mut paths = vec!["one".to_owned()];
                if changed {
                    paths.push("two".into());
                }
                Ok(paths)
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
    assert_eq!(
        execute_filelist_write_plan(&plan, &|| false).status,
        FileListWriteStatus::Completed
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
    assert!(info.enabled && !info.paused && info.approved);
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
    assert!(expected.enabled && !expected.paused && expected.approved);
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
    assert!(new_text.contains("UpdateInterval=12h"));
    assert_eq!(saved.info.digest, expected.digest);
    assert!(save().is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), new_text);
    let manual = new_text.replace("UpdateInterval=12h", "UpdateInterval=7h");
    fs::write(&file, &manual).unwrap();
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
    assert_eq!(after.info.hours, 7);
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

//! Synthetic enumeration, real managed writes and cache reads. Run each
//! operation in a fresh process so an earlier peak cannot mask the next one.
use super::*;
use crate::entry::EntryKind;
use crate::indexer::{tests::TempDir, WalkSnapshot};
use std::io::{BufRead, BufReader};
use std::process::Command;

struct Dataset {
    rows: usize,
    dirs: usize,
    readable: usize,
    width: usize,
    longer: usize,
}

impl Dataset {
    fn new(root: &Path, rows: usize, bytes: usize) -> Result<Self> {
        ensure!(
            rows >= 100_000
                && rows.is_multiple_of(2000)
                && rows <= filelist_cache::MAX_ROWS
                && bytes <= LIMIT,
            "Unsupported benchmark scale"
        );
        let dirs = rows / 1000;
        let readable = if std::env::var_os("FLIST_BENCH_RETAIN_90").is_some() {
            dirs / 10
        } else {
            dirs / 2
        };
        ensure!(readable >= b"#@FlistWalker Partial=true\n".len());
        let header = Policy::default().header(root, true, b"", 0, Some("0".repeat(64)))?;
        // Two top level directories. 999 files per leaf, except the
        // first and last leaves which each give up one row for the parents.
        let files = rows - dirs - 2;
        let names = bytes
            .checked_sub(header.len() + 4 + dirs * 8 + files * 9)
            .context("too few bytes")?;
        let width = names / files;
        ensure!((36..=240).contains(&width));
        Ok(Self {
            rows,
            dirs,
            readable,
            width,
            longer: names % files,
        })
    }

    fn files(&self, i: usize) -> usize {
        999 - usize::from(i == 0 || i + 1 == self.dirs)
    }

    fn name(&self, i: usize, j: usize, stage: &str) -> String {
        let index = i * 999 + j - usize::from(i > 0);
        let mut len = self.width + usize::from(index < self.longer);
        let changed = i < self.readable && j == 0;
        // Offset the partial header exactly, even in the short-name case.
        if changed
            && i < b"#@FlistWalker Partial=true\n".len()
            && matches!(stage, "partial" | "rebuild")
        {
            len -= 1;
        }
        let tag = if changed {
            stage.as_bytes()[0] as char
        } else {
            'c'
        };
        let mut s = format!(
            "{tag}資料_{j:03}_{:016x}_",
            (index as u64).wrapping_mul(0x9e3779b97f4a7c15)
        );
        s.push_str(&"x".repeat(len - s.len() - 4));
        s.push_str(".txt");
        s
    }

    fn write(&self, root: &Path, stage: &str) -> Result<()> {
        let rebuild = stage == "rebuild";
        let mut snapshot = WalkSnapshot::for_root(root)?;
        snapshot.push(root.join("a"), Some(EntryKind::dir()));
        snapshot.push(root.join("b"), Some(EntryKind::dir()));
        if rebuild {
            snapshot.walked.as_mut().unwrap().warnings.push(denied());
        }
        for i in 0..if rebuild { self.readable } else { self.dirs } {
            let dir = root
                .join(if i < self.readable { "a" } else { "b" })
                .join(format!("{i:05}"));
            snapshot.push(dir.clone(), Some(EntryKind::dir()));
            for j in 0..self.files(i) {
                snapshot.push(dir.join(self.name(i, j, stage)), Some(EntryKind::file()));
            }
        }
        let options = FileListWriteOptions {
            allow_root_overwrite: rebuild,
            propagate_to_ancestors: false,
        };
        let plan = plan_snapshot(root, &snapshot, options, &|| false)
            .map_err(|r| anyhow::anyhow!(r.summary()))?;
        let plan = managed_plan(plan)?;
        assert_eq!(plan.created_entries, self.rows);
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(
            report.status,
            FileListWriteStatus::Completed,
            "{}",
            report.summary()
        );
        assert_eq!(skip, None);
        Ok(())
    }

    fn refresh(&self, list: &Path, profile: &Path, stage: &str) -> Result<()> {
        let partial = stage == "partial";
        let expected = run(list, profile, Action::Permit(true), &|| false)?.info;
        let out = run_with(
            list,
            profile,
            Action::Update {
                now: true,
                expected,
            },
            &|| false,
            |root, old, cancel| {
                enumerate_at(root, old, cancel, false, |dir, budget| {
                    let mut listing = Listing::default();
                    match dir {
                        "" => {
                            for name in ["a", "b"] {
                                listing.push(dir, name, true, budget)?;
                            }
                        }
                        "b/" if partial => listing.warnings.push(denied()),
                        "a/" | "b/" => {
                            let range = if dir == "a/" {
                                0..self.readable
                            } else {
                                self.readable..self.dirs
                            };
                            for i in range {
                                listing.push(dir, &format!("{i:05}"), true, budget)?;
                            }
                        }
                        _ => {
                            let i = dir[2..7].parse()?;
                            for j in 0..self.files(i) {
                                listing.push(dir, &self.name(i, j, stage), false, budget)?;
                            }
                        }
                    }
                    Ok(listing)
                })
            },
        )?;
        assert!(out.refresh && !out.info.paused, "{}", out.message);
        assert_eq!(out.info.warnings.len(), usize::from(partial));
        Ok(())
    }

    fn verify(&self, root: &Path, list: &Path, stage: &str) -> Result<()> {
        let hit = filelist_cache::load(list, root, None, &|| false)?.context("cache missing")?;
        let mut rows = hit.rows(root);
        let mut count = 0;
        let mut retained = 0;
        let mut changed = 0;
        let mut line = String::new();
        let mut reader = BufReader::new(fs::File::open(list)?);
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            if line.starts_with('#') {
                continue;
            }
            let (path, hint) = rows.next().context("missing cached row")?;
            let relative = path.strip_prefix(root)?;
            assert_eq!(relative, Path::new(line.trim_end()));
            let file = path.extension().is_some();
            assert_eq!(
                hint.context("missing kind")?.display,
                if file {
                    EntryKind::file()
                } else {
                    EntryKind::dir()
                }
                .display
            );
            if relative.starts_with("b") {
                retained += 1;
            }
            if file && path.file_name().unwrap().as_encoded_bytes()[0] == stage.as_bytes()[0] {
                changed += 1;
            }
            count += 1;
        }
        assert!(rows.next().is_none());
        assert_eq!(count, self.rows);
        assert_eq!(retained, self.rows - self.readable * 1000);
        if stage != "create" {
            assert_eq!(changed, self.readable);
        }
        Ok(())
    }
}

fn denied() -> Warning {
    Warning {
        path: "b".into(),
        reason: "Access denied".into(),
    }
}

#[test]
#[ignore = "capacity and peak RSS per stage, run with --release --ignored --nocapture"]
fn perf_filelist_capacity() -> Result<()> {
    let rows = std::env::var("FLIST_BENCH_ROWS")
        .unwrap_or_else(|_| "100000".into())
        .parse()?;
    let mib: usize = std::env::var("FLIST_BENCH_MIB")
        .unwrap_or_else(|_| "10".into())
        .parse()?;
    let bytes = mib.checked_mul(1024 * 1024).context("invalid size")?;
    if let Ok(stage) = std::env::var("FLIST_CAPACITY_STEP") {
        let base = std::env::current_dir()?;
        ensure!(
            base.parent() == Some(std::env::temp_dir().canonicalize()?.as_path())
                && base
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("fff-rs-capacity-")
        );
        let root = base.join("share");
        let list = root.join("FileList.txt");
        let dataset = Dataset::new(&root, rows, bytes)?;
        let start = Instant::now();
        filelist_cache::with_test_dir(&base.join("cache"), || match stage.as_str() {
            "create" | "rebuild" => dataset.write(&root, &stage),
            "full" | "partial" => dataset.refresh(&list, &base.join("profile"), &stage),
            _ => dataset.verify(
                &root,
                &list,
                stage.strip_prefix("verify-").context("unknown stage")?,
            ),
        })?;
        assert_eq!(list.metadata()?.len(), bytes as u64);
        eprintln!(
            "CAPACITY rows={rows} MiB={mib} stage={stage} seconds={:.3}",
            start.elapsed().as_secs_f64()
        );
        return Ok(());
    }
    let tmp = TempDir::new("capacity");
    fs::create_dir(tmp.path().join("share"))?;
    Dataset::new(&tmp.path().join("share"), rows, bytes)?;
    for operation in ["create", "full", "partial", "rebuild"] {
        for phase in [operation.to_owned(), format!("verify-{operation}")] {
            let bin = std::env::current_exe()?;
            let mut cmd =
                if cfg!(target_os = "macos") && std::env::var_os("FLIST_BENCH_RSS").is_some() {
                    let mut cmd = Command::new("/usr/bin/time");
                    cmd.arg("-l").arg(bin);
                    cmd
                } else {
                    Command::new(bin)
                };
            eprintln!("BEGIN {phase}");
            let status = cmd
                .current_dir(tmp.path())
                .env("FLIST_CAPACITY_STEP", &phase)
                .args([
                    concat!(module_path!(), "::perf_filelist_capacity")
                        .split_once("::")
                        .unwrap()
                        .1,
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .status()?;
            ensure!(status.success(), "{phase} failed");
        }
    }
    Ok(())
}

#[test]
#[ignore = "run each scale and stage separately under a peak RSS monitor"]
fn perf_filelist_warning_volume() -> Result<()> {
    let n: usize = std::env::var("FW_WARNING_COUNT")?.parse()?;
    ensure!((1..=100_000).contains(&n));
    let stage = std::env::var("FW_WARNING_STAGE")?;
    let temp = TempDir::new("warning-volume");
    let base = temp.path().canonicalize()?;
    let root = base.join("root");
    fs::create_dir(&root)?;
    let pc = base.join("profile");
    let list = root.join("FileList.txt");
    let dir = |i: usize| format!("{i:06}_{}", "x".repeat(193));
    let warning = |i| Warning {
        path: dir(i),
        reason: "アクセスが拒否されました。 (os error 5)".into(),
    };
    {
        use std::io::Write;
        let mut file = std::io::BufWriter::new(fs::File::create(&list)?);
        writeln!(file, "obsolete")?;
        for i in 0..n {
            let path = dir(i);
            writeln!(file, "{path}\n{path}/secret")?;
        }
        file.flush()?;
    }
    filelist_cache::with_test_dir(&base.join("cache"), || -> Result<()> {
        let expected = run(&list, &pc, Action::Review, &|| false)?.info;
        let start = Instant::now();
        match stage.as_str() {
            "update" => {
                let out = run_with(
                    &list,
                    &pc,
                    Action::Update {
                        now: true,
                        expected,
                    },
                    &|| false,
                    |root, body, cancel| {
                        enumerate_at(root, body, cancel, false, |folder, budget| {
                            let mut listing = Listing::default();
                            if folder.is_empty() {
                                listing.push(folder, "visible", false, budget)?;
                                for i in 0..n {
                                    listing.push(folder, &dir(i), true, budget)?;
                                }
                            } else {
                                listing.warnings.push(warning(folder[..6].parse()?));
                            }
                            Ok(listing)
                        })
                    },
                )?;
                ensure!(
                    out.refresh && out.info.warnings.len() == n,
                    "{}",
                    out.message
                );
            }
            "rebuild" => {
                let mut snapshot = WalkSnapshot::for_root(&root)?;
                snapshot.push(root.join("visible"), Some(EntryKind::file()));
                for i in 0..n {
                    snapshot.push(root.join(dir(i)), Some(EntryKind::dir()));
                }
                let warnings = Warnings::collect((0..n).map(warning).collect())?;
                snapshot.walked.as_mut().unwrap().warnings = warnings.clone();
                let plan = plan_snapshot(
                    &root,
                    &snapshot,
                    FileListWriteOptions {
                        allow_root_overwrite: true,
                        propagate_to_ancestors: false,
                    },
                    &|| false,
                )
                .map_err(|r| anyhow::anyhow!(r.summary()))?;
                ensure!(plan.created_entries == 2 * n + 1);
                let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
                ensure!(
                    report.status == FileListWriteStatus::Completed && skip.is_none(),
                    "{} {skip:?}",
                    report.summary()
                );
                save_warnings(&pc, &list, warnings, false)?;
            }
            _ => anyhow::bail!("Unknown benchmark stage"),
        }
        let elapsed = start.elapsed();
        let receipt = permit_path(&pc, &root).with_extension("partial");
        let start = Instant::now();
        let mut info = Info {
            modified: Some(fs::metadata(&list)?.modified()?),
            ..Default::default()
        };
        local::restore(&permit_path(&pc, &root), &mut info)?;
        let reload = start.elapsed();
        ensure!(info.warnings.len() == n && info.warnings.group_count() == 1);
        for (i, path) in info.warnings.paths().enumerate() {
            ensure!(path == dir(i));
        }
        let text = fs::read_to_string(&list)?.replace('\\', "/");
        ensure!(
            text.lines().count() == 2 * n + 1
                && text.contains("visible")
                && !text.contains("obsolete")
        );
        let mut kept = 0;
        for line in text.lines().filter_map(|s| s.strip_suffix("/secret")) {
            ensure!(line == dir(kept));
            kept += 1;
        }
        ensure!(kept == n);
        let cache =
            filelist_cache::load(&list, &root, None, &|| false)?.context("missing cache")?;
        ensure!(cache.rows(&root).count() == 2 * n + 1);
        eprintln!("warning-volume stage={stage} count={n} elapsed={elapsed:?} reload={reload:?} receipt={}",fs::metadata(receipt)?.len());
        Ok(())
    })
}

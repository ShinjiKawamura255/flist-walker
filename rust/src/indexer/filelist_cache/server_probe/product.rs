//! Same share, page waits and oracle as the serial probe. Substitute only
//! directory I/O. Use the real merge, previous index and FWLIST08 encoder.
use super::*;
use crate::indexer::{auto::refresh, tests::TempDir};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn wait_for_version(list: &Path, size: usize) {
    let start = Instant::now();
    while !can_publish(list, size) {
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn product(share: &Share) -> Result<()> {
    let temp = TempDir::new("managed-bench");
    let root = temp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let mut source = String::new();
    for d in 0..share.dirs {
        source.push_str(&rows(d, share.files, false));
    }
    let digest = Sha256::digest(source.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let header=format!("#@FlistWalker AutoUpdate=true\n#@FlistWalker UpdateInterval=24h\n#@FlistWalker BodySHA256={digest}\n");
    source.insert_str(0, &header);
    fs::write(&list, &source)?;
    wait_for_version(&list, source.len());
    with_test_dir(&root.join("private"), || -> Result<()> {
        // Seed the previous generation outside timing, with the same production
        // encoder used after an already deduplicated full enumeration.
        publish_with(&list, source.as_bytes(), &|| false, Some(Reuse::default())).unwrap();
        let (path, key) = slot(&list).unwrap();
        let visits = AtomicUsize::new(0);
        let before = &source[header.len()..];
        REUSED.set(0);
        let now = Instant::now();
        let changes = refresh::enumerate(before, &|| false, |dir, budget| {
            let mut listing = refresh::Listing::default();
            // Charge two path checks around opening the directory.
            share.wait(2);
            if dir.is_empty() {
                share.wait(share.dirs.div_ceil(256));
                for d in 0..share.dirs {
                    listing.push(dir, &format!("部門_{d:05}"), true, budget)?;
                }
            } else {
                visits.fetch_add(1, Relaxed);
                let d = dir
                    .trim_end_matches('/')
                    .strip_prefix("部門_")
                    .unwrap()
                    .parse()?;
                let names = share.list(d)?;
                for row in names.lines().skip(1) {
                    listing.push(dir, row.rsplit_once(SEP).unwrap().1, false, budget)?;
                }
            }
            Ok(listing)
        })?;
        let scan_ms = now.elapsed().as_secs_f64() * 1000.;
        let image = if changes.added + changes.removed.len() == 0 {
            None
        } else {
            let reuse = prepare_reuse(&list, source.as_bytes(), &changes, &|| false).unwrap();
            Some(build(&list, key, changes.body.as_bytes(), &|| false, Some(reuse)).unwrap())
        };
        let total = now.elapsed().as_secs_f64() * 1000.;
        ensure!(visits.load(Relaxed) == share.dirs);
        let text = if image.is_some() {
            &changes.body
        } else {
            before
        };
        check_rows(share, text, changes.removed.len(), changes.added)?;
        if let Some(image) = image {
            // Verify every frame via the production reader outside timing.
            fs::write(&list, text)?;
            wait_for_version(&list, text.len());
            fs::write(
                path,
                seal(&list, text.as_bytes(), image, &|| false).unwrap(),
            )?;
            let hit = load(&list, &root, None, &|| false)?.unwrap();
            ensure!(hit
                .ranges
                .iter()
                .map(|r| &hit.text[r.start as usize..r.end as usize])
                .eq(text.lines()));
        }
        println!(
            "PRODUCT,{},{},{},{},{},{scan_ms:.3},{total:.3}",
            share.dirs,
            share.files,
            share.latency.as_millis(),
            share.percent,
            REUSED.get()
        );
        Ok(())
    })
}

#[test]
#[ignore = "release comparison on simulated shares"]
fn perf_production_refresh_matrix() -> Result<()> {
    for (dirs, files, ms, percent) in CASES {
        let mut share = Share::new(dirs, files, ms);
        share.percent = percent;
        let old = snapshot(&share)?;
        for rep in 0..3 {
            if rep % 2 == 0 {
                timed(&share, &old, Mode::Serial)?;
            }
            product(&share)?;
            if rep % 2 != 0 {
                timed(&share, &old, Mode::Serial)?;
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "isolated process for peak memory"]
fn perf_production_refresh_capacity() -> Result<()> {
    let dirs = if std::env::var("PROBE_MILLIONS").as_deref() == Ok("3") {
        3000
    } else {
        1000
    };
    let mut share = Share::new(dirs, 999, 1);
    share.percent = 1;
    product(&share)
}

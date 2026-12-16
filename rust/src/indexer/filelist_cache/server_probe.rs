//! Isolated experiment for auto-refresh. No cache or FileList is published.
use super::*;
use anyhow::{ensure, Result};
use std::time::{Duration, Instant};

#[test]
fn attribute_collision_requires_full_enumeration() -> Result<()> {
    let mut share = Share::new(100, 10, 0);
    let old = snapshot(&share)?;
    share.percent = 1;
    share.stale = true;
    let fast = refresh(&share, &old, Mode::Delta)?;
    let safe = refresh(&share, &old, Mode::Reuse)?;
    let serial = refresh(&share, &old, Mode::Serial)?;
    assert_ne!(fast.text, serial.text);
    assert_eq!(safe.text, serial.text);
    assert_eq!(safe.reused, 99);
    assert_eq!(safe.added, 1);
    assert_eq!(safe.removed, 1);
    verify(&safe)?;
    Ok(())
}

#[test]
fn scan_errors_and_changed_versions_abort() -> Result<()> {
    let mut share = Share::new(100, 10, 0);
    let old = snapshot(&share)?;
    share.race = true;
    assert!(refresh(&share, &old, Mode::Delta).is_err());
    share.race = false;
    share.fail = true;
    for mode in [Mode::Serial, Mode::Parallel, Mode::Reuse, Mode::Delta] {
        assert!(refresh(&share, &old, mode).is_err());
    }
    Ok(())
}

mod frames;
mod product;
use frames::{encode_frame, verify, Frame};
use rayon::prelude::*;
use std::{
    collections::HashSet, fmt::Write as _, ops::Range, path::MAIN_SEPARATOR as SEP, sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Serial,
    Parallel,
    Reuse,
    Delta,
}

struct Share {
    dirs: usize,
    files: usize,
    latency: Duration,
    percent: usize,
    stale: bool,
    race: bool,
    fail: bool,
}

impl Share {
    fn new(dirs: usize, files: usize, ms: u64) -> Self {
        Self {
            dirs,
            files,
            latency: Duration::from_millis(ms),
            percent: 0,
            stale: false,
            race: false,
            fail: false,
        }
    }
    fn wait(&self, pages: usize) {
        if !self.latency.is_zero() {
            std::thread::sleep(self.latency * pages as u32);
        }
    }
    fn changed(&self, dir: usize) -> bool {
        dir % 100 < self.percent
    }
    // The mock exposes the same initial stamp (0) for every directory.
    fn stamp(&self, dir: usize, final_check: bool) -> Result<u64> {
        self.wait(1);
        ensure!(!self.fail || dir != 7, "attribute read failed");
        Ok(if self.race && final_check && dir == 4 {
            2
        } else {
            u64::from(!self.stale && self.changed(dir))
        })
    }
    fn list(&self, dir: usize) -> Result<String> {
        self.wait(self.files.div_ceil(256));
        ensure!(!self.fail || dir != 7, "listing interrupted");
        Ok(rows(dir, self.files, self.changed(dir)))
    }
}

// One grouped input block per folder. Each changed folder renames its first file.
pub(super) fn rows(dir: usize, files: usize, changed: bool) -> String {
    let prefix = format!("部門_{dir:05}");
    let mut s = String::with_capacity(40 * (files + 1));
    writeln!(s, "{prefix}").unwrap();
    for i in 0..files {
        let name = if changed && i == 0 {
            "改訂"
        } else {
            "資料"
        };
        writeln!(s, "{prefix}{SEP}{name}_{i:05}.xlsx").unwrap();
    }
    s
}

struct Old {
    text: String,
    blocks: Vec<(Range<usize>, Arc<Frame>)>,
}

fn snapshot(share: &Share) -> Result<Old> {
    let mut text = String::new();
    let mut blocks = Vec::new();
    for d in 0..share.dirs {
        let start = text.len();
        text.push_str(&rows(d, share.files, false));
        blocks.push((start..text.len(), Arc::new(encode_frame(&text[start..])?)));
    }
    Ok(Old { text, blocks })
}

#[derive(Default)]
struct Output {
    text: String,
    frames: Vec<Arc<Frame>>,
    added: usize,
    removed: usize,
    reused: usize,
    listed: usize,
    peak: usize,
    scan_ms: f64,
}

fn adjust(limit: usize, elapsed: Duration, prior: Duration) -> usize {
    if elapsed > prior * 3 / 2 {
        (limit / 2).max(2)
    } else if elapsed <= prior * 5 / 4 {
        (limit * 2).min(8)
    } else {
        limit
    }
}

// Each wave has at most eight jobs. Only the coordinator changes the result.
// Indexed collection keeps the input order even with out-of-order completions.
fn waves<T: Send>(
    pool: Option<&rayon::ThreadPool>,
    count: usize,
    job: impl Fn(usize) -> Result<T> + Sync,
    mut consume: impl FnMut(usize, T) -> Result<()>,
) -> Result<usize> {
    let Some(pool) = pool else {
        for i in 0..count {
            consume(i, job(i)?)?;
        }
        return Ok(1);
    };
    let (mut start, mut limit, mut peak) = (0, 2, 0);
    let mut prior = None;
    while start < count {
        let end = (start + limit).min(count);
        peak = peak.max(end - start);
        let now = Instant::now();
        let batch: Result<Vec<_>> =
            pool.install(|| (start..end).into_par_iter().map(&job).collect());
        let elapsed = now.elapsed();
        for (i, item) in batch?.into_iter().enumerate() {
            consume(start + i, item)?;
        }
        if let Some(prev) = prior {
            limit = adjust(limit, elapsed, prev);
        }
        prior = Some(elapsed);
        start = end;
    }
    Ok(peak)
}

// Preserve previous order, appending additions in enumeration order. The
// fixture has unique names and no comments. Serial/Parallel compare globally
// as auto::run_with does. Grouped reuse can bound the temporary set to one dir.
fn merge(before: &str, current: &[&str], keep: &mut String, append: &mut String) -> Result<usize> {
    let mut pending: HashSet<_> = current.iter().copied().collect();
    ensure!(pending.len() == current.len(), "duplicate listing");
    let mut removed = 0;
    for line in before.lines() {
        if pending.remove(line) {
            writeln!(keep, "{line}")?;
        } else {
            removed += 1;
        }
    }
    for &line in current {
        if pending.contains(line) {
            writeln!(append, "{line}")?;
        }
    }
    Ok(removed)
}

fn refresh(share: &Share, old: &Old, mode: Mode) -> Result<Output> {
    let start = Instant::now();
    let mut out = Output::default();
    let pool = (mode != Mode::Serial)
        .then(|| rayon::ThreadPoolBuilder::new().num_threads(8).build())
        .transpose()?;
    let grouped = matches!(mode, Mode::Reuse | Mode::Delta);
    let delta = mode == Mode::Delta;
    let mut stamps = Vec::new();
    let mut entries = Vec::new();
    let mut append = String::new();
    let mut keep = String::new();
    let mut ranges = Vec::new();
    // Root enumeration is common to all modes. The timed fixture has stable
    // top-level directory names. Moves and changing topology use the disk test.
    share.wait(share.dirs.div_ceil(256));
    out.peak = waves(
        pool.as_ref(),
        share.dirs,
        |d| {
            let stamp = if delta { share.stamp(d, false)? } else { 0 };
            let listing = if delta && stamp == 0 {
                None
            } else {
                Some(share.list(d)?)
            };
            Ok((stamp, listing))
        },
        |d, (stamp, listing)| {
            stamps.push(stamp);
            out.listed += usize::from(listing.is_some());
            if !grouped {
                entries.extend(listing.unwrap().lines().map(str::to_owned));
                return Ok(());
            }
            let before = &old.text[old.blocks[d].0.clone()];
            let pos = keep.len();
            if let Some(now) = listing.filter(|s| s != before) {
                out.removed += merge(
                    before,
                    &now.lines().collect::<Vec<_>>(),
                    &mut keep,
                    &mut append,
                )?;
            } else {
                keep.push_str(before);
            }
            ranges.push(pos..keep.len());
            Ok(())
        },
    )?;
    if delta {
        waves(
            pool.as_ref(),
            share.dirs,
            |d| {
                ensure!(
                    share.stamp(d, true)? == stamps[d],
                    "version changed during scan"
                );
                Ok(())
            },
            |_, ()| Ok(()),
        )?;
    }
    if !grouped {
        let current: Vec<_> = entries.iter().map(String::as_str).collect();
        out.removed = merge(&old.text, &current, &mut keep, &mut append)?;
    }
    out.added = append.lines().count();
    out.scan_ms = start.elapsed().as_secs_f64() * 1000.;
    if out.added + out.removed > 0 {
        let mut tail = 0;
        for (d, r) in ranges.into_iter().enumerate() {
            tail = r.end;
            if keep[r.clone()] == old.text[old.blocks[d].0.clone()] {
                out.frames.push(old.blocks[d].1.clone());
                out.reused += 1;
            } else if !r.is_empty() {
                out.frames.push(Arc::new(encode_frame(&keep[r])?));
            }
        }
        keep.push_str(&append);
        frames::rebuild(&keep[tail..], &mut out.frames)?;
    }
    out.text = keep;
    Ok(out)
}

const MODES: [Mode; 4] = [Mode::Serial, Mode::Parallel, Mode::Reuse, Mode::Delta];

fn check(share: &Share, out: &Output) -> Result<()> {
    check_rows(share, &out.text, out.removed, out.added)?;
    verify(out)
}

fn check_rows(share: &Share, text: &str, removed: usize, added: usize) -> Result<()> {
    // Generate the expected ordering directly, without the scanner, stamps or merge.
    let mut lines = text.lines();
    for d in 0..share.dirs {
        let prefix = format!("部門_{d:05}");
        ensure!(lines.next() == Some(prefix.as_str()));
        for i in usize::from(share.changed(d))..share.files {
            ensure!(lines.next() == Some(format!("{prefix}{SEP}資料_{i:05}.xlsx").as_str()));
        }
    }
    let mut edits = 0;
    for d in 0..share.dirs {
        if share.changed(d) {
            edits += 1;
            ensure!(lines.next() == Some(format!("部門_{d:05}{SEP}改訂_00000.xlsx").as_str()));
        }
    }
    ensure!(lines.next().is_none() && (removed, added) == (edits, edits));
    Ok(())
}

#[test]
fn stable_and_changed_shares() -> Result<()> {
    let mut share = Share::new(100, 12, 0);
    let old = snapshot(&share)?;
    for percent in [0, 1, 100] {
        share.percent = percent;
        for mode in MODES {
            let out = refresh(&share, &old, mode)?;
            check(&share, &out)?;
            assert_eq!(out.listed, if mode == Mode::Delta { percent } else { 100 });
            assert!(out.peak <= 8);
        }
    }
    assert_eq!(
        adjust(8, Duration::from_millis(20), Duration::from_millis(5)),
        4
    );
    Ok(())
}

fn timed(share: &Share, old: &Old, mode: Mode) -> Result<()> {
    let now = Instant::now();
    let out = refresh(share, old, mode)?;
    let total = now.elapsed().as_secs_f64() * 1000.;
    check(share, &out)?;
    println!(
        "SIM,{},{},{},{},{mode:?},{},{},{},{},{},{},{:.3},{total:.3}",
        share.dirs,
        share.files,
        share.latency.as_millis(),
        share.percent,
        out.listed,
        out.peak,
        out.reused,
        out.frames.len(),
        out.text.len(),
        out.frames.iter().map(|f| f.data.len()).sum::<usize>(),
        out.scan_ms
    );
    Ok(())
}

#[test]
#[ignore = "release, synthetic latency and full output verification"]
fn perf_server_matrix() -> Result<()> {
    for (dirs, files, ms, percent) in CASES {
        let mut share = Share::new(dirs, files, ms);
        share.percent = percent;
        let old = snapshot(&share)?;
        for rep in 0..3 {
            for i in 0..4 {
                timed(&share, &old, MODES[(rep + i) % 4])?;
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "one release process per capacity and mode for peak RSS"]
fn perf_server_capacity() -> Result<()> {
    let dirs = match std::env::var("PROBE_MILLIONS").as_deref() {
        Ok("3") => 3000,
        _ => 1000,
    };
    let mode = MODES
        .into_iter()
        .find(|m| format!("{m:?}") == std::env::var("PROBE_MODE").unwrap_or_default())
        .expect("specify PROBE_MODE");
    let mut share = Share::new(dirs, 999, 1);
    share.percent = 1;
    let old = snapshot(&share)?;
    timed(&share, &old, mode)
}
pub(in crate::indexer) mod disk;

#[test]
fn cancelled_wave_is_drained_before_return() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build()?;
    let done = AtomicUsize::new(0);
    let mut accepted = 0;
    let result = waves(
        Some(&pool),
        100,
        |_| {
            done.fetch_add(1, SeqCst);
            Ok(())
        },
        |_, ()| {
            accepted += 1;
            anyhow::bail!("cancelled")
        },
    );
    assert_eq!(result.unwrap_err().to_string(), "cancelled");
    assert_eq!(done.load(SeqCst), 2);
    assert_eq!(accepted, 1);
    Ok(())
}

#[test]
fn move_into_already_scanned_directory_is_not_a_snapshot() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build()?;
    for workers in [None, Some(&pool)] {
        let location = AtomicUsize::new(3);
        let mut found = Vec::new();
        waves(
            workers,
            4,
            |i| Ok(location.load(SeqCst) == i),
            |i, present| {
                if present {
                    found.push(i);
                }
                if i == 1 {
                    location.store(0, SeqCst);
                }
                Ok(())
            },
        )?;
        assert!(found.is_empty());
        waves(
            workers,
            4,
            |i| Ok(location.load(SeqCst) == i),
            |i, present| {
                if present {
                    found.push(i);
                }
                Ok(())
            },
        )?;
        assert_eq!(found, vec![0]);
    }
    Ok(())
}

#[test]
fn shuffled_listing_keeps_prior_order_and_rejects_duplicates() -> Result<()> {
    let (mut kept, mut new) = (String::new(), String::new());
    let removed = merge("a\nb\nc\n", &["x", "c", "a", "y"], &mut kept, &mut new)?;
    assert_eq!(
        (removed, kept.as_str(), new.as_str()),
        (1, "a\nc\n", "x\ny\n")
    );
    assert!(merge("", &["a", "a"], &mut kept, &mut new).is_err());
    Ok(())
}

const CASES: [(usize, usize, u64, usize); 8] = [
    (100, 999, 1, 1),
    (100, 999, 5, 1),
    (100, 999, 10, 1),
    (100, 999, 30, 1),
    (100, 999, 5, 0),
    (100, 999, 5, 100),
    (100, 99, 5, 1),
    (1000, 999, 1, 1),
];

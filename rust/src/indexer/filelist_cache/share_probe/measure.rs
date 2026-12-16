//! Release-only measurements. Only the query and paths below are timed.
//! A separate full scan of the fixture supplies the oracle for every run.
use super::*;
use crate::{
    entry::Entry,
    indexer::tests::TempDir,
    search::{rank_search_results_uncached, SearchResultSet},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Query {
    Selective,
    Fuzzy,
    Dense,
    Regex,
    Full,
}

impl Query {
    fn text(self) -> &'static str {
        match self {
            Self::Selective | Self::Full => "改訂",
            Self::Fuzzy => "1732x",
            Self::Dense => "資料",
            Self::Regex => r"改訂_00[0-9]+\.xlsx$",
        }
    }

    fn projection(self) -> Option<&'static str> {
        (!matches!(self, Self::Full | Self::Regex)).then(|| self.text())
    }

    fn rank(self, entries: &Arc<Vec<Entry>>, root: &Path) -> SearchResultSet {
        let (result, error) = rank_search_results_uncached(
            entries,
            self.text(),
            root,
            100,
            self == Self::Regex,
            true,
            true,
            Default::default(),
            Default::default(),
        );
        assert_eq!(error, None);
        result
    }
}

// A single outstanding 1 MiB page. Pay for it on first use, regardless of
// whether the consumer reads 64 KiB chunks or the production 1 MiB buffer.
#[derive(Default, Clone, Copy)]
struct Link {
    mbps: usize,
    ms: u64,
    warm_rewind: bool,
}

impl Link {
    fn attach(self, file: &mut Source<'_>) {
        let len = file.before.len;
        let mut charged = 0;
        let mut budget = Duration::ZERO;
        let mut waited = Duration::ZERO;
        if self.mbps != 0 {
            file.on_read = Some(Box::new(move |bytes| {
                while charged < bytes && !(self.warm_rewind && charged >= len) {
                    let page = (len - charged % len).min(1024 * 1024);
                    budget += Duration::from_millis(self.ms)
                        + Duration::from_secs_f64(
                            (page * 8) as f64 / (self.mbps * 1_000_000) as f64,
                        );
                    // Compensate scheduler oversleep without deducting CPU work.
                    if waited < budget {
                        let start = Instant::now();
                        std::thread::sleep(budget - waited);
                        waited += start.elapsed();
                    }
                    charged += page;
                }
                Ok(())
            }));
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Input {
    Original,
    Edited,
    Deep,
}

fn measure(
    dirs: usize,
    queries: &[Query],
    modes: &[Mode],
    links: &[Link],
    repeats: usize,
    input: Input,
) -> Result<()> {
    let temp = TempDir::new("share-perf");
    let root = temp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let edited = input == Input::Edited;
    let mut source = if input == Input::Deep {
        let sep = std::path::MAIN_SEPARATOR;
        fixture_with_prefix(
            dirs,
            &format!("共同プロジェクト{sep}開発部門{sep}設計資料{sep}会議記録{sep}"),
        )
    } else {
        fixture(dirs)
    };
    let size = source.len();
    fs::write(&list, &source)?;
    with_test_dir(&root.join("private"), || {
        NO_VERSION.set(true);
        let now = Instant::now();
        seed(&list, source.as_bytes())?;
        let build_ms = now.elapsed().as_secs_f64() * 1000.;
        let cache_len = location(&list).unwrap().metadata()?.len();
        println!("SEED,{dirs},{size},{cache_len},{build_ms:.3}");
        if edited {
            let before = Observation::of(&fs::File::open(&list)?)?;
            source = source.replacen("資料_00623", "改訂_00623", 1);
            fs::write(&list, &source)?;
            fs::File::options()
                .write(true)
                .open(&list)?
                .set_modified(before.modified)?;
            assert_eq!(before, Observation::of(&fs::File::open(&list)?)?);
        }
        let proof = Some(Sha256::digest(source.as_bytes()).into());
        let all = Arc::new(
            source
                .lines()
                .skip(3)
                .map(|p| Entry::unknown(root.join(p)))
                .collect::<Vec<_>>(),
        );
        assert_eq!(all.len(), dirs * 1000);
        let expected: Vec<_> = queries.iter().map(|q| q.rank(&all, &root)).collect();
        drop(all);
        drop(source);
        for (&q, reference) in queries.iter().zip(&expected) {
            assert!(reference.total_match_count > 0);
            if edited {
                assert_eq!(reference.total_match_count, dirs / 100 + 1);
            }
            for &link in links {
                for rep in 0..=repeats {
                    if rep == 0 && link.mbps != 0 {
                        continue;
                    }
                    for i in 0..modes.len() {
                        let mode = modes[(i + rep) % modes.len()];
                        let start = Instant::now();
                        let mut file = Source::open(&list)?;
                        file.proof = [proof; 2];
                        link.attach(&mut file);
                        let output = probe(&mut file, mode, q.projection(), &|| false)?;
                        let entries = Arc::new(
                            output
                                .paths
                                .into_iter()
                                .map(Entry::from)
                                .collect::<Vec<_>>(),
                        );
                        let load_ms = start.elapsed().as_secs_f64() * 1000.;
                        let result = q.rank(&entries, &root);
                        let total_ms = start.elapsed().as_secs_f64() * 1000.;
                        let expected_bytes = match mode {
                            Mode::Text => 2 * size,
                            Mode::Streaming | Mode::StreamingOverlap if edited => 2 * size,
                            Mode::Proof if !edited => 0,
                            _ => size,
                        };
                        assert_eq!(file.bytes, expected_bytes);
                        assert_eq!(
                            output.reused,
                            !edited && !matches!(mode, Mode::Text | Mode::Buffered)
                        );
                        assert_eq!(output.total, dirs * 1000);
                        assert_eq!(result.total_match_count, reference.total_match_count);
                        assert_eq!(result.results, reference.results);
                        if rep != 0 {
                            println!("READ,{dirs},{q:?},{mode:?},{},{},{},{rep},{},{},{},{},{load_ms:.3},{total_ms:.3}",
                                link.mbps,link.ms,link.warm_rewind,file.bytes,CACHE_BYTES.get(),entries.len(),result.total_match_count);
                        }
                    }
                }
            }
        }
        Ok(())
    })
}

const MODES: &[Mode] = &[
    Mode::Text,
    Mode::Buffered,
    Mode::Serial,
    Mode::Streaming,
    Mode::Overlap,
    Mode::StreamingOverlap,
    Mode::Directory,
    Mode::Proof,
];

#[test]
#[ignore = "release only, synthetic managed lists up to 3M rows"]
fn perf_share_probe_local() -> Result<()> {
    for dirs in [100, 1000, 3000] {
        let queries = if dirs == 3000 {
            &[Query::Selective, Query::Full][..]
        } else {
            &[
                Query::Selective,
                Query::Full,
                Query::Fuzzy,
                Query::Dense,
                Query::Regex,
            ][..]
        };
        measure(dirs, queries, MODES, &[Link::default()], 5, Input::Original)?;
    }
    Ok(())
}

#[test]
#[ignore = "compare full and projected loads on the same simulated share"]
fn perf_share_probe_queries() -> Result<()> {
    compare_queries(&[Query::Selective, Query::Full], Input::Original)
}

#[test]
#[ignore = "same-size edit with stale header and a previously valid cache"]
fn perf_share_probe_edited() -> Result<()> {
    compare_queries(&[Query::Selective], Input::Edited)
}

#[test]
#[ignore = "long Japanese relative paths on a simulated share"]
fn perf_share_probe_deep() -> Result<()> {
    compare_queries(&[Query::Selective], Input::Deep)
}

fn compare_queries(queries: &[Query], input: Input) -> Result<()> {
    measure(
        1000,
        queries,
        &[
            Mode::Text,
            Mode::Buffered,
            Mode::Overlap,
            Mode::Streaming,
            Mode::StreamingOverlap,
            Mode::Directory,
        ],
        &[Link {
            mbps: 1000,
            ms: 5,
            warm_rewind: false,
        }],
        3,
        input,
    )
}

#[test]
#[ignore = "injected network latency and bandwidth, not a real SMB server"]
fn perf_share_probe_network() -> Result<()> {
    let mut links = Vec::new();
    for mbps in [100, 1000, 10000] {
        for ms in [1, 5, 10, 30] {
            links.push(Link {
                mbps,
                ms,
                warm_rewind: false,
            });
        }
    }
    links.push(Link {
        mbps: 1000,
        ms: 5,
        warm_rewind: true,
    });
    for dirs in [100, 1000, 3000] {
        measure(
            dirs,
            &[Query::Selective],
            &[
                Mode::Text,
                Mode::Streaming,
                Mode::StreamingOverlap,
                Mode::Directory,
            ],
            &links,
            3,
            Input::Original,
        )?;
    }
    Ok(())
}

// Keep fixture construction and the oracle out of the child process high-water
// mark. Only the external RSS/CPU meter is platform specific.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "one /usr/bin/time -l process per warm read, no injected waits"]
fn perf_share_probe_resources() -> Result<()> {
    use std::{env, process::Command};
    if let Some(path) = env::var_os("PROBE_INPUT") {
        let root = PathBuf::from(path);
        let list = root.join("FileList.txt");
        let mode = MODES
            .iter()
            .copied()
            .find(|m| Ok(format!("{m:?}")) == env::var("PROBE_MODE"))
            .unwrap();
        let query = if env::var_os("PROBE_FULL").is_some() {
            Query::Full
        } else {
            Query::Selective
        };
        return with_test_dir(&root.join("private"), || {
            NO_VERSION.set(true);
            let mut file = Source::open(&list)?;
            let output = probe(&mut file, mode, query.projection(), &|| false)?;
            assert_eq!(output.reused, !matches!(mode, Mode::Text | Mode::Buffered));
            let entries = Arc::new(output.paths.into_iter().map(Entry::from).collect());
            let result = query.rank(&entries, &root);
            assert_eq!(result.total_match_count, output.total / 100000);
            println!(
                "RESOURCE,{},{mode:?},{query:?},{}",
                output.total, file.bytes
            );
            Ok(())
        });
    }
    for dirs in [1000, 3000] {
        let tmp = TempDir::new("share-usage");
        let root = tmp.path().canonicalize()?;
        let list = root.join("FileList.txt");
        let source = fixture(dirs);
        fs::write(&list, &source)?;
        with_test_dir(&root.join("private"), || {
            NO_VERSION.set(true);
            seed(&list, source.as_bytes())
        })?;
        drop(source);
        for &mode in MODES.iter().filter(|&&m| m != Mode::Proof) {
            for full in [false, true] {
                let mut cmd = Command::new("/usr/bin/time");
                cmd.arg("-l")
                    .arg(env::current_exe()?)
                    .args(["perf_share_probe_resources", "--ignored", "--nocapture"])
                    .env("PROBE_INPUT", &root)
                    .env("PROBE_MODE", format!("{mode:?}"))
                    .env_remove("PROBE_FULL");
                if full {
                    cmd.env("PROBE_FULL", "1");
                }
                ensure!(cmd.status()?.success(), "resource child failed");
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "release, compare publication with the prior generation-only gate"]
fn perf_share_probe_publication() -> Result<()> {
    for dirs in [100, 1000, 3000] {
        let tmp = TempDir::new("share-publish");
        let root = tmp.path().canonicalize()?;
        let list = root.join("FileList.txt");
        let source = fixture(dirs);
        let text = source.as_bytes();
        fs::write(&list, text)?;
        with_test_dir(&root.join("private"), || {
            NO_VERSION.set(true);
            for i in 0..=5 {
                let now = Instant::now();
                assert!(!can_publish(&list, text.len()));
                let old = now.elapsed().as_secs_f64() * 1000.;
                let now = Instant::now();
                publish(&list, text, &|| false).unwrap();
                let new = now.elapsed().as_secs_f64() * 1000.;
                assert!(location(&list).unwrap().is_file());
                if i > 0 {
                    println!("PUBLISH,{dirs},{old:.4},{new:.4}");
                }
            }
        });
    }
    Ok(())
}

// External validity check for the metered text control: exercise the product
// batch dispatcher as well, including discovery-path canonicalization.
#[test]
#[ignore = "release, compare the metered control with the production reader"]
fn perf_share_probe_product() -> Result<()> {
    use crate::indexer::{build_from_discovery, WalkOptions};
    for dirs in [100, 1000, 3000] {
        let tmp = TempDir::new("share-control");
        let root = tmp.path().canonicalize()?;
        let list = root.join("FileList.txt");
        let source = fixture(dirs);
        let size = source.len();
        fs::write(&list, source)?;
        with_test_dir(&root.join("private"), || -> Result<()> {
            NO_VERSION.set(true);
            let q = Query::Selective;
            for rep in 0..4 {
                let mut pair = Vec::new();
                for product in [rep % 2 == 0, rep % 2 != 0] {
                    let start = Instant::now();
                    let (entries, count) = if product {
                        let (index, n) = build_from_discovery(
                            &root,
                            true,
                            Some(list.clone()),
                            (true, true),
                            WalkOptions::default(),
                            q.projection(),
                            || false,
                        )?;
                        (index.entries, n)
                    } else {
                        let mut source = Source::open(&list)?;
                        let out = probe(&mut source, Mode::Text, q.projection(), &|| false)?;
                        assert_eq!(source.bytes, size * 2);
                        (out.paths.into_iter().map(Entry::from).collect(), out.total)
                    };
                    let entries = Arc::new(entries);
                    let hits = q.rank(&entries, &root);
                    let elapsed = start.elapsed().as_secs_f64() * 1000.;
                    assert_eq!(count, dirs * 1000);
                    assert_eq!(hits.total_match_count, dirs / 100);
                    pair.push(hits);
                    if rep != 0 {
                        println!("CONTROL,{dirs},{product},{rep},{elapsed:.3}");
                    }
                }
                assert_eq!(pair[0], pair[1]);
            }
            Ok(())
        })?;
    }
    Ok(())
}

// Charge the same page waits as the trial, using byte counts at production
// cancellation points. No sleeps or extra I/O in non-test builds.
#[test]
#[ignore = "release, actual cache dispatcher versus metered text on a simulated share"]
fn perf_share_verified_search() -> Result<()> {
    use crate::indexer::{build_from_discovery, WalkOptions};
    let link = Link {
        mbps: 1000,
        ms: 5,
        warm_rewind: false,
    };
    for dirs in [100, 1000, 3000] {
        let tmp = TempDir::new("share-verified");
        let root = tmp.path().canonicalize()?;
        let list = root.join("FileList.txt");
        let source = fixture(dirs);
        let size = source.len();
        fs::write(&list, &source)?;
        with_test_dir(&root.join("private"), || -> Result<()> {
            NO_VERSION.set(true);
            publish(&list, source.as_bytes(), &|| false).unwrap();
            for (q, edited) in [
                (Query::Selective, false),
                (Query::Full, false),
                (Query::Selective, true),
            ] {
                if dirs != 1000 && (edited || q == Query::Full) {
                    continue;
                }
                if edited {
                    let modified = list.metadata()?.modified()?;
                    fs::write(&list, source.replacen("資料_00623", "改訂_00623", 1))?;
                    fs::File::options()
                        .write(true)
                        .open(&list)?
                        .set_modified(modified)?;
                }
                for rep in 1..=3 {
                    let mut pair = Vec::new();
                    for product in [rep % 2 == 0, rep % 2 != 0] {
                        let mut meter = Source::open(&list)?;
                        link.attach(&mut meter);
                        SCANNED_BYTES.set(0);
                        SOURCE_READS.set(0);
                        CACHE_BYTES.set(0);
                        let start = Instant::now();
                        let (entries, count, bytes) = if product {
                            let charge = std::cell::RefCell::new(meter.on_read.take().unwrap());
                            let (index, n) = build_from_discovery(
                                &root,
                                true,
                                Some(list.clone()),
                                (true, true),
                                WalkOptions::default(),
                                q.projection(),
                                || {
                                    charge.borrow_mut()(SCANNED_BYTES.get()).unwrap();
                                    false
                                },
                            )?;
                            assert_eq!(SOURCE_READS.get(), if edited { 2 } else { 1 });
                            (index.entries, n, SCANNED_BYTES.get())
                        } else {
                            let out = probe(&mut meter, Mode::Text, q.projection(), &|| false)?;
                            (
                                out.paths.into_iter().map(Entry::from).collect(),
                                out.total,
                                meter.bytes,
                            )
                        };
                        let entries = Arc::new(entries);
                        let hits = q.rank(&entries, &root);
                        let elapsed = start.elapsed().as_secs_f64() * 1000.;
                        assert_eq!(count, dirs * 1000);
                        assert_eq!(bytes, if product && !edited { size } else { size * 2 });
                        assert_eq!(hits.total_match_count, dirs / 100 + usize::from(edited));
                        assert_eq!(hits.evaluated_candidate_count, entries.len());
                        if product && !edited && q == Query::Selective {
                            assert!(entries.len() < count);
                        } else {
                            assert_eq!(entries.len(), count);
                        }
                        pair.push(hits.results);
                        println!("VERIFIED,{dirs},{q:?},{edited},{product},{rep},{bytes},{},{},{elapsed:.3}",CACHE_BYTES.get(), entries.len());
                    }
                    assert_eq!(pair[0], pair[1]);
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}

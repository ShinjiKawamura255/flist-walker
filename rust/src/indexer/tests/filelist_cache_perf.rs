//! Production batch reader, including source version checks and final ranking.
//! All correctness checks and fixture construction are outside the timed search.
use super::*;
use crate::indexer::filelist_cache as cache;
use crate::search::rank_search_results_uncached;
use std::sync::Arc;

#[path = "../../../examples/filelist_next_probe/fixture.rs"]
mod fixture;

#[test]
#[ignore = "local release measurement with a reliable filesystem version"]
fn perf_filelist_cache_ranked_100k() {
    for varied in [false, true] {
        let tmp = TempDir::new("ranked-cache");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.txt");
        let rows = fixture::rows(varied);
        let source = rows.join("\n") + "\n";
        fs::write(&list, &source).unwrap();
        let label = if varied { "varied" } else { "regular" };
        cache::with_test_dir(&root.join("cache"), || {
            for rep in 0..=5 {
                let now = Instant::now();
                cache::publish(&list, source.as_bytes(), &|| false).unwrap();
                let ms = now.elapsed().as_secs_f64() * 1000.;
                if rep != 0 {
                    println!(
                        "BUILD,{label},{},{ms:.4}",
                        cache::location(&list).unwrap().metadata().unwrap().len()
                    );
                }
            }
            let full = Arc::new(rows.iter().map(|p| Entry::unknown(root.join(p))).collect());
            let rank = |entries: &Arc<Vec<Entry>>, q| {
                let (hit, err) = rank_search_results_uncached(
                    entries,
                    q,
                    &root,
                    100,
                    false,
                    true,
                    true,
                    Default::default(),
                    Default::default(),
                );
                assert_eq!(err, None);
                hit
            };
            for q in fixture::QUERIES {
                let reference = rank(&full, q);
                for rep in 0..=10 {
                    cache::SOURCE_READS.set(0);
                    cache::CACHE_BYTES.set(0);
                    let now = Instant::now();
                    let (index, total) = build_from_discovery(
                        &root,
                        true,
                        Some(list.clone()),
                        (true, true),
                        WalkOptions::default(),
                        Some(q),
                        || false,
                    )
                    .unwrap();
                    let entries = Arc::new(index.entries);
                    let loaded = now.elapsed().as_secs_f64() * 1000.;
                    let got = rank(&entries, q);
                    let ms = now.elapsed().as_secs_f64() * 1000.;
                    assert_eq!(cache::SOURCE_READS.get(), 0);
                    assert_eq!(total, full.len());
                    assert_eq!(got.total_match_count, reference.total_match_count);
                    assert_eq!(got.results.len(), reference.results.len());
                    for ((p, s), (r, t)) in got.results.iter().zip(&reference.results) {
                        assert_eq!(p.as_os_str(), r.as_os_str());
                        assert_eq!(s.to_bits(), t.to_bits());
                    }
                    if rep == 0 {
                        println!("READ,{label},{q},{}", cache::CACHE_BYTES.get());
                    } else {
                        println!(
                            "SEARCH,{label},{q},{},{},{loaded:.4},{ms:.4}",
                            entries.len(),
                            got.total_match_count
                        );
                    }
                }
            }
        });
    }
}

/// Full FileList read through the production parser, including source checks
/// and path construction. Exclude publication, fixture setup and result drop.
#[test]
#[ignore = "release comparison on a local filesystem with a change generation"]
fn perf_filelist_cache_load_100k() {
    use std::hash::{DefaultHasher, Hasher};
    for (name, rows) in [
        ("regular", fixture::rows(false)),
        ("varied", fixture::rows(true)),
        (
            "hex",
            (0..100_000u64)
                .map(|i| {
                    let mut h = DefaultHasher::new();
                    h.write_u64(i);
                    format!("{:016x}", h.finish())
                })
                .collect(),
        ),
    ] {
        let tmp = TempDir::new("load-100k");
        let root = tmp.path().canonicalize().unwrap();
        let list = root.join("FileList.txt");
        let source = rows.join("\n") + "\n";
        fs::write(&list, &source).unwrap();
        let expected = rows.iter().map(|s| root.join(s)).collect::<Vec<_>>();
        for digest in [false, true] {
            cache::with_test_dir(
                &root.join(if digest { "digest" } else { "generation" }),
                || {
                    cache::NO_VERSION.set(digest);
                    let saved = cache::publish(&list, source.as_bytes(), &|| false).is_some();
                    assert!(saved || name == "hex");
                    let size = cache::location(&list)
                        .unwrap()
                        .metadata()
                        .map_or(0, |m| m.len());
                    let mut times = Vec::new();
                    for rep in 0..23 {
                        cache::CACHE_BYTES.set(0);
                        cache::SOURCE_READS.set(0);
                        let start = Instant::now();
                        let got = parse_filelist(&list, &root, true, true).unwrap();
                        let elapsed = start.elapsed().as_secs_f64() * 1000.;
                        assert_eq!(got, expected);
                        assert_eq!(cache::CACHE_BYTES.get() > 0, saved);
                        if saved {
                            assert_eq!(cache::SOURCE_READS.get(), usize::from(digest));
                        }
                        if rep >= 2 {
                            times.push(elapsed);
                        }
                    }
                    times.sort_by(f64::total_cmp);
                    println!(
                        "LOAD,{name},{digest},{},{size},{},{:.3},{:.3}",
                        source.len(),
                        cache::CACHE_BYTES.get(),
                        times[10],
                        times[19]
                    );
                },
            );
        }
    }
}

#[test]
#[ignore = "release RSS measurement, one process per fixture size"]
fn perf_filelist_creation_peak() {
    let n = std::env::var("FLIST_BENCH_ROWS")
        .unwrap_or_else(|_| "100000".into())
        .parse::<usize>()
        .unwrap();
    let tmp = TempDir::new("create-peak");
    let root = tmp.path().canonicalize().unwrap();
    let entries: Vec<_> = (0..n)
        .map(|i| {
            root.join(format!(
                "projects/sample_{:05}/src/module_{i:08}_example.rs",
                i / 100
            ))
        })
        .collect();
    cache::with_test_dir(&root.join("private"), || {
        let started = Instant::now();
        let plan = plan_filelist_write(&root, &entries, FileListWriteOptions::default()).unwrap();
        let (report, skip) = execute_filelist_write_plan_with_cache(&plan, &|| false);
        assert_eq!(report.status, FileListWriteStatus::Completed);
        assert_eq!(skip, None);
        eprintln!(
            "creation rows={n} elapsed={:?} bytes={}",
            started.elapsed(),
            fs::metadata(root.join("FileList.txt")).unwrap().len()
        );
        assert_eq!(plan.created_entries, n);
    });
}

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

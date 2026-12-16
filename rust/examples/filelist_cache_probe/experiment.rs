use super::cache::{self, Mode};
use anyhow::{ensure, Result};
use flist_walker::{
    entry::Entry,
    indexer::build_index_with_metadata,
    search::{rank_search_results_uncached, SearchResultSet},
};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir()
            .canonicalize()?
            .join(format!("flist-probe-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        for file in ["FileList.txt", "Dict", "Bitmap", "Adaptive"] {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn synthetic(n: usize) -> String {
    let mut out = String::new();
    for i in 0..n {
        let directory = ["assets", "src", "build", "資料"][(i / 1000) % 4];
        let id = (i as u64).wrapping_mul(0x9e3779b97f4a7c15);
        let name = if i % 10000 == 0 {
            "xyz"
        } else {
            ["image", "config", "report", "test", "render"][i % 5]
        };
        let ext = ["png", "rs", "json", "pdf", "txt", "log", "jpg"][i % 7];
        writeln!(
            out,
            "project/{:04}/{directory}/{name}_{id:016x}.{ext}",
            i / 1000
        )
        .unwrap();
    }
    out
}

// A list of names only. Never index a real directory or read referenced files.
fn from_names(path: &Path) -> Result<String> {
    let input = fs::read_to_string(path)?;
    let mut out = String::new();
    for s in input.split_terminator('\0') {
        if s.contains(['\n', '\r'])
            || s.rsplit('/')
                .next()
                .unwrap()
                .eq_ignore_ascii_case("FileList.txt")
        {
            continue;
        }
        ensure!(
            s.len() <= 4096
                && !s.contains('\\')
                && !s.starts_with(['#', '\'', '"', '\u{feff}'])
                && s.trim() == s
                && s.split('/').all(|c| !matches!(c, "" | "." | "..")),
            "expected plain relative paths"
        );
        writeln!(out, "{s}")?;
    }
    ensure!(!out.is_empty(), "empty fixture");
    Ok(out)
}

fn baseline(root: &Path) -> Result<Vec<Entry>> {
    Ok(build_index_with_metadata(root, true, true, true)?.entries)
}

struct Cache {
    path: PathBuf,
    digest: [u8; 32],
}
impl Cache {
    fn create(root: &Path, mode: Mode) -> Result<Self> {
        let start = Instant::now();
        let entries = baseline(root)?;
        let source = fs::read(root.join("FileList.txt"))?;
        let image = cache::build(root, &entries, mode, &source);
        let path = root.join(format!("{mode:?}"));
        let digest = Sha256::digest(&image.bytes).into();
        fs::write(&path, &image.bytes)?;
        println!(
            "build {mode:?} rows={} bytes={} front={} path_layers={:?} ms={:.2}",
            entries.len(),
            image.bytes.len(),
            image.front_blocks,
            image.layers,
            ms(start)
        );
        Ok(Self { path, digest })
    }
    fn read(&self, root: &Path, q: &str) -> Result<Vec<Entry>> {
        let source = fs::read(root.join("FileList.txt"))?;
        let bytes = fs::read(&self.path)?;
        cache::load(root, &source, &bytes, &self.digest, q)
            .ok_or_else(|| anyhow::anyhow!("rejected cache"))
    }
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn rank(root: &Path, entries: &Arc<Vec<Entry>>, q: &str) -> SearchResultSet {
    let (results, error) = rank_search_results_uncached(
        entries,
        q,
        root,
        100,
        false,
        true,
        true,
        Default::default(),
        Default::default(),
    );
    assert_eq!(error, None);
    results
}

fn check(reference: &SearchResultSet, got: &SearchResultSet) {
    assert_eq!(reference.total_match_count, got.total_match_count);
    assert_eq!(reference.results.len(), got.results.len());
    for ((p, s), (path, score)) in reference.results.iter().zip(&got.results) {
        assert_eq!(p.as_os_str(), path.as_os_str());
        assert_eq!(s.to_bits(), score.to_bits());
    }
}

fn measure(root: &Path, caches: &[Cache], q: &str) -> Result<()> {
    let mut oracle = None;
    // One warm-up followed by two complete rotations of the four methods.
    for rep in 0..=8 {
        for j in 0..4 {
            let mode = (rep + j) % 4;
            let start = Instant::now();
            let entries = Arc::new(if mode == 0 {
                baseline(root)?
            } else {
                caches[mode - 1].read(root, q)?
            });
            let loaded = ms(start);
            let result = rank(root, &entries, q);
            let elapsed = ms(start);
            if rep > 0 {
                println!(
                    "{q},{rep},{mode},{},{},{loaded:.3},{elapsed:.3}",
                    entries.len(),
                    result.total_match_count
                );
            }
            if let Some(reference) = &oracle {
                check(reference, &result)
            } else {
                oracle = Some(result)
            }
        }
    }
    Ok(())
}

pub fn run() -> Result<()> {
    let scratch = Scratch::new()?;
    let root = &scratch.0;
    let input = std::env::args_os().nth(1);
    let (text, queries) = match input {
        Some(p) => (from_names(Path::new(&p))?, ["xyz", "png", "flw", "rust"]),
        None => (synthetic(1_000_000), ["xyz", "png", "project", "資料"]),
    };
    println!("text bytes={}", text.len());
    fs::write(root.join("FileList.txt"), text)?;
    let caches = [Mode::Dict, Mode::Bitmap, Mode::Adaptive]
        .into_iter()
        .map(|m| Cache::create(root, m))
        .collect::<Result<Vec<_>>>()?;
    println!("query,rep,mode,candidates,matches,load_ms,total_ms");
    for q in queries {
        measure(root, &caches, q)?;
    }
    println!("verified");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_round_trip_and_rank_match_across_blocks() -> Result<()> {
        let scratch = Scratch::new()?;
        let root = &scratch.0;
        let mut source = String::from("\u{feff}# comment\r\n資料/報告.txt\r\n資料/報告.txt\n");
        source.push_str(&synthetic(8201));
        source.push_str("last/XYZ.txt\n");
        let path = root.join("FileList.txt");
        fs::write(&path, &source)?;
        let entries = Arc::new(baseline(root)?);
        assert_eq!(entries.len(), 8203);
        for mode in [Mode::Dict, Mode::Bitmap, Mode::Adaptive] {
            let cache = Cache::create(root, mode)?;
            assert_eq!(cache.read(root, "")?, *entries);
            for q in [
                "",
                "xYz",
                "aaa",
                "zzzzzzz",
                "資料",
                "'image",
                "proj !txt",
                "a|b",
                "rs$",
            ] {
                let candidates = Arc::new(cache.read(root, q)?);
                check(&rank(root, &entries, q), &rank(root, &candidates, q));
            }
            fs::write(&path, source.replace("last/", "past/"))?;
            assert!(cache.read(root, "xyz").is_err());
            fs::write(&path, &source)?;
            fs::write(&cache.path, b"truncated")?;
            assert!(cache.read(root, "xyz").is_err());
        }
        Ok(())
    }
}

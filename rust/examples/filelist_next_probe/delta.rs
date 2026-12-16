//! Directory-level reuse on isolated Unix fixtures. This is a cost model.
//! Matching metadata cannot prove that a remote listing is still current.
use anyhow::{ensure, Result};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn stamp(path: &Path) -> Result<Stamp> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_dir(), "expected a directory");
    Ok(Stamp {
        dev: m.dev(),
        inode: m.ino(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

type Children = Vec<(OsString, bool)>;
struct Directory {
    version: Stamp,
    children: Arc<Children>,
}

#[derive(Default)]
struct Snapshot {
    dirs: HashMap<PathBuf, Directory>,
    rows: Vec<PathBuf>,
    opened: usize,
}

impl Snapshot {
    fn list(&self) -> Vec<&PathBuf> {
        let mut rows: Vec<_> = self.rows.iter().collect();
        rows.sort_unstable();
        rows
    }
}

fn read(dir: &Path) -> Result<Children> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        ensure!(ty.is_file() || ty.is_dir(), "unsupported entry");
        let name = entry.file_name();
        ensure!(
            !name.eq_ignore_ascii_case("FileList.txt"),
            "unexpected nested list"
        );
        out.push((name, ty.is_dir()));
    }
    Ok(out)
}

fn scan(root: &Path, previous: Option<&Snapshot>) -> Result<Snapshot> {
    visit(root, previous, true)
}

// Compare listing + materializing every path. The stateless baseline has
// neither a directory stamp check nor a snapshot map to construct.
fn visit(root: &Path, previous: Option<&Snapshot>, track: bool) -> Result<Snapshot> {
    let mut next = Snapshot::default();
    let mut queue = vec![root.to_path_buf()];
    while let Some(dir) = queue.pop() {
        let version = track.then(|| stamp(&dir)).transpose()?;
        let reuse = previous
            .and_then(|p| p.dirs.get(&dir))
            .filter(|old| Some(old.version) == version);
        let children = if let Some(old) = reuse {
            Arc::clone(&old.children)
        } else {
            next.opened += 1;
            Arc::new(read(&dir)?)
        };
        for (name, is_dir) in children.iter() {
            let path = dir.join(name);
            if *is_dir {
                queue.push(path.clone());
            }
            next.rows.push(path);
        }
        if let Some(version) = version {
            next.dirs.insert(dir, Directory { version, children });
        }
    }
    // Abort if a visited directory changed while enumerating its peers.
    for (dir, info) in &next.dirs {
        ensure!(
            stamp(dir)? == info.version,
            "directory changed while scanning"
        );
    }
    Ok(next)
}

fn measure(root: &Path, base: &Snapshot, dirs: usize, changed: usize) -> Result<()> {
    let reference = visit(root, None, false)?;
    let full = reference.list();
    let modes = ["full", "delta"];
    for rep in 0..=8 {
        for i in 0..2 {
            let mode = modes[(rep + i) % 2];
            let start = Instant::now();
            let current = if mode == "full" {
                visit(root, None, false)?
            } else {
                scan(root, Some(base))?
            };
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            let opened = current.opened;
            ensure!(current.list() == full, "inconsistent listing");
            if rep != 0 {
                println!("scan,{dirs},{changed},{mode},{opened},{elapsed:.3}");
            }
        }
    }
    Ok(())
}

pub fn run(root: &Path) -> Result<()> {
    for dirs in [200, 2000] {
        let tree = root.join(format!("tree-{dirs}"));
        fs::create_dir(&tree)?;
        for i in 0..dirs {
            let dir = tree.join(format!("部門{i:04}"));
            fs::create_dir(&dir)?;
            for j in 0..20000 / dirs {
                fs::write(dir.join(format!("item{j}.txt")), [])?;
            }
        }
        let base = scan(&tree, None)?;
        let mut last = 0;
        for changed in [0, dirs / 100, dirs] {
            for i in last..changed {
                let d = tree.join(format!("部門{i:04}"));
                fs::rename(d.join("item0.txt"), d.join("変更.txt"))?;
            }
            if changed > 0 {
                let now = stamp(&tree)?;
                println!(
                    "root_unchanged,{dirs},{changed},{}",
                    now == base.dirs[&tree].version
                );
            }
            measure(&tree, &base, dirs, changed)?;
            last = changed;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;
    use std::fs;
    // A stale directory listing paired with seemingly current attributes
    // models a lost change signal. A second stamp check alone cannot repair it.
    #[test]
    fn indistinguishable_stamps_are_not_proof_of_freshness() {
        let scratch = Scratch::new().unwrap();
        let root = &scratch.0;
        let mut base = scan(root, None).unwrap();
        fs::write(root.join("added"), []).unwrap();
        base.dirs.get_mut(root).unwrap().version = stamp(root).unwrap();
        let stale = scan(root, Some(&base)).unwrap();
        assert!(stale.rows.is_empty());
        assert_eq!(
            visit(root, None, false).unwrap().rows,
            vec![root.join("added")]
        );
    }

    // The positive test requires distinguishable versions even when several
    // fixture operations fall in one filesystem timestamp tick.
    fn mark_changed(path: &Path, tick: u64) {
        fs::File::open(path)
            .unwrap()
            .set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + tick),
            )
            .unwrap();
    }

    #[test]
    fn deep_edits_moves_and_fallbacks() {
        let scratch = Scratch::new().unwrap();
        let root = &scratch.0;
        fs::create_dir_all(root.join("a/資料")).unwrap();
        fs::create_dir(root.join("b")).unwrap();
        fs::write(root.join("b/old"), []).unwrap();
        let base = scan(root, None).unwrap();
        let no_change = scan(root, Some(&base)).unwrap();
        assert_eq!(no_change.opened, 0);
        fs::rename(root.join("b/old"), root.join("a/資料/new")).unwrap();
        mark_changed(&root.join("b"), 1);
        mark_changed(&root.join("a/資料"), 1);
        let moved = scan(root, Some(&base)).unwrap();
        assert_eq!(moved.list(), scan(root, None).unwrap().list());
        assert_eq!(moved.opened, 2);
        fs::rename(root.join("a/資料"), root.join("b/資料")).unwrap();
        fs::remove_file(root.join("b/資料/new")).unwrap();
        mark_changed(&root.join("a"), 2);
        mark_changed(&root.join("b"), 2);
        assert_eq!(
            scan(root, Some(&moved)).unwrap().list(),
            scan(root, None).unwrap().list()
        );
        let stable = scan(root, None).unwrap();
        fs::write(root.join("b/資料/追加.txt"), []).unwrap();
        mark_changed(&root.join("b/資料"), 3);
        let added = scan(root, Some(&stable)).unwrap();
        assert_eq!(added.list(), visit(root, None, false).unwrap().list());
        fs::write(root.join("b/資料/FileList.txt"), []).unwrap();
        mark_changed(&root.join("b/資料"), 4);
        assert!(scan(root, Some(&added)).is_err());
    }
}

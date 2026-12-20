//! Independent disk check against auto::scan on a private tree. No mounts
//! or permissions required. Only regular files and folders in this fixture.
use super::*;
use crate::indexer::tests::TempDir;
use std::{collections::HashMap, time::SystemTime};

type Serial = fn(&Path, &dyn Fn() -> bool) -> Result<Vec<String>>;
type Listing = Vec<(String, bool)>;
type State = HashMap<PathBuf, (SystemTime, Arc<Listing>)>;

fn stamp(path: &Path) -> Result<SystemTime> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_dir());
    Ok(m.modified()?)
}

fn read(dir: &Path, root: &Path) -> Result<Listing> {
    let mut list = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        ensure!(ty.is_file() || ty.is_dir());
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("unsupported name"))?;
        if dir == root && name.eq_ignore_ascii_case("FileList.txt") {
            continue;
        }
        list.push((name, ty.is_dir()));
    }
    Ok(list)
}

fn walk(root: &Path, previous: Option<&State>) -> Result<(Vec<String>, State)> {
    let pool = rayon::ThreadPoolBuilder::new().num_threads(8).build()?;
    let mut state = State::new();
    let mut result = Vec::new();
    let mut level = vec![PathBuf::new()];
    while !level.is_empty() {
        let mut children = Vec::new();
        waves(
            Some(&pool),
            level.len(),
            |i| {
                let dir = root.join(&level[i]);
                let version = previous.map(|_| stamp(&dir)).transpose()?;
                let cached = previous
                    .and_then(|s| s.get(&level[i]))
                    .filter(|(v, _)| Some(*v) == version);
                let rows = match cached {
                    Some((_, rows)) => rows.clone(),
                    None => Arc::new(read(&dir, root)?),
                };
                Ok((version, rows))
            },
            |i, (version, rows)| {
                for (name, is_dir) in rows.iter() {
                    let rel = level[i].join(name);
                    result.push(rel.to_str().unwrap().replace('\\', "/"));
                    if *is_dir {
                        children.push(rel);
                    }
                }
                if let Some(v) = version {
                    state.insert(level[i].clone(), (v, rows));
                }
                Ok(())
            },
        )?;
        level = children;
    }
    let versions: Vec<_> = state.iter().collect();
    waves(
        Some(&pool),
        versions.len(),
        |i| {
            let (dir, (v, _)) = versions[i];
            ensure!(stamp(&root.join(dir))? == *v, "scan raced");
            Ok(())
        },
        |_, ()| Ok(()),
    )?;
    Ok((result, state))
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_unstable();
    names
}

pub(in crate::indexer) fn mutations(serial: Serial) -> Result<()> {
    let tmp = TempDir::new("refresh-edits");
    let root = tmp.path();
    for d in ["a/深い/移動元", "b", "c"] {
        fs::create_dir_all(root.join(d))?;
    }
    for f in ["a/深い/移動元/保持", "b/削除", "a/移す", "c/旧名"] {
        fs::write(root.join(f), [])?;
    }
    let (original, mut old) = walk(root, Some(&State::new()))?;
    assert_eq!(sorted(original), sorted(serial(root, &|| false)?));
    fs::rename(root.join("a/深い/移動元"), root.join("b/移動先"))?;
    fs::remove_file(root.join("b/削除"))?;
    fs::rename(root.join("a/移す"), root.join("b/移す"))?;
    fs::rename(root.join("c/旧名"), root.join("c/新名"))?;
    fs::write(root.join("a/深い/追加"), [])?;
    // Control the observed timestamps independently of host timestamp precision.
    for dir in ["a", "a/深い", "b", "c"] {
        old.get_mut(Path::new(dir)).unwrap().0 = SystemTime::UNIX_EPOCH;
    }
    let reference = sorted(serial(root, &|| false)?);
    assert_eq!(sorted(walk(root, None)?.0), reference);
    assert_eq!(sorted(walk(root, Some(&old))?.0), reference);
    old.get_mut(Path::new("c")).unwrap().0 = stamp(&root.join("c"))?;
    let stale = walk(root, Some(&old))?.0;
    assert!(stale.iter().any(|s| s == "c/旧名") && !stale.iter().any(|s| s == "c/新名"));
    fs::write(root.join("b/移動先/FileList.txt"), [])?;
    let reference = sorted(serial(root, &|| false)?);
    assert!(reference.iter().any(|row| row == "b/移動先/FileList.txt"));
    assert_eq!(sorted(walk(root, None)?.0), reference);
    Ok(())
}

pub(in crate::indexer) fn measure(serial: Serial) -> Result<()> {
    let tmp = TempDir::new("refresh-local");
    let root = tmp.path();
    for d in 0..100 {
        let dir = root.join(format!("部門_{d:05}"));
        fs::create_dir(&dir)?;
        for i in 0..999 {
            fs::write(dir.join(format!("資料_{i:05}.xlsx")), [])?;
        }
    }
    let (_, mut base) = walk(root, Some(&State::new()))?;
    let dir = "部門_00000";
    fs::rename(
        root.join(dir).join("資料_00000.xlsx"),
        root.join(dir).join("改訂_00000.xlsx"),
    )?;
    base.get_mut(Path::new(dir)).unwrap().0 = SystemTime::UNIX_EPOCH;
    let expected = sorted(serial(root, &|| false)?);
    assert_eq!(expected.len(), 100000);
    for rep in 0..=7 {
        for i in 0..3 {
            let mode = ["serial", "parallel", "delta"][(rep + i) % 3];
            let start = Instant::now();
            let result = match mode {
                "serial" => serial(root, &|| false)?,
                "parallel" => walk(root, None)?.0,
                _ => walk(root, Some(&base))?.0,
            };
            let ms = start.elapsed().as_secs_f64() * 1000.;
            assert_eq!(sorted(result), expected);
            if rep > 0 {
                println!("DISK,{mode},{ms:.3}");
            }
        }
    }
    Ok(())
}

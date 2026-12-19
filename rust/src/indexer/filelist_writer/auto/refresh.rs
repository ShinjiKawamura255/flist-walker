//! Enumerate every directory. Only the coordinator mutates the merge, polls
//! the lease and appends new entries, in breadth-first discovery order.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc, OnceLock,
    },
    time::Instant,
};

const WORKERS: usize = 8;
const DELETE_LIMIT: usize = 10_000;

#[derive(Default)]
pub(in crate::indexer) struct Changes {
    pub(in crate::indexer) body: String,
    pub(in crate::indexer) removed: Vec<Range<usize>>,
    pub(in crate::indexer) added: usize,
    pub(in crate::indexer) kinds: Vec<u8>,
}

#[derive(Default)]
pub(in crate::indexer) struct Budget {
    // Publish the cause and the stop signal together. A sibling observing
    // the stop must never replace the original failure with its cancellation.
    failure: OnceLock<anyhow::Error>,
    count: AtomicUsize,
    bytes: AtomicUsize,
}

impl Budget {
    pub(super) fn is_stopped(&self) -> bool {
        self.failure.get().is_some()
    }
}

#[derive(Default)]
pub(in crate::indexer) struct Listing {
    names: String,
    kinds: Vec<u8>,
    children: Vec<String>,
}

impl Listing {
    pub(in crate::indexer) fn push(
        &mut self,
        dir: &str,
        name: &str,
        descend: bool,
        budget: &Budget,
    ) -> Result<()> {
        ensure!(!budget.is_stopped(), "Scan canceled");
        let is_list = name.eq_ignore_ascii_case("filelist.txt");
        ensure!(
            descend || !is_list || dir.is_empty(),
            "Nested FileList detected"
        );
        let exclude = dir.is_empty() && (is_list || management_entry(name));
        if exclude && !descend {
            return Ok(());
        }
        let len = dir.len() + name.len() + 1 + 2 * usize::from(needs_quotes(dir, name));
        ensure!(
            budget.count.fetch_add(1, Relaxed) < filelist_cache::MAX_ROWS
                && budget.bytes.fetch_add(len, Relaxed).saturating_add(len) <= LIMIT
                && !name.contains(['\r', '\n', '\\', '/'])
                && !name.is_empty(),
            "Unsupported path or automatic update limit reached"
        );
        // Only the management row is excluded. A lookalike directory
        // still owns ordinary children (and possibly a nested FileList).
        if !exclude {
            self.kinds.push(if descend { 2 } else { 1 });
            self.names.push_str(name);
            self.names.push('\n');
        }
        if descend {
            self.children.push(format!("{dir}{name}/"));
        }
        Ok(())
    }
}

fn read(root: &Path, dir: &str, budget: &Budget) -> Result<Listing> {
    use crate::walker_runtime::{classify_walker_entry, inventory_policy};
    let mut out = Listing::default();
    // root is canonical. A queued path can have been redirected through
    // any ancestor while siblings were read. Reject changes around opening.
    let path = dir
        .split('/')
        .filter(|s| !s.is_empty())
        .fold(root.to_owned(), |p, name| p.join(name));
    ensure!(
        path.canonicalize()? == path,
        "Directory redirected before enumeration"
    );
    let entries = fs::read_dir(&path)?;
    ensure!(
        path.canonicalize()? == path,
        "Directory redirected during enumeration"
    );
    for child in entries {
        let entry = child?;
        let ty = entry.file_type()?;
        let Some(descend) = inventory_policy(&entry, &ty) else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_str().context("Non-UTF-8 path")?;
        if dir.is_empty() && !descend && management_alias(root, name) {
            continue;
        }
        if !descend
            && filelist_cache::artifact_name(name)
            && filelist_cache::generated(&entry.path())
        {
            continue;
        }
        let kind = classify_walker_entry(Path::new(name), ty, true, true);
        if name.eq_ignore_ascii_case("FileList.txt") || kind.is_some() {
            let index = out.kinds.len();
            out.push(dir, name, descend, budget)?;
            if let Some(code) = out.kinds.get_mut(index) {
                *code = crate::indexer::kind_code(kind.map(|(k, _)| k));
            }
        }
    }
    Ok(out)
}

// Store offsets into the existing transaction snapshot, not a second tree
// of owned paths. Each old row can occur anywhere, including appended tails.
struct Merge<'a> {
    text: &'a str,
    folders: HashMap<&'a str, Vec<(Range<u32>, u32)>>,
    previous: usize,
    changes: Changes,
}

impl<'a> Merge<'a> {
    fn new(text: &'a str, stop: &dyn Fn() -> bool) -> Result<Self> {
        let mut folders: HashMap<&str, Vec<(Range<u32>, u32)>> = HashMap::new();
        let mut previous = 0;
        let mut offset = 0;
        for row in text.split_inclusive('\n') {
            let start = offset;
            offset += row.len();
            let Some(line) = crate::indexer::filelist_reader::entry_line(row) else {
                continue;
            };
            // Group by decoded paths, retaining original byte offsets for
            // unchanged rows and the cache's incremental update.
            let line = strip_wrapping_quotes(line);
            if previous % 1024 == 0 {
                ensure!(!stop(), "Canceled");
            }
            previous += 1;
            ensure!(
                previous < filelist_cache::MAX_ROWS + DELETE_LIMIT,
                "Previous FileList exceeds update limit"
            );
            let prefix = &line[..line.rfind('/').map_or(0, |p| p + 1)];
            folders
                .entry(prefix)
                .or_default()
                .push((start as u32..offset as u32, (previous - 1) as u32));
        }
        Ok(Self {
            text,
            folders,
            previous,
            changes: Changes {
                kinds: vec![0; previous],
                ..Default::default()
            },
        })
    }

    fn remove(&mut self, row: Range<u32>) -> Result<()> {
        self.changes
            .removed
            .push(row.start as usize..row.end as usize);
        let n = self.changes.removed.len();
        ensure!(
            n < DELETE_LIMIT && (self.previous < 100 || n * 2 < self.previous),
            "Large deletion detected. Review and use Create File List"
        );
        Ok(())
    }

    fn accept(
        &mut self,
        dir: &str,
        names: &str,
        kinds: &[u8],
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        let mut current = HashMap::new();
        for (i, name) in names.lines().enumerate() {
            if i % 1024 == 0 {
                ensure!(!stop(), "Canceled");
            }
            ensure!(current.insert(name, kinds[i]).is_none(), "Ambiguous paths");
        }
        if let Some(rows) = self.folders.remove(dir) {
            for (i, (row, index)) in rows.into_iter().enumerate() {
                if i % 1024 == 0 {
                    ensure!(!stop(), "Canceled");
                }
                let raw = &self.text[row.start as usize..row.end as usize];
                let name = &strip_wrapping_quotes(raw.trim())[dir.len()..];
                if let Some(code) = current.remove(name) {
                    self.changes.kinds[index as usize] = code;
                } else {
                    self.remove(row)?;
                }
            }
        }
        if !current.is_empty() {
            self.changes.added += current.len();
            for (i, name) in names.lines().enumerate() {
                if i % 1024 == 0 {
                    ensure!(!stop(), "Canceled");
                }
                if current.contains_key(name) {
                    self.changes.kinds.push(kinds[i]);
                    append_path(&mut self.changes.body, dir, name);
                    self.changes.body.push('\n');
                }
            }
        }
        Ok(())
    }

    fn finish(mut self, original: &str, stop: &dyn Fn() -> bool) -> Result<Changes> {
        for rows in std::mem::take(&mut self.folders).into_values() {
            for (row, _) in rows {
                self.remove(row)?;
            }
        }
        let changes = &mut self.changes;
        // Surviving rows stay in original order. Newly discovered rows follow.
        changes.kinds.retain(|k| *k != 0);
        if changes.removed.is_empty() && changes.added == 0 {
            return Ok(self.changes);
        }
        changes.removed.sort_unstable_by_key(|r| r.start);
        let deleted: usize = changes.removed.iter().map(Range::len).sum();
        let len = original.len() - deleted + changes.body.len();
        ensure!(len <= LIMIT, "FileList exceeds automatic update limit");
        let mut text = String::with_capacity(len + 1);
        let mut start = 0;
        for row in &changes.removed {
            ensure!(!stop(), "Canceled");
            text.push_str(&original[start..row.start]);
            start = row.end;
        }
        text.push_str(&original[start..]);
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&changes.body);
        if text.contains("\r\n") {
            text = text.replace("\r\n", "\n");
        }
        #[cfg(windows)]
        if !original.contains('/') && !original.contains('#') {
            text = text.replace('/', "\\");
        }
        // Policy::render checks the actual header plus body before commit.
        ensure!(
            text.len() <= LIMIT,
            "FileList exceeds automatic update limit"
        );
        changes.body = text;
        Ok(self.changes)
    }
}

pub(in crate::indexer) fn scan(
    root: &Path,
    body: &str,
    stop: &dyn Fn() -> bool,
) -> Result<Changes> {
    enumerate(body, stop, |dir, budget| {
        read(root, dir, budget).map_err(|error| {
            let folder = if dir.is_empty() { "." } else { dir };
            anyhow::anyhow!("Could not scan {folder}: {error}")
        })
    })
}

pub(in crate::indexer) fn enumerate(
    body: &str,
    stop: &dyn Fn() -> bool,
    list: impl Fn(&str, &Budget) -> Result<Listing> + Sync,
) -> Result<Changes> {
    ensure!(
        body.len() <= LIMIT,
        "FileList exceeds automatic update limit"
    );
    let normalized;
    let text = if body.contains('\\') {
        normalized = body.replace('\\', "/");
        &normalized
    } else {
        body
    };
    let mut merge = Merge::new(text, stop)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(WORKERS)
        .build()?;
    let mut budget = Budget::default();
    let mut queue = VecDeque::from([String::new()]);
    let (mut limit, mut prior) = (2, None);
    while !queue.is_empty() {
        ensure!(!stop(), "Canceled");
        let dirs: Vec<_> = queue.drain(..queue.len().min(limit)).collect();
        let now = Instant::now();
        let mut slots: Vec<_> = dirs.iter().map(|_| None).collect();
        let list = &list;
        pool.in_place_scope(|scope| {
            let budget = &budget;
            let (tx, rx) = mpsc::channel::<()>();
            for (slot, dir) in slots.iter_mut().zip(&dirs) {
                let tx = tx.clone();
                scope.spawn(move |_| {
                    match list(dir, budget) {
                        Ok(listing) => *slot = Some(listing),
                        Err(error) => {
                            let _ = budget.failure.set(error);
                        }
                    }
                    drop(tx);
                });
            }
            drop(tx);
            // A stalled server must not keep the lease alive indefinitely.
            let mut progress = budget.count.load(Relaxed);
            while rx
                .recv_timeout(Duration::from_millis(50))
                .is_err_and(|e| e == mpsc::RecvTimeoutError::Timeout)
            {
                let n = budget.count.load(Relaxed);
                if n != progress && stop() {
                    let _ = budget.failure.set(anyhow::anyhow!("Canceled"));
                    break;
                }
                progress = n;
            }
        });
        if let Some(error) = budget.failure.take() {
            return Err(error);
        }
        let elapsed = now.elapsed();
        if dirs.len() == limit {
            if let Some(prev) = prior {
                if elapsed > prev * 3 / 2 {
                    limit = (limit / 2).max(2);
                } else if elapsed <= prev * 5 / 4 {
                    limit = (limit * 2).min(WORKERS);
                }
            }
            prior = Some(elapsed);
        }
        for (dir, slot) in dirs.iter().zip(slots) {
            let listing = slot.context("Missing directory listing")?;
            ensure!(!stop(), "Canceled");
            merge.accept(dir, &listing.names, &listing.kinds, stop)?;
            queue.extend(listing.children);
        }
    }
    merge.finish(body, stop)
}

#[cfg(all(test, unix))]
#[test]
fn tc_241_replaced_ancestor_cannot_expose_external_tree() -> Result<()> {
    use crate::indexer::tests::TempDir;
    let temp = TempDir::new("symlink-replaced");
    let base = temp.path().canonicalize()?;
    let root = base.join("shared");
    fs::create_dir_all(root.join("a/b"))?;
    fs::create_dir_all(base.join("external/b"))?;
    fs::write(base.join("external/b/unrelated"), [])?;
    let budget = Budget::default();
    let queued = read(&root, "a/", &budget)?.children;
    fs::rename(root.join("a"), root.join("old"))?;
    std::os::unix::fs::symlink(base.join("external"), root.join("a"))?;
    assert!(read(&root, &queued[0], &budget).is_err());
    Ok(())
}

//! Enumerate every directory. Only the coordinator mutates the merge, polls
//! the lease and appends new entries, in breadth-first discovery order.
use super::*;
use std::{
    collections::{HashMap, HashSet, VecDeque},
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
    pub(super) nested: bool,
    pub(in crate::indexer) removed: Vec<Range<usize>>,
    pub(in crate::indexer) added: usize,
    pub(in crate::indexer) kinds: Vec<u8>,
    pub(in crate::indexer) warnings: Vec<Warning>,
    pub(in crate::indexer) retained: Vec<(usize, usize)>,
}

#[derive(Default)]
pub(in crate::indexer) struct Budget {
    ignore: Option<IgnoreFilter>,
    skipped: AtomicUsize,
    // Publish the cause and the stop signal together. A sibling observing
    // the stop must never replace the original failure with its cancellation.
    failure: OnceLock<anyhow::Error>,
    warning_bytes: AtomicUsize,
    count: AtomicUsize,
    bytes: AtomicUsize,
}

impl Budget {
    fn progress(&self) -> usize {
        self.count.load(Relaxed) + self.skipped.load(Relaxed)
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.failure.get().is_some()
    }
}

#[derive(Default)]
pub(in crate::indexer) struct Listing {
    names: String,
    lists: Vec<String>,
    kinds: Vec<u8>,
    children: Vec<String>,
    warnings: Vec<Warning>,
}

impl Listing {
    pub(in crate::indexer) fn push(
        &mut self,
        dir: &str,
        name: &str,
        descend: bool,
        budget: &Budget,
    ) -> Result<()> {
        self.push_filtered(dir, name, descend, budget, false)
    }

    fn push_filtered(
        &mut self,
        dir: &str,
        name: &str,
        descend: bool,
        budget: &Budget,
        ignored: bool,
    ) -> Result<()> {
        ensure!(!budget.is_stopped(), "Scan canceled");
        if ignored && !descend {
            budget.skipped.fetch_add(1, Relaxed);
            return Ok(());
        }
        let is_list = name.eq_ignore_ascii_case("filelist.txt");
        if !descend
            && !dir.is_empty()
            && is_list
            && crate::indexer::hierarchy_name_supported(Path::new(name))
        {
            self.lists.push(name.to_owned());
        }
        let exclude = ignored || (dir.is_empty() && (is_list || management_entry(name)));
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
        // Like creation, filter each row independently. A hidden directory
        // can still have matching children. Bound its queued path as usual.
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

fn recoverable(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::NotFound)
}

fn read(root: &Path, dir: &str, budget: &Budget, full: bool) -> Result<Listing> {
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
    read_entries(root, dir, budget, full, entries, fs::DirEntry::file_type)
}

fn read_entries(
    root: &Path,
    dir: &str,
    budget: &Budget,
    full: bool,
    entries: impl Iterator<Item = std::io::Result<fs::DirEntry>>,
    file_type: impl Fn(&fs::DirEntry) -> std::io::Result<fs::FileType>,
) -> Result<Listing> {
    use crate::walker_runtime::{classify_walker_entry, inventory_policy};
    let mut out = Listing::default();
    let mut scratch = String::new();
    let mut excluded = |entry: &fs::DirEntry, kind: Option<fs::FileType>| {
        budget
            .ignore
            .as_ref()
            .is_some_and(|(matcher, ignore_case)| {
                let path = entry.path();
                matcher.matches_entry_buffered(
                    &path,
                    crate::query::QueryScope {
                        root: Some(root),
                        prefer_relative: true,
                        ignore_case: *ignore_case,
                    },
                    &mut scratch,
                    || match kind {
                        Some(ty) if !ty.is_symlink() => ty.is_dir(),
                        _ => path.is_dir(),
                    },
                )
            })
    };
    for child in entries {
        let entry = match child {
            Ok(entry) => entry,
            Err(error) if !dir.is_empty() && recoverable(&error) => {
                // A failed iterator does not invalidate the entries already seen.
                // The unknown remainder is scoped to this directory.
                out.warnings.push(directory_warning(dir, &error)?);
                break;
            }
            Err(error) => return Err(error.into()),
        };
        let ty = match file_type(&entry) {
            Ok(ty) => ty,
            Err(e) if recoverable(&e) => {
                let name = entry.file_name();
                let name = name.to_str().context("Non-UTF-8 path")?;
                let ignored = excluded(&entry, None);
                if !ignored
                    && !dir.is_empty()
                    && crate::indexer::hierarchy_name_supported(Path::new(name))
                {
                    return Ok(Listing {
                        warnings: vec![directory_warning(
                            dir,
                            &format_args!("Cannot identify {name}: {e}"),
                        )?],
                        ..Default::default()
                    });
                }
                ensure!(
                    !dir.is_empty()
                        || !(name.eq_ignore_ascii_case("FileList.txt")
                            || management_entry(name)
                            || management_alias(root, name)),
                    "Cannot identify management entry"
                );
                let warning = Warning {
                    path: format!("{dir}{name}"),
                    reason: e.to_string(),
                };
                ensure!(
                    warning.valid() && out.warnings.len() < MAX_WARNINGS,
                    "Too many or invalid scan warnings"
                );
                let cost = warning.weight();
                ensure!(
                    budget.warning_bytes.fetch_add(cost, Relaxed) + cost <= MAX_WARNING_BYTES,
                    WARNING_LIMIT
                );
                out.warnings.push(warning);
                // Excluding the row does not exclude all of its children.
                // Keep the warning so a partial scan retains unverified rows.
                if full || ignored {
                    budget.skipped.fetch_add(1, Relaxed);
                    continue;
                }
                out.push(dir, name, false, budget)?;
                *out.kinds.last_mut().context("Missing entry")? = 255;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let Some(descend) = inventory_policy(&entry, &ty) else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_str().context("Non-UTF-8 path")?;
        if dir.is_empty() && !descend && management_alias(root, name) {
            continue;
        }
        let child_cache = if !descend
            && filelist_cache::artifact_name(name)
            && filelist_cache::generated(&entry.path())
        {
            if dir.is_empty() || !crate::indexer::standalone_child_cache(&entry.path()) {
                continue;
            }
            true
        } else {
            false
        };
        let kind = classify_walker_entry(Path::new(name), ty, true, true);
        if name.eq_ignore_ascii_case("FileList.txt") || kind.is_some() {
            let index = out.kinds.len();
            out.push_filtered(dir, name, descend, budget, excluded(&entry, Some(ty)))?;
            if let Some(code) = out.kinds.get_mut(index) {
                if child_cache {
                    out.lists.push(name.to_owned());
                }
                *code = match kind {
                    Some((k, _)) if k.is_link() => super::super::link_snapshot_code(&entry.path()),
                    other => crate::indexer::kind_code(other.map(|(k, _)| k)),
                };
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
    // Only interrupted listings need exceptions to subtree retention.
    observed_children: HashMap<String, HashSet<String>>,
    previous: usize,
    changes: Changes,
}

impl<'a> Merge<'a> {
    fn new(root: &Path, text: &'a str, stop: &dyn Fn() -> bool) -> Result<Self> {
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
            let line = prior_relative(strip_wrapping_quotes(line), root)?;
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
            observed_children: HashMap::new(),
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
        keep_unseen: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        let mut current = HashMap::new();
        let mut observed = HashSet::new();
        for (i, name) in names.lines().enumerate() {
            if i % 1024 == 0 {
                ensure!(!stop(), "Canceled");
            }
            ensure!(current.insert(name, kinds[i]).is_none(), "Ambiguous paths");
            if keep_unseen {
                observed.insert(name.to_owned());
            }
        }
        if keep_unseen {
            self.observed_children
                .insert(dir.trim_end_matches('/').to_owned(), observed);
        }
        if let Some(rows) = self.folders.remove(dir) {
            for (i, (row, index)) in rows.into_iter().enumerate() {
                if i % 1024 == 0 {
                    ensure!(!stop(), "Canceled");
                }
                let raw = &self.text[row.start as usize..row.end as usize];
                let name = strip_wrapping_quotes(raw.trim())
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap();
                if let Some(code) = current.remove(name) {
                    self.changes.kinds[index as usize] = code;
                } else if keep_unseen {
                    self.changes.kinds[index as usize] = 255;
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

    fn finish(mut self, original: &str, stop: &dyn Fn() -> bool, full: bool) -> Result<Changes> {
        let warnings = std::mem::take(&mut self.changes.warnings);
        let protected: HashSet<_> = warnings
            .iter()
            .filter(|_| !full)
            .map(|w| w.path.as_str())
            .collect();
        for (dir, rows) in std::mem::take(&mut self.folders) {
            ensure!(!stop(), "Canceled");
            // The closest warning owns the decision. A child's own failure
            // overrides its presence in an interrupted parent's listing.
            let keep = !protected.is_empty()
                && dir
                    .rmatch_indices('/')
                    .find(|(n, _)| protected.contains(&dir[..*n]))
                    .is_some_and(|(n, _)| {
                        let child = dir[n + 1..].split('/').next().unwrap_or_default();
                        !self
                            .observed_children
                            .get(&dir[..n])
                            .is_some_and(|seen| seen.contains(child))
                    });
            if keep {
                for (_, index) in rows {
                    self.changes.kinds[index as usize] = 255;
                }
                continue;
            }
            for (row, _) in rows {
                self.remove(row)?;
            }
        }
        self.changes.warnings = warnings;
        let changes = &mut self.changes;
        // Surviving rows stay in original order. Newly discovered rows follow.
        let mut index = 0;
        let mut kept = 0;
        changes.kinds.retain_mut(|k| {
            let old = index;
            index += 1;
            if *k == 0 {
                return false;
            }
            if *k == 255 {
                if old < self.previous {
                    changes.retained.push((kept, old));
                }
                *k = 0;
            }
            kept += 1;
            true
        });
        ensure!(
            kept <= filelist_cache::MAX_ROWS,
            "FileList exceeds automatic update limit"
        );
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

#[cfg(test)]
pub(in crate::indexer) fn scan(
    root: &Path,
    body: &str,
    stop: &dyn Fn() -> bool,
) -> Result<Changes> {
    scan_mode(root, body, stop, false, None, None)
}

fn directory_warning(dir: &str, error: &dyn std::fmt::Display) -> Result<Warning> {
    let warning = Warning {
        path: dir.trim_end_matches('/').to_owned(),
        reason: error.to_string(),
    };
    ensure!(warning.valid(), "Cannot safely retain {dir}");
    Ok(warning)
}

pub(in crate::indexer) fn scan_mode(
    root: &Path,
    body: &str,
    stop: &dyn Fn() -> bool,
    full: bool,
    baseline: Option<SystemTime>,
    ignore: Option<IgnoreFilter>,
) -> Result<Changes> {
    enumerate_with_base(root, body, stop, full, baseline, ignore, |dir, budget| {
        read(root, dir, budget, full).or_else(|error| {
            if !dir.is_empty()
                && error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(recoverable)
            {
                let warning = directory_warning(dir, &error)?;
                return Ok(Listing {
                    warnings: vec![warning],
                    ..Default::default()
                });
            }
            let folder = if dir.is_empty() { "." } else { dir };
            Err(anyhow::anyhow!("Could not scan {folder}: {error}"))
        })
    })
}

#[cfg(test)]
pub(in crate::indexer) fn enumerate(
    body: &str,
    stop: &dyn Fn() -> bool,
    list: impl Fn(&str, &Budget) -> Result<Listing> + Sync,
) -> Result<Changes> {
    enumerate_at(Path::new("."), body, stop, false, list)
}

#[cfg(test)]
fn enumerate_at(
    root: &Path,
    body: &str,
    stop: &dyn Fn() -> bool,
    full: bool,
    list: impl Fn(&str, &Budget) -> Result<Listing> + Sync,
) -> Result<Changes> {
    enumerate_with_base(root, body, stop, full, None, None, list)
}

// Validate only potential overrides. Keep the physical inventory as fallback,
// never copy child-supplied paths or write child caches during a parent scan.
fn child_baseline(
    root: &Path,
    dir: &str,
    names: &[String],
    inherited: Option<SystemTime>,
    stop: &dyn Fn() -> bool,
) -> Result<Option<SystemTime>> {
    let folder = dir
        .split('/')
        .filter(|s| !s.is_empty())
        .fold(root.to_owned(), |p, part| p.join(part));
    // Resolve peers before opening either body. An invalid, superseded
    // spelling must not mask a valid newer list in the same folder.
    let mut newest: Option<(SystemTime, &String)> = None;
    for name in names {
        ensure!(!stop(), "Canceled");
        let modified = regular(&folder.join(name))?
            .context("Child FileList disappeared")?
            .modified()?;
        if inherited.is_some_and(|time| modified <= time) {
            continue;
        }
        if newest.is_none_or(|(time, other)| modified > time || (modified == time && name < other))
        {
            newest = Some((modified, name));
        }
    }
    let Some((modified, name)) = newest else {
        return Ok(inherited);
    };
    let path = folder.join(name);
    ensure!(path.canonicalize()? == path, "Redirected child FileList");
    if is_cache_list(&path) {
        // The physical inventory is retained as fallback. Validate the child
        // without materializing its paths again on a verified refresh.
        let hit = filelist_cache::standalone_inspection(&path, &stop, |_| true)?;
        ensure!(
            regular(&path)?
                .context("Child FileList disappeared")?
                .modified()?
                == modified,
            "Child FileList changed"
        );
        return Ok(hierarchy_policy(hit.header.as_slice(), Some(modified))?.0);
    }
    let reader = crate::indexer::filelist_reader::open_managed_child(&path, &stop)?;
    ensure!(
        reader.get_ref().metadata()?.modified()? == modified,
        "Child FileList changed"
    );
    Ok(hierarchy_policy(reader, Some(modified))?.0)
}

fn enumerate_with_base(
    root: &Path,
    body: &str,
    stop: &dyn Fn() -> bool,
    full: bool,
    baseline: Option<SystemTime>,
    ignore: Option<IgnoreFilter>,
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
    let mut merge = Merge::new(root, text, stop)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(WORKERS)
        .build()?;
    let mut budget = Budget {
        ignore,
        ..Budget::default()
    };
    let mut queue = VecDeque::from([(String::new(), baseline)]);
    let mut warning_bytes = 0;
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
            for (slot, (dir, _)) in slots.iter_mut().zip(&dirs) {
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
            let mut progress = budget.progress();
            while rx
                .recv_timeout(Duration::from_millis(50))
                .is_err_and(|e| e == mpsc::RecvTimeoutError::Timeout)
            {
                let n = budget.progress();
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
        for ((dir, inherited), slot) in dirs.iter().zip(slots) {
            let mut listing = slot.context("Missing directory listing")?;
            ensure!(!stop(), "Canceled");
            let mut base = *inherited;
            if !listing.lists.is_empty() {
                merge.changes.nested = true;
                let result = child_baseline(root, dir, &listing.lists, base, stop);
                ensure!(!stop(), "Canceled");
                match result {
                    Ok(time) => base = time,
                    Err(error) => {
                        let reason = error.root_cause().to_string();
                        let reason = if reason.len() <= 440 {
                            &reason
                        } else {
                            "Invalid or inaccessible child list"
                        };
                        let warning = directory_warning(
                            dir,
                            &format_args!("Cannot read {}: {reason}", listing.lists.join(", ")),
                        )?;
                        listing = Listing {
                            warnings: vec![warning],
                            ..Default::default()
                        };
                    }
                }
            }
            let failed = listing
                .warnings
                .iter()
                .any(|w| w.path == dir.trim_end_matches('/'));
            ensure!(
                merge.changes.warnings.len() + listing.warnings.len() <= MAX_WARNINGS,
                WARNING_LIMIT
            );
            warning_bytes += listing.warnings.iter().map(Warning::weight).sum::<usize>();
            ensure!(warning_bytes <= MAX_WARNING_BYTES, WARNING_LIMIT);
            merge.changes.warnings.extend(listing.warnings);
            if failed && listing.names.is_empty() && listing.children.is_empty() {
                continue;
            }
            merge.accept(dir, &listing.names, &listing.kinds, failed && !full, stop)?;
            queue.extend(listing.children.into_iter().map(|child| (child, base)));
        }
    }
    merge.finish(body, stop, full)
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
    let queued = read(&root, "a/", &budget, false)?.children;
    fs::rename(root.join("a"), root.join("old"))?;
    std::os::unix::fs::symlink(base.join("external"), root.join("a"))?;
    assert!(read(&root, &queued[0], &budget, false).is_err());
    Ok(())
}

#[test]
fn tc_241_legacy_paths_are_scoped_before_partial_merge() -> Result<()> {
    let tmp = crate::indexer::tests::TempDir::new("partial-legacy");
    let root = tmp.path().canonicalize()?;
    let full = root.join("private/absolute");
    let original = format!("{}\n./private/relative\nprivate2/deleted\n", full.display());
    let partial = |body: &str| {
        enumerate_at(&root, body, &|| false, false, |dir, budget| {
            let mut listing = Listing::default();
            if dir.is_empty() {
                listing.push(dir, "private", true, budget)?;
            } else {
                listing.warnings.push(Warning {
                    path: "private".into(),
                    reason: "Access denied".into(),
                });
            }
            Ok(listing)
        })
    };
    let result = partial(&original)?;
    assert_eq!(result.retained, [(0, 0), (1, 1)]);
    assert_eq!(result.removed.len(), 1);
    assert!(result.body.contains("absolute") && result.body.contains("relative"));
    assert!(partial("private/../unscoped\n").is_err());
    Ok(())
}

#[test]
fn tc_241_extended_unc_rows_must_stay_within_the_same_share() -> Result<()> {
    // The merger already translates separators before checking the root.
    let old = "//?/UNC/server/share/root/private/entry.txt";
    let root = Path::new("//server/share/root");
    assert_eq!(prior_relative(old, root)?, "private/entry.txt");
    assert!(prior_relative(old, Path::new("//server/share2/root")).is_err());
    #[cfg(windows)]
    assert_eq!(
        prior_relative(old, Path::new(r"\\?\UNC\server\share\root"))?,
        "private/entry.txt"
    );
    Ok(())
}

#[cfg(test)]
mod capacity;

#[test]
fn tc_241_retained_rows_count_towards_the_update_limit() -> Result<()> {
    let old = "blocked/old.txt\n";
    let mut merge = Merge::new(Path::new("."), old, &|| false)?;
    merge.changes.warnings.push(Warning {
        path: "blocked".into(),
        reason: "Access denied".into(),
    });
    // Model a full scan budget with one additional row to retain.
    merge.changes.kinds.resize(filelist_cache::MAX_ROWS + 1, 1);
    assert!(
        matches!(merge.finish(old, &|| false,false), Err(e) if e.to_string().contains("update limit"))
    );
    Ok(())
}

#[test]
fn tc_241_scan_limits_are_inclusive_and_independent() -> Result<()> {
    for (count, bytes) in [(filelist_cache::MAX_ROWS - 1, 0), (0, LIMIT - 2)] {
        let budget = Budget::default();
        budget.count.store(count, Relaxed);
        budget.bytes.store(bytes, Relaxed);
        let mut listing = Listing::default();
        listing.push("", "x", false, &budget)?;
        assert!(listing.push("", "y", false, &budget).is_err());
        assert_eq!(listing.names, "x\n");
    }
    Ok(())
}

#[test]
fn tc_241_many_unreadable_siblings_keep_every_old_subtree_and_reopen() -> Result<()> {
    let tmp = crate::indexer::tests::TempDir::new("many-partial");
    let base = tmp.path().canonicalize()?;
    let list = base.join("FileList.txt");
    fs::write(&list, "old\n")?;
    let pc = base.join("pc");
    let n = 10_000;
    let mut body = String::from("obsolete\n");
    let mut warnings = Vec::new();
    for i in 0..n {
        let path = format!("project_{i:05}_{}", "x".repeat(90));
        body.push_str(&format!("{path}/keep.txt\n"));
        warnings.push(Warning {
            path,
            reason: "Permission denied".into(),
        });
    }
    let partial = refresh::enumerate(&body, &|| false, |dir, budget| {
        let mut listing = refresh::Listing::default();
        if dir.is_empty() {
            listing.push(dir, "new", false, budget)?;
            listing.warnings.clone_from(&warnings);
        }
        Ok(listing)
    })?;
    assert_eq!(partial.retained.len(), n);
    assert_eq!(partial.removed.len(), 1);
    assert_eq!(partial.body.lines().last(), Some("new"));
    save_warnings(&pc, &list, Warnings::collect(warnings)?, false)?;
    let reopened = run(&list, &pc, Action::Inspect, &|| false)?.info;
    assert_eq!(reopened.warnings.len(), n);
    assert!(!reopened.due());
    Ok(())
}

#[test]
fn tc_241_full_update_omits_only_unobserved_rows_and_keeps_the_warning() -> Result<()> {
    let old = "blocked\nblocked/secret\nvisible\n";
    let scan = |full| {
        enumerate_at(Path::new("."), old, &|| false, full, |dir, budget| {
            let mut listing = Listing::default();
            if dir.is_empty() {
                listing.push(dir, "visible", false, budget)?;
                listing.push(dir, "blocked", true, budget)?;
            } else {
                listing.warnings.push(Warning {
                    path: "blocked".into(),
                    reason: "denied".into(),
                });
            }
            Ok(listing)
        })
    };
    let partial = scan(false)?;
    assert_eq!(partial.retained.len(), 1);
    assert!(partial.removed.is_empty());
    let full = scan(true)?;
    assert!(full.retained.is_empty());
    assert_eq!(full.body, "blocked\nvisible\n");
    assert_eq!(full.warnings.len(), 1);

    let tmp = crate::indexer::tests::TempDir::new("full-update");
    let root = tmp.path().canonicalize()?;
    let list = root.join("FileList.txt");
    let pc = root.join("profile");
    fs::write(&list, old)?;
    let expected = run(&list, &pc, Action::Review, &|| false)?.info;
    let outcome = run_with(
        &list,
        &pc,
        Action::FullUpdate { expected },
        &|| false,
        |_, _, _| Ok(full),
    )?;
    assert!(outcome.info.full_scan && !outcome.info.enabled);
    assert_eq!(outcome.info.warnings.path(0), "blocked");
    assert_eq!(fs::read_to_string(&list)?, "blocked\nvisible\n");
    assert!(!root.join(CHECK).exists());
    Ok(())
}

#[test]
fn tc_241_excluded_unknown_kind_protects_unverified_descendants() -> Result<()> {
    let temp = crate::indexer::tests::TempDir::new("ignored-unknown-kind");
    let root = temp.path().canonicalize()?.join("root");
    fs::create_dir_all(root.join("foo"))?;
    let path = temp.path().join("rules");
    fs::write(&path, "/foo\n")?;
    let rules = crate::ignore_list::IgnoreSource::Explicit { path, v2: true }.load(&root, true)?;
    for kind in [ErrorKind::PermissionDenied, ErrorKind::NotFound] {
        for full in [false, true] {
            let filter = crate::query::CompiledIgnoreTerms::from_rules(&rules, false);
            let changes = enumerate_with_base(
                &root,
                "foo/keep\n",
                &|| false,
                full,
                None,
                Some((filter, false)),
                |dir, budget| {
                    assert!(dir.is_empty());
                    read_entries(&root, dir, budget, full, fs::read_dir(&root)?, |_| {
                        Err(kind.into())
                    })
                },
            )?;
            assert_eq!(changes.warnings.len(), 1);
            assert_eq!(changes.warnings[0].path, "foo");
            assert_eq!(changes.added, 0);
            assert_eq!(changes.removed.len(), usize::from(full));
            assert_eq!(changes.retained.len(), usize::from(!full));
        }
    }
    Ok(())
}

#[test]
fn tc_241_interrupted_directory_preserves_observed_rows_and_descends() -> Result<()> {
    let temp = crate::indexer::tests::TempDir::new("mid-enumeration");
    let root = temp.path().canonicalize()?;
    fs::create_dir_all(root.join("a/sub/blocked"))?;
    fs::write(root.join("a/sub/child"), [])?;
    fs::write(root.join("a/visible"), [])?;
    fs::write(root.join("a/new"), [])?;
    for full in [false, true] {
        let changes = enumerate_at(
            &root,
            "a\na/visible\na/unseen\na/unseen/file\na/sub\na/sub/child\na/sub/gone\na/sub/gone/file\na/sub/blocked\na/sub/blocked/keep\n",
            &|| false,
            full,
            |dir, budget| {
                if dir == "a/" {
                    let failure = std::io::Error::from(ErrorKind::PermissionDenied);
                    let entries =
                        fs::read_dir(root.join(dir))?.chain(std::iter::once(Err(failure)));
                    read_entries(&root, dir, budget, full, entries, fs::DirEntry::file_type)
                } else if dir=="a/sub/blocked/"{
                    read_entries(&root,dir,budget,full,std::iter::once(Err(ErrorKind::PermissionDenied.into())),fs::DirEntry::file_type)
                } else {
                    read(&root, dir, budget, full)
                }
            },
        )?;
        let rows: std::collections::HashSet<_> = changes.body.lines().collect();
        for path in ["a", "a/visible", "a/new", "a/sub", "a/sub/child"] {
            assert!(rows.contains(path), "{full} {path} {rows:?}");
        }
        assert_eq!(rows.contains("a/unseen"), !full);
        assert_eq!(rows.contains("a/unseen/file"), !full);
        assert!(!rows.contains("a/sub/gone"));
        assert!(!rows.contains("a/sub/gone/file"));
        assert!(rows.contains("a/sub/blocked"));
        assert_eq!(rows.contains("a/sub/blocked/keep"), !full);
        assert_eq!(changes.retained.len(), 3 * usize::from(!full));
    }
    Ok(())
}

#[test]
fn tc_238_child_validation_keeps_only_standalone_cache_references() -> Result<()> {
    use crate::indexer::{plan_filelist_write, tests::TempDir, FileListWriteOptions};
    let tmp = TempDir::new("nested-standalone-validation");
    let root = tmp.path().canonicalize()?;
    let child = root.join("Team");
    fs::create_dir(&child)?;
    let cache = child.join("FileList.cache");
    plan_filelist_write(
        &child,
        &[child.join("new")],
        FileListWriteOptions::default(),
    )
    .unwrap()
    .write_standalone(&|| false)
    .unwrap();
    let listing = read(&root, "Team/", &Budget::default(), false)?;
    assert_eq!(listing.lists, ["FileList.cache"]);
    assert!(listing.names.lines().any(|line| line == "FileList.cache"));
    assert!(!listing.names.contains("FileList.heatmap"));
    assert_eq!(
        child_baseline(&root, "Team/", &listing.lists, None, &|| false)?,
        Some(cache.metadata()?.modified()?)
    );
    fs::write(child.join("FileList.txt"), "old\n")?;
    let listing = read(&root, "Team/", &Budget::default(), false)?;
    assert_eq!(listing.lists, ["FileList.txt"]);
    assert!(listing.names.lines().any(|line| line == "FileList.txt"));
    assert!(!listing.names.contains("FileList.cache"));
    assert!(!listing.names.contains("FileList.heatmap"));
    Ok(())
}

#[test]
fn tc_238_child_validation_uses_newest_in_either_order() -> Result<()> {
    use crate::indexer::tests::TempDir;
    let tmp = TempDir::new("newest-candidate");
    let root = tmp.path().canonicalize()?;
    // Distinct test names also exercise the selector on case-insensitive disks.
    let old = root.join("older");
    let new = root.join("newer");
    fs::write(&old, [0xff])?;
    fs::write(&new, "selected\n")?;
    let saved = new.metadata()?.modified()?;
    fs::File::options()
        .write(true)
        .open(&old)?
        .set_modified(saved - Duration::from_secs(60))?;
    let mut names = ["older".to_owned(), "newer".to_owned()];
    for _ in 0..2 {
        assert_eq!(
            child_baseline(&root, "", &names, None, &|| false)?,
            Some(saved)
        );
        names.reverse();
    }
    Ok(())
}

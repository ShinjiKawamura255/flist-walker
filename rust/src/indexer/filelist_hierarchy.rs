use super::filelist_reader::{FileListSelection, HierarchyEntry};
use super::filelist_writer::filelist_modified_time;
use super::MaxDepth;
use anyhow::Result;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

mod disjoint;
use disjoint::Disjoint;

#[cfg(test)]
thread_local! {
    static TARGET_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SUBTREE_INDEX_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ORDERED_INDEX_BUILD_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REPLACEMENT_MUTATION_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Folding only bounds the lookup. Keep the exact path as a tie-breaker:
// case-sensitive directories can contain both spellings.
type ComponentKey = (Vec<OsString>, PathBuf);

fn fold_name(name: &OsStr) -> Cow<'_, OsStr> {
    if name.is_ascii() {
        if !name.as_encoded_bytes().iter().any(u8::is_ascii_uppercase) {
            return Cow::Borrowed(name);
        }
    } else if let Some(text) = name.to_str() {
        return Cow::Owned(OsString::from(
            text.chars()
                .flat_map(char::to_uppercase)
                .flat_map(char::to_lowercase)
                .collect::<String>(),
        ));
    }
    Cow::Owned(name.to_ascii_lowercase())
}

fn folded_components(path: &Path) -> Vec<OsString> {
    path.components()
        .map(|part| fold_name(part.as_os_str()).into_owned())
        .collect()
}

fn same_directory_spelling(a: &Path, b: &Path, should_cancel: &impl Fn() -> bool) -> bool {
    fn identity(path: &Path) -> Option<super::FileSystemObjectIdentity> {
        let metadata = std::fs::symlink_metadata(path).ok()?;
        if !metadata.is_dir() || metadata.is_symlink() {
            return None;
        }
        super::filelist_writer::file_system_object_identity(path, &metadata).ok()
    }
    // Compare from the first differing component. A distinct or unresolved
    // parent (including a directory link) cannot grant subtree replacement.
    let mut left = PathBuf::new();
    let mut right = PathBuf::new();
    for (x, y) in a.components().zip(b.components()) {
        left.push(x);
        right.push(y);
        if x != y {
            if should_cancel() {
                return false;
            }
            let Some(id) = identity(&left) else {
                return false;
            };
            if should_cancel() || Some(id) != identity(&right) {
                return false;
            }
        }
    }
    true
}

struct OrderedPathIndex<T> {
    by_components: BTreeMap<ComponentKey, u64>,
    by_order: BTreeMap<u64, T>,
    next_order: u64,
}

impl<T: HierarchyEntry> OrderedPathIndex<T> {
    #[cfg(test)]
    fn from_entries(entries: Vec<T>) -> Self {
        match Self::from_entries_cancellable(entries, &|| false) {
            Ok(index) => index,
            Err(_) => unreachable!("non-cancellable index build"),
        }
    }

    fn from_entries_cancellable<C>(
        entries: Vec<T>,
        should_cancel: &C,
    ) -> std::result::Result<Self, Vec<T>>
    where
        C: Fn() -> bool,
    {
        let mut index = Self {
            by_components: BTreeMap::new(),
            by_order: BTreeMap::new(),
            next_order: 0,
        };
        let mut remaining = entries.into_iter();
        while let Some(entry) = remaining.next() {
            if should_cancel() {
                let mut restored = index.into_entries();
                restored.push(entry);
                restored.extend(remaining);
                return Err(restored);
            }
            #[cfg(test)]
            ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.set(visits.get().saturating_add(1)));
            index.insert(entry);
        }
        if should_cancel() {
            return Err(index.into_entries());
        }
        Ok(index)
    }

    fn components(path: &Path) -> ComponentKey {
        (folded_components(path), path.to_owned())
    }

    fn insert(&mut self, path: T) -> bool {
        let key = Self::components(path.path());
        if self.by_components.contains_key(&key) {
            return false;
        }
        let order = self.next_order;
        self.next_order = self.next_order.saturating_add(1);
        self.by_components.insert(key, order);
        self.by_order.insert(order, path);
        true
    }

    fn replace_subtree<C>(
        &mut self,
        subtree_root: &Path,
        replacements: Vec<T>,
        should_cancel: &C,
    ) -> Result<bool>
    where
        C: Fn() -> bool,
    {
        let before_len = self.by_order.len();
        let prefix = folded_components(subtree_root);
        let mut aliases = HashMap::new();
        // Regression guard: component keys keep a subtree contiguous in the BTree.
        // Do not replace this range lookup with a scan of every catalog entry.
        let mut removed = Vec::new();
        for (key, order) in self.by_components.range((prefix.clone(), PathBuf::new())..) {
            #[cfg(test)]
            SUBTREE_INDEX_PROBES.with(|visits| visits.set(visits.get().saturating_add(1)));
            if !key.0.starts_with(&prefix) {
                break;
            }
            if should_cancel() {
                anyhow::bail!("superseded");
            }
            if !key.1.starts_with(subtree_root) {
                let Some(candidate) = key.1.ancestors().nth(key.0.len() - prefix.len()) else {
                    continue;
                };
                if !*aliases.entry(candidate).or_insert_with(|| {
                    same_directory_spelling(candidate, subtree_root, should_cancel)
                }) {
                    continue;
                }
            }
            removed.push((key.clone(), *order));
        }
        if should_cancel() {
            anyhow::bail!("superseded");
        }

        let mut removed_keys = HashSet::with_capacity(removed.len());
        for (key, _) in &removed {
            if should_cancel() {
                anyhow::bail!("superseded");
            }
            removed_keys.insert(key.clone());
        }
        let mut staged_keys = HashSet::new();
        let mut staged_replacements = Vec::new();
        for replacement in replacements {
            if should_cancel() {
                anyhow::bail!("superseded");
            }
            let key = Self::components(replacement.path());
            let exists_outside_subtree =
                self.by_components.contains_key(&key) && !removed_keys.contains(&key);
            if !exists_outside_subtree && staged_keys.insert(key.clone()) {
                staged_replacements.push((key, replacement));
            }
        }

        let original_next_order = self.next_order;
        let mut deleted = Vec::with_capacity(removed.len());
        for (key, order) in removed {
            if should_cancel() {
                self.restore_replacement(deleted, Vec::new(), original_next_order);
                anyhow::bail!("superseded");
            }
            self.by_components.remove(&key);
            let path = self
                .by_order
                .remove(&order)
                .expect("component and order indexes stay aligned");
            deleted.push((key, order, path));
            #[cfg(test)]
            REPLACEMENT_MUTATION_VISITS.with(|visits| visits.set(visits.get().saturating_add(1)));
        }

        let mut inserted = Vec::with_capacity(staged_replacements.len());
        for (key, replacement) in staged_replacements {
            if should_cancel() {
                self.restore_replacement(deleted, inserted, original_next_order);
                anyhow::bail!("superseded");
            }
            let order = self.next_order;
            self.next_order = self.next_order.saturating_add(1);
            self.by_components.insert(key.clone(), order);
            self.by_order.insert(order, replacement);
            inserted.push((key, order));
            #[cfg(test)]
            REPLACEMENT_MUTATION_VISITS.with(|visits| visits.set(visits.get().saturating_add(1)));
        }
        if should_cancel() {
            self.restore_replacement(deleted, inserted, original_next_order);
            anyhow::bail!("superseded");
        }
        Ok(before_len != self.by_order.len() || !inserted.is_empty())
    }

    fn restore_replacement(
        &mut self,
        deleted: Vec<(ComponentKey, u64, T)>,
        inserted: Vec<(ComponentKey, u64)>,
        original_next_order: u64,
    ) {
        for (key, order) in inserted {
            self.by_components.remove(&key);
            self.by_order.remove(&order);
        }
        for (key, order, path) in deleted {
            self.by_components.insert(key, order);
            self.by_order.insert(order, path);
        }
        self.next_order = original_next_order;
    }

    fn into_entries(self) -> Vec<T> {
        self.by_order.into_values().collect()
    }
}

pub(super) fn apply_nested_filelist_overrides<C, T: HierarchyEntry>(
    root_filelist: &Path,
    root: &Path,
    root_modified: Option<SystemTime>,
    entries: &mut Vec<T>,
    selection: &FileListSelection,
    max_depth: MaxDepth,
    should_cancel: &C,
) -> Result<bool>
where
    C: Fn() -> bool,
{
    type PendingFileList = (Reverse<usize>, u64, PathBuf);

    let mut changed = false;
    let mut discovered = HashSet::new();
    let mut pending: std::collections::BinaryHeap<PendingFileList> =
        std::collections::BinaryHeap::new();
    let mut pending_seq = 0u64;
    enqueue_nested_filelists_from_entries(
        selection.discovery_paths(entries),
        root_filelist,
        root,
        &mut discovered,
        &mut pending,
        &mut pending_seq,
        should_cancel,
    )?;
    if pending.is_empty() {
        return Ok(false);
    }

    let root_times = ActiveList::read(root_filelist, root_modified, selection, should_cancel)?;
    let mut active_lists = ActiveLists::new();
    active_lists.insert(
        folded_components(root),
        vec![(root.to_path_buf(), root_times)],
    );
    let mut indexed_entries = None;
    let mut disjoint = None;
    let processing_result = (|| -> Result<()> {
        while let Some((_depth, _seq, child_filelist)) = pending.pop() {
            if should_cancel() {
                anyhow::bail!("superseded");
            }
            let Some(child_root) = child_filelist.parent().map(Path::to_path_buf) else {
                continue;
            };
            let (active_modified, managed) =
                nearest_active_list(&child_root, root, &active_lists, should_cancel);
            let child_modified = filelist_modified_time(&child_filelist);
            if !is_filelist_newer(child_modified, active_modified) {
                continue;
            }
            if managed
                && (!regular_descendant(root, &child_filelist, should_cancel)
                    || preferred_peer_exists(&child_filelist, child_modified, &discovered))
            {
                continue;
            }
            let mut child_entries = Vec::new();
            let mut child_selection = FileListSelection::hierarchy(selection.kinds);
            child_selection.managed_child = managed;
            let canceled = std::cell::Cell::new(false);
            let child_result = super::filelist_reader::read_stream(
                &child_filelist,
                root,
                &mut child_selection,
                max_depth,
                None,
                || {
                    if should_cancel() {
                        canceled.set(true);
                    }
                    canceled.get()
                },
                |row| row.collect_into(&mut child_entries),
            );
            if canceled.get() || should_cancel() {
                anyhow::bail!("superseded");
            }
            if let Err(error) = child_result {
                if managed {
                    continue;
                }
                return Err(error);
            }
            let mut child_times = ActiveList::read(
                &child_filelist,
                child_modified,
                &child_selection,
                should_cancel,
            )?;
            child_times.managed |= managed;
            enqueue_nested_filelists_from_entries(
                child_selection.discovery_paths(&child_entries),
                &child_filelist,
                root,
                &mut discovered,
                &mut pending,
                &mut pending_seq,
                should_cancel,
            )?;
            // Build only after an accepted child parses. Only a reader-produced
            // full selection has unique rows and includes its own list references.
            if indexed_entries.is_none()
                && disjoint.is_none()
                && selection.header.is_some()
                && selection.kinds == (true, true)
            {
                let dirs = std::iter::once(child_root.as_path())
                    .chain(pending.iter().filter_map(|(_, _, path)| path.parent()));
                disjoint = Disjoint::build(entries, root, dirs, should_cancel)?;
            }
            let applied = match &mut disjoint {
                Some(index) => {
                    index.try_replace(root, &child_root, &mut child_entries, should_cancel)?
                }
                None => false,
            };
            if applied {
                changed = true;
            } else {
                if let Some(index) = disjoint.take() {
                    index.finish(entries, should_cancel)?;
                }
                if indexed_entries.is_none() {
                    let source_entries = std::mem::take(entries);
                    indexed_entries = match OrderedPathIndex::from_entries_cancellable(
                        source_entries,
                        should_cancel,
                    ) {
                        Ok(index) => Some(index),
                        Err(restored) => {
                            *entries = restored;
                            anyhow::bail!("superseded");
                        }
                    };
                }
                changed |= indexed_entries
                    .as_mut()
                    .expect("accepted child initializes the index")
                    .replace_subtree(&child_root, child_entries, should_cancel)?;
            }
            active_lists
                .entry(folded_components(&child_root))
                .or_default()
                .push((child_root, child_times));
        }
        Ok(())
    })();
    if let Some(indexed_entries) = indexed_entries {
        *entries = indexed_entries.into_entries();
    }
    processing_result?;
    if let Some(index) = disjoint {
        index.finish(entries, should_cancel)?;
    }
    Ok(changed)
}

fn enqueue_nested_filelists_from_entries<'a>(
    entries: impl IntoIterator<Item = &'a Path>,
    referring_filelist: &Path,
    root: &Path,
    discovered: &mut HashSet<PathBuf>,
    pending: &mut std::collections::BinaryHeap<(Reverse<usize>, u64, PathBuf)>,
    pending_seq: &mut u64,
    should_cancel: &impl Fn() -> bool,
) -> Result<()> {
    let parent = referring_filelist.parent().unwrap_or(root);
    for path in entries {
        if should_cancel() {
            anyhow::bail!("superseded");
        }
        let Some(path) = resolve_child(path, parent, root, should_cancel) else {
            continue;
        };
        if discovered.insert(path.clone()) {
            let depth = path_depth_from_root(&path, root).unwrap_or(usize::MAX);
            pending.push((Reverse(depth), *pending_seq, path));
            *pending_seq = pending_seq.saturating_add(1);
        }
    }
    Ok(())
}

// Only the explicit reference grants discovery in this child directory.
// A format switch may leave the old name in the parent. Never delegate to
// an unrelated same-name file or follow a link to an implicit replacement.
pub(super) fn resolve_child(
    reference: &Path,
    parent: &Path,
    root: &Path,
    cancel: &impl Fn() -> bool,
) -> Option<PathBuf> {
    use super::filelist_cache::{standalone, CACHE_NAME};
    // A sibling spelling remains searchable, but cannot replace the
    // referring list's subtree, including at deeper levels.
    if !super::hierarchy_name_supported(reference)
        || reference.parent() == Some(parent)
        || !reference.starts_with(root)
        || reference
            .strip_prefix(parent)
            .ok()?
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return None;
    }
    let binary = super::is_cache_list(reference);
    if !binary && reference.is_file() {
        return Some(reference.to_owned());
    }
    let cache = reference.with_file_name(CACHE_NAME);
    let exists = |path: &Path| match path.symlink_metadata() {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    };
    if !binary && exists(reference)? {
        return None;
    }
    let has_cache = exists(&cache)?;
    if has_cache {
        if !regular_descendant(root, &cache, cancel) || !standalone(&cache) {
            return None;
        }
    } else if !binary {
        return None;
    }
    for name in ["FileList.txt", "filelist.txt"] {
        if cancel() {
            return None;
        }
        let text = reference.with_file_name(name);
        if exists(&text)? {
            return regular_descendant(root, &text, cancel).then_some(text);
        }
    }
    has_cache.then_some(cache)
}

fn path_depth_from_root(path: &Path, root: &Path) -> Option<usize> {
    path.parent()
        .and_then(|parent| parent.strip_prefix(root).ok())
        .map(|rel| rel.components().count())
}

// Only explicitly discovered peers compete. On a tie prefer FileList.txt,
// matching the refresh scan even on case-sensitive volumes.
fn preferred_peer_exists(
    path: &Path,
    modified: Option<SystemTime>,
    discovered: &HashSet<PathBuf>,
) -> bool {
    let lower = path.file_name().is_some_and(|name| name == "filelist.txt");
    let peer = path.with_file_name(if lower {
        "FileList.txt"
    } else {
        "filelist.txt"
    });
    discovered.contains(&peer)
        && filelist_modified_time(&peer)
            .is_some_and(|time| Some(time) > modified || (Some(time) == modified && lower))
}

fn regular_descendant(root: &Path, path: &Path, cancel: &impl Fn() -> bool) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_owned();
    for component in relative.components() {
        if cancel() {
            return false;
        }
        current.push(component);
        let Ok(metadata) = std::fs::symlink_metadata(&current) else {
            return false;
        };
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0 {
            return false;
        }
        if metadata.is_symlink() || (current == path && !metadata.is_file()) {
            return false;
        }
    }
    true
}

struct ActiveList {
    managed: bool,
    saved: Option<SystemTime>,
    children: Option<SystemTime>,
}

impl ActiveList {
    fn read(
        path: &Path,
        saved: Option<SystemTime>,
        selection: &FileListSelection,
        cancel: &impl Fn() -> bool,
    ) -> Result<Self> {
        let (children, managed) = match &selection.header {
            Some(header) => super::auto::hierarchy_policy(header.as_slice(), saved),
            // Public apply-only callers supply paths instead of a reader.
            None if super::is_cache_list(path) => {
                let header = super::filelist_cache::standalone_header(path, cancel)?;
                super::auto::hierarchy_policy(header.as_slice(), saved)
            }
            None => std::fs::File::open(path)
                .and_then(|file| super::auto::hierarchy_policy(file, saved)),
        }
        .unwrap_or((saved, false));
        Ok(Self {
            saved,
            children,
            managed,
        })
    }
}

type ActiveLists = HashMap<Vec<OsString>, Vec<(PathBuf, ActiveList)>>;

fn nearest_active_list(
    subtree_root: &Path,
    root: &Path,
    active_lists: &ActiveLists,
    should_cancel: &impl Fn() -> bool,
) -> (Option<SystemTime>, bool) {
    let mut key = folded_components(subtree_root);
    for path in subtree_root.ancestors() {
        if let Some(found) = active_lists.get(&key) {
            // A differently cased grandchild must not bypass the timestamp
            // of a newer parent loaded through another spelling.
            for (active, modified) in found.iter().rev() {
                if path == active || same_directory_spelling(path, active, should_cancel) {
                    // Two spellings in one folder compete by actual save time.
                    return (
                        if path == subtree_root {
                            modified.saved
                        } else {
                            modified.children
                        },
                        modified.managed,
                    );
                }
            }
        }
        if path == root {
            break;
        }
        key.pop();
    }
    (None, false)
}

fn is_filelist_newer(candidate: Option<SystemTime>, baseline: Option<SystemTime>) -> bool {
    match (candidate, baseline) {
        (Some(lhs), Some(rhs)) => lhs > rhs,
        (Some(_), None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod alignment_tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, UNIX_EPOCH};

    fn test_root(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "flistwalker-filelist-hierarchy-{name}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn alignment_nested_discovery_cancels_without_a_child_filelist() {
        let root = Path::new("root");
        let mut entries = (0..100).map(|i| root.join(format!("file-{i}"))).collect();
        let calls = std::cell::Cell::new(0);
        let result = apply_nested_filelist_overrides(
            &root.join("FileList.txt"),
            root,
            None,
            &mut entries,
            &FileListSelection::new((true, true)),
            MaxDepth::unlimited(),
            &|| {
                calls.set(calls.get() + 1);
                calls.get() >= 3
            },
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn regression_sibling_subtree_replacements_do_not_rescan_the_whole_catalog() {
        let root = Path::new("root");
        let entries = (0..10_000)
            .map(|index| root.join(format!("dir-{index:05}/old.txt")))
            .collect::<Vec<_>>();
        let mut catalog = OrderedPathIndex::from_entries(entries);
        SUBTREE_INDEX_PROBES.with(|visits| visits.set(0));
        for ordinal in 0..100 {
            let subtree = root.join(format!("dir-{ordinal:05}"));
            catalog
                .replace_subtree(&subtree, vec![subtree.join("replacement.txt")], &|| false)
                .expect("replace subtree");
        }

        let entries = catalog.into_entries();
        assert_eq!(entries.len(), 10_000);
        assert!(
            SUBTREE_INDEX_PROBES.with(|visits| visits.get()) < 50_000,
            "each sibling override must touch its subtree instead of every catalog entry"
        );
    }

    #[test]
    fn regression_ordered_subtree_replacement_preserves_append_order_and_deduplication() {
        let root = Path::new("root");
        let outside = root.join("outside.txt");
        let mut catalog = OrderedPathIndex::from_entries(vec![
            root.join("a/old.txt"),
            root.join("b/old.txt"),
            outside.clone(),
        ]);

        assert!(catalog
            .replace_subtree(
                &root.join("a"),
                vec![root.join("a/new.txt"), outside.clone()],
                &|| false,
            )
            .expect("replace a"));
        assert!(catalog
            .replace_subtree(&root.join("b"), vec![root.join("b/new.txt")], &|| false,)
            .expect("replace b"));

        assert_eq!(
            catalog.into_entries(),
            vec![outside, root.join("a/new.txt"), root.join("b/new.txt")]
        );
    }

    #[test]
    fn regression_component_prefix_does_not_remove_similarly_named_sibling() {
        let root = Path::new("root");
        let sibling = root.join("a-file/keep.txt");
        let mut catalog =
            OrderedPathIndex::from_entries(vec![root.join("a/old.txt"), sibling.clone()]);

        catalog
            .replace_subtree(&root.join("a"), vec![root.join("a/new.txt")], &|| false)
            .expect("replace subtree");

        assert_eq!(
            catalog.into_entries(),
            vec![sibling, root.join("a/new.txt")]
        );
    }

    #[test]
    fn regression_older_child_filelist_does_not_build_the_catalog_index() {
        let root = test_root("older-child");
        let child_root = root.join("child");
        fs::create_dir_all(&child_root).expect("create child dir");
        let root_filelist = root.join("FileList.txt");
        let child_filelist = child_root.join("FileList.txt");
        fs::write(&root_filelist, "child/FileList.txt\n").expect("write root filelist");
        fs::write(&child_filelist, "replacement.txt\n").expect("write child filelist");
        let mut entries = vec![child_filelist.clone()];
        entries.extend((0..10_000).map(|index| root.join(format!("item-{index:05}.txt"))));
        let before = entries.clone();
        ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.set(0));

        let changed = apply_nested_filelist_overrides(
            &root_filelist,
            &root,
            Some(SystemTime::now() + Duration::from_secs(60)),
            &mut entries,
            &FileListSelection::new((true, true)),
            MaxDepth::unlimited(),
            &|| false,
        )
        .expect("ignore older child filelist");

        assert!(!changed);
        assert_eq!(entries, before);
        assert_eq!(ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.get()), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn regression_cancel_during_index_build_restores_caller_entries() {
        let root = test_root("cancel-build");
        let child_root = root.join("child");
        fs::create_dir_all(&child_root).expect("create child dir");
        let root_filelist = root.join("FileList.txt");
        let child_filelist = child_root.join("FileList.txt");
        fs::write(&root_filelist, "child/FileList.txt\n").expect("write root filelist");
        fs::write(&child_filelist, "replacement.txt\n").expect("write child filelist");
        let mut entries = vec![child_filelist];
        entries.extend((0..10_000).map(|index| root.join(format!("item-{index:05}.txt"))));
        let before = entries.clone();
        ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.set(0));

        let result = apply_nested_filelist_overrides(
            &root_filelist,
            &root,
            Some(UNIX_EPOCH),
            &mut entries,
            &FileListSelection::new((true, true)),
            MaxDepth::unlimited(),
            &|| ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.get()) >= 64,
        );

        assert!(result.is_err());
        assert_eq!(entries, before);
        let visits = ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.get());
        assert!((64..10_000).contains(&visits), "build visits: {visits}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn regression_cancel_during_subtree_mutation_restores_caller_entries() {
        let root = test_root("cancel-mutation");
        let child_root = root.join("child");
        fs::create_dir_all(&child_root).expect("create child dir");
        let root_filelist = root.join("FileList.txt");
        let child_filelist = child_root.join("FileList.txt");
        fs::write(&root_filelist, "child/FileList.txt\n").expect("write root filelist");
        let replacement_text = (0..1_000)
            .map(|index| format!("new-{index:04}.txt"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&child_filelist, replacement_text).expect("write child filelist");
        let mut entries = vec![child_filelist];
        entries.extend((0..1_000).map(|index| child_root.join(format!("old-{index:04}.txt"))));
        entries.push(root.join("outside.txt"));
        let before = entries.clone();
        REPLACEMENT_MUTATION_VISITS.with(|visits| visits.set(0));

        let result = apply_nested_filelist_overrides(
            &root_filelist,
            &root,
            Some(UNIX_EPOCH),
            &mut entries,
            &FileListSelection::new((true, true)),
            MaxDepth::unlimited(),
            &|| REPLACEMENT_MUTATION_VISITS.with(|visits| visits.get()) >= 64,
        );

        assert!(result.is_err());
        assert_eq!(entries, before);
        assert_eq!(REPLACEMENT_MUTATION_VISITS.with(|visits| visits.get()), 64);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn regression_nested_sibling_overrides_bound_end_to_end_index_visits() {
        let root = test_root("sibling-end-to-end");
        fs::create_dir_all(&root).expect("create root dir");
        let root_filelist = root.join("FileList.txt");
        fs::write(&root_filelist, "root\n").expect("write root filelist");
        let mut entries = Vec::with_capacity(10_100);
        for ordinal in 0..100 {
            let child_root = root.join(format!("dir-{ordinal:05}"));
            fs::create_dir_all(&child_root).expect("create child dir");
            let child_filelist = child_root.join("FileList.txt");
            fs::write(&child_filelist, "replacement.txt\n").expect("write child filelist");
            entries.push(child_filelist);
            entries.push(child_root.join("old.txt"));
        }
        entries.extend((100..10_000).map(|ordinal| root.join(format!("dir-{ordinal:05}/old.txt"))));
        SUBTREE_INDEX_PROBES.with(|visits| visits.set(0));
        ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.set(0));

        let changed = apply_nested_filelist_overrides(
            &root_filelist,
            &root,
            Some(UNIX_EPOCH),
            &mut entries,
            &FileListSelection::new((true, true)),
            MaxDepth::unlimited(),
            &|| false,
        )
        .expect("apply sibling overrides");

        assert!(changed);
        assert_eq!(entries.len(), 10_000);
        assert_eq!(
            ORDERED_INDEX_BUILD_VISITS.with(|visits| visits.get()),
            10_100
        );
        let probes = SUBTREE_INDEX_PROBES.with(|visits| visits.get());
        assert!(probes < 50_000, "subtree index probes: {probes}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn tc_161_nested_list_cannot_delegate_to_a_sibling_spelling() {
    let tmp = super::tests::TempDir::new("nested-case");
    let root = tmp.path();
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let alias = sub.join("filelist.txt");
    std::fs::write(&alias, "B.txt\n").unwrap();
    let mut pending = std::collections::BinaryHeap::new();
    enqueue_nested_filelists_from_entries(
        [alias.as_path()],
        &sub.join("FileList.txt"),
        root,
        &mut HashSet::new(),
        &mut pending,
        &mut 0,
        &|| false,
    )
    .unwrap();
    assert!(pending.is_empty());
}

#[test]
fn tc_161_parent_traversal_never_delegates_to_another_list() {
    let tmp = super::tests::TempDir::new("nested-case");
    let root = tmp.path();
    let sub = root.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let alias = sub.join("../FileList.txt");
    std::fs::write(&alias, "B.txt\n").unwrap();
    let mut pending = std::collections::BinaryHeap::new();
    enqueue_nested_filelists_from_entries(
        [alias.as_path()],
        &sub.join("FileList.txt"),
        root,
        &mut HashSet::new(),
        &mut pending,
        &mut 0,
        &|| false,
    )
    .unwrap();
    assert!(pending.is_empty());
}

#[cfg(test)]
mod reader_overrides {
    use super::*;
    use crate::indexer::tests::TempDir;
    use std::fs;
    use std::time::UNIX_EPOCH;

    fn streamed(root: &Path, text: &str) -> (Vec<PathBuf>, FileListSelection) {
        let list = root.join("FileList.txt");
        fs::write(&list, text).unwrap();
        let mut entries = Vec::new();
        let selection = FileListSelection::stream_hierarchy_level(
            &list,
            root,
            (true, true),
            MaxDepth::unlimited(),
            || false,
            |row| row.collect_into(&mut entries),
        )
        .unwrap();
        (entries, selection)
    }

    #[test]
    fn tc_161_disjoint_reader_reuses_only_decided_folders() {
        let tmp = TempDir::new("disjoint");
        let root = tmp.path();
        for dir in ["a", "b", "deep/子"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("FileList.txt"), "new\nnew\n").unwrap();
        }
        let mut text = String::from("other\na\nb\nabc/keep\ndeep/keep\ndeep/子\na/FileList.txt\nb/FileList.txt\ndeep/子/FileList.txt\n");
        for i in 0..1000 {
            text.push_str(&format!("a/old-{i}\n"));
        }
        text.push_str("kept/first\nkept/second\nb/old\nkept/last\n");
        let (mut entries, selection) = streamed(root, &text);
        ORDERED_INDEX_BUILD_VISITS.set(0);
        TARGET_LOOKUPS.set(0);
        assert!(apply_nested_filelist_overrides(
            &root.join("FileList.txt"),
            root,
            Some(UNIX_EPOCH),
            &mut entries,
            &selection,
            MaxDepth::unlimited(),
            &|| false,
        )
        .unwrap());
        assert_eq!(
            entries,
            [
                "other",
                "abc/keep",
                "deep/keep",
                "kept/first",
                "kept/second",
                "kept/last",
                "b/new",
                "a/new",
                "deep/子/new"
            ]
            .map(|p| root.join(p))
        );
        assert_eq!(ORDERED_INDEX_BUILD_VISITS.get(), 0);
        assert!((1..20).contains(&TARGET_LOOKUPS.get()));
    }

    #[test]
    fn tc_161_disjoint_then_grandchild_preserves_committed_siblings() {
        let tmp = TempDir::new("later-overlap");
        let root = tmp.path();
        fs::create_dir_all(root.join("a/sub")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        let a = root.join("a/FileList.txt");
        fs::write(&a, "sub/FileList.txt\nsub/old\na-new\n").unwrap();
        fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(UNIX_EPOCH + std::time::Duration::from_secs(60))
            .unwrap();
        fs::write(root.join("a/sub/FileList.txt"), "sub-new\n").unwrap();
        fs::write(root.join("b/FileList.txt"), "b-new\n").unwrap();
        let (mut entries, selection) =
            streamed(root, "a/FileList.txt\nb/FileList.txt\nkeep\na/old\nb/old\n");
        apply_nested_filelist_overrides(
            &root.join("FileList.txt"),
            root,
            Some(UNIX_EPOCH),
            &mut entries,
            &selection,
            MaxDepth::unlimited(),
            &|| false,
        )
        .unwrap();
        assert_eq!(
            entries,
            ["keep", "b/b-new", "a/a-new", "a/sub/sub-new"].map(|p| root.join(p))
        );
    }
}

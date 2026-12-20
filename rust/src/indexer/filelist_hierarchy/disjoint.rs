//! A reader has already deduplicated each level. Independent subtrees can
//! therefore share one parent classification and a single stable compaction.
use super::{fold_name, HierarchyEntry};
use anyhow::{ensure, Result};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Component, Components, Path, PathBuf};

// Flat storage also bounds stack use for deeply nested paths. Node zero is
// the root and doubles as the owner of rows outside every target.
#[derive(Default)]
struct Node {
    children: HashMap<OsString, usize>,
    target: Option<PathBuf>,
    replaced: bool,
}

struct Targets(Vec<Node>);

// Keep the original parser state. Re-parsing the suffix as a path can
// introduce a drive prefix or change verbatim separator rules on Windows.
fn components_below<'a>(path: &'a Path, root: &Path) -> Option<Components<'a>> {
    let mut parts = path.components();
    for base in root.components() {
        if parts.next()? != base {
            return None;
        }
    }
    Some(parts)
}

impl Targets {
    fn insert(&mut self, root: &Path, dir: &Path) -> Option<()> {
        let mut node = 0;
        for component in components_below(dir, root)? {
            if self.0[node].target.is_some() {
                return None;
            }
            let next = self.0.len();
            node = *self.0[node]
                .children
                .entry(fold_name(component.as_os_str()).into_owned())
                .or_insert(next);
            if node == next {
                self.0.push(Node::default());
            }
        }
        let leaf = &mut self.0[node];
        if node == 0 || !leaf.children.is_empty() || leaf.target.is_some() {
            return None;
        }
        leaf.target = Some(dir.to_owned());
        Some(())
    }

    // A decision made before the final component applies to all siblings.
    // Folded-only matches need the ordered index's directory identity checks.
    fn classify(&self, root: &Path, path: &Path) -> Option<(usize, bool)> {
        let mut node = 0;
        let mut parts = components_below(path, root)?;
        while let Some(part) = parts.next() {
            let key = fold_name(part.as_os_str());
            let siblings_match = !parts.as_path().as_os_str().is_empty();
            let Some(&next) = self.0[node].children.get(&*key) else {
                return Some((0, siblings_match));
            };
            node = next;
            if let Some(target) = &self.0[node].target {
                return path.starts_with(target).then_some((node, siblings_match));
            }
        }
        Some((0, false))
    }
}

pub(super) struct Disjoint<T> {
    targets: Targets,
    owners: Vec<u32>,
    appended: Vec<T>,
}

impl<T: HierarchyEntry> Disjoint<T> {
    pub(super) fn build<'a>(
        entries: &[T],
        root: &Path,
        dirs: impl Iterator<Item = &'a Path>,
        cancel: &impl Fn() -> bool,
    ) -> Result<Option<Self>> {
        let mut targets = Targets(vec![Node::default()]);
        for dir in dirs {
            ensure!(!cancel(), "superseded");
            if targets.insert(root, dir).is_none() {
                return Ok(None);
            }
        }
        if targets.0.len() > u32::MAX as usize {
            return Ok(None);
        }
        let mut owners = Vec::with_capacity(entries.len());
        let mut last_parent = None;
        let mut last_owner = 0;
        for entry in entries {
            ensure!(!cancel(), "superseded");
            let path = entry.path();
            let parent = path.parent().map(Path::as_os_str);
            if last_parent.is_some() && last_parent == parent {
                owners.push(last_owner);
                continue;
            }
            #[cfg(test)]
            super::TARGET_LOOKUPS.set(super::TARGET_LOOKUPS.get() + 1);
            let Some((owner, reusable)) = targets.classify(root, path) else {
                return Ok(None);
            };
            last_parent = if reusable { parent } else { None };
            last_owner = owner as u32;
            owners.push(last_owner);
        }
        Ok(Some(Self {
            targets,
            owners,
            appended: Vec::new(),
        }))
    }

    // Later discoveries (e.g. grandchildren) and paths outside the child
    // require the general replacement and cross-list deduplication rules.
    pub(super) fn try_replace(
        &mut self,
        root: &Path,
        dir: &Path,
        rows: &mut Vec<T>,
        cancel: &impl Fn() -> bool,
    ) -> Result<bool> {
        let Some((owner, _)) = self.targets.classify(root, dir) else {
            return Ok(false);
        };
        let node = &mut self.targets.0[owner];
        if node.replaced || node.target.as_deref() != Some(dir) {
            return Ok(false);
        }
        for row in rows.iter() {
            ensure!(!cancel(), "superseded");
            let Some(mut relative) = components_below(row.path(), dir) else {
                return Ok(false);
            };
            if relative.any(|c| c == Component::ParentDir) {
                return Ok(false);
            }
        }
        ensure!(!cancel(), "superseded");
        node.replaced = true;
        self.appended.append(rows);
        Ok(true)
    }

    // Move survivors forward in order. The owner array records exactly which
    // swaps to undo if cancellation wins before the final truncate.
    pub(super) fn finish(self, entries: &mut Vec<T>, cancel: &impl Fn() -> bool) -> Result<()> {
        let keep = |i: usize| !self.targets.0[self.owners[i] as usize].replaced;
        let mut kept = 0;
        for i in 0..=entries.len() {
            if cancel() {
                for j in (0..i).rev() {
                    if keep(j) {
                        kept -= 1;
                        entries.swap(kept, j);
                    }
                }
                anyhow::bail!("superseded");
            }
            if i < entries.len() && keep(i) {
                entries.swap(kept, i);
                kept += 1;
            }
        }
        entries.truncate(kept);
        entries.extend(self.appended);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_161_disjoint_keeps_drive_like_names_in_their_original_context() {
        // "x:stream" is one component here. Parsing it as a standalone
        // Windows path would split off a drive prefix and enable sibling reuse.
        let stream = if cfg!(windows) {
            Path::new(r"\\?\C:\r\x:stream")
        } else {
            Path::new("/r/x:stream")
        };
        let root = stream.parent().unwrap();
        let dir = root.join("a");
        let mut rows = vec![stream.to_owned(), dir.clone(), dir.join("FileList.txt")];
        let mut index = Disjoint::build(&rows, root, [dir.as_path()].into_iter(), &|| false)
            .unwrap()
            .unwrap();
        assert!(index
            .try_replace(root, &dir, &mut vec![dir.join("new")], &|| false)
            .unwrap());
        index.finish(&mut rows, &|| false).unwrap();
        assert_eq!(rows, [stream.to_owned(), dir.join("new")]);
    }

    #[test]
    fn tc_161_disjoint_cancel_restores_every_compaction_prefix() {
        let root = Path::new("root");
        let dir = root.join("a");
        let original = [
            "a",
            "x",
            "a/old",
            "y",
            "z",
            "a/FileList.txt",
            "b/FileList.txt",
        ]
        .map(|p| root.join(p))
        .to_vec();
        for stop in 0..=original.len() {
            let mut entries = original.clone();
            let mut index = Disjoint::build(&entries, root, [dir.as_path()].into_iter(), &|| false)
                .unwrap()
                .unwrap();
            assert!(index
                .try_replace(root, &dir, &mut vec![dir.join("new")], &|| false)
                .unwrap());
            let calls = std::cell::Cell::new(0);
            assert!(index
                .finish(&mut entries, &|| {
                    let n = calls.get();
                    calls.set(n + 1);
                    n == stop
                })
                .is_err());
            assert_eq!(entries, original, "cancel at {stop}");
        }
    }

    #[test]
    fn tc_161_disjoint_unaccepted_child_stays_and_empty_child_removes_its_subtree() {
        let root = Path::new("root");
        let a = root.join("a");
        let b = root.join("b");
        let mut entries = [
            "a",
            "b",
            "a/FileList.txt",
            "b/FileList.txt",
            "a/old",
            "b/old",
        ]
        .map(|p| root.join(p))
        .to_vec();
        let mut index = Disjoint::build(
            &entries,
            root,
            [a.as_path(), b.as_path()].into_iter(),
            &|| false,
        )
        .unwrap()
        .unwrap();
        assert!(index.try_replace(root, &a, &mut vec![], &|| false).unwrap());
        let mut outside = vec![b.join("new"), a.join("shared")];
        assert!(!index
            .try_replace(root, &b, &mut outside, &|| false)
            .unwrap());
        assert_eq!(outside, [b.join("new"), a.join("shared")]);
        index.finish(&mut entries, &|| false).unwrap();
        assert_eq!(entries, [b.clone(), b.join("FileList.txt"), b.join("old")]);
    }
}

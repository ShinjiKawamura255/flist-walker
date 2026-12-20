use super::{EntryKind, HighlightCacheKey, SortMetadata};
use crate::path_utils::path_key;
use crate::query::{CompiledIgnoreTerms, CompiledQuery, QueryOptions};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct PreviewCacheState {
    entries: HashMap<PathBuf, String>,
    order: VecDeque<PathBuf>,
    total_bytes: usize,
}

#[derive(Default)]
pub(super) struct HighlightCacheState {
    scope_query: String,
    scope_root: PathBuf,
    scope_use_regex: bool,
    scope_ignore_case: bool,
    scope_prefer_relative: bool,
    compiled: Option<Arc<CompiledQuery>>,
    entries: HashMap<HighlightCacheKey, Arc<Vec<u16>>>,
    order: VecDeque<HighlightCacheKey>,
}

#[derive(Default)]
pub(super) struct IgnoreMatcherCacheState {
    pub(super) published: Option<super::active_filter::ignore::Published>,
    scope_terms: std::sync::Weak<crate::ignore_list::IgnoreRules>,
    scope_ignore_case: bool,
    compiled: Option<Arc<CompiledIgnoreTerms>>,
}

#[derive(Default)]
pub(super) struct SortMetadataCacheState {
    entries: HashMap<PathBuf, SortMetadata>,
    order: VecDeque<PathBuf>,
}

#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct EntryKindCacheState {
    pub(super) hints: KindHints,
    pub(super) entries: HashMap<PathBuf, EntryKind>,
}

impl PreviewCacheState {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }

    pub(super) fn get(&self, path: &Path) -> Option<&String> {
        self.entries.get(path)
    }

    pub(super) fn insert_bounded(&mut self, path: PathBuf, preview: String, max_bytes: usize) {
        let new_bytes = preview.len();
        if let Some(old) = self.entries.get(&path) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
        }
        if !self.entries.contains_key(&path) {
            self.order.push_back(path.clone());
        }
        self.entries.insert(path, preview);
        self.total_bytes = self.total_bytes.saturating_add(new_bytes);
        while self.total_bytes > max_bytes {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(evicted) = self.entries.remove(&oldest) {
                    self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
                }
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    pub(super) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn order_len(&self) -> usize {
        self.order.len()
    }

    #[cfg(test)]
    pub(super) fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }
}

impl HighlightCacheState {
    pub(super) fn with_scope_ignore_case(scope_ignore_case: bool) -> Self {
        Self {
            scope_ignore_case,
            ..Self::default()
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub(super) fn matches_scope(
        &self,
        query: &str,
        root: &Path,
        use_regex: bool,
        ignore_case: bool,
        prefer_relative: bool,
    ) -> bool {
        self.scope_query == query
            && path_key(&self.scope_root) == path_key(root)
            && self.scope_use_regex == use_regex
            && self.scope_ignore_case == ignore_case
            && self.scope_prefer_relative == prefer_relative
    }

    pub(super) fn reset_scope(
        &mut self,
        query: String,
        root: PathBuf,
        use_regex: bool,
        ignore_case: bool,
        prefer_relative: bool,
    ) {
        let compiled = CompiledQuery::compile(
            &query,
            QueryOptions {
                use_regex,
                ignore_case,
            },
        )
        .ok()
        .map(Arc::new);
        self.scope_query = query;
        self.scope_root = root;
        self.scope_use_regex = use_regex;
        self.scope_ignore_case = ignore_case;
        self.scope_prefer_relative = prefer_relative;
        self.compiled = compiled;
        self.clear();
    }

    pub(super) fn compiled(&self) -> Option<Arc<CompiledQuery>> {
        self.compiled.as_ref().map(Arc::clone)
    }

    pub(super) fn get(&self, key: &HighlightCacheKey) -> Option<Arc<Vec<u16>>> {
        self.entries.get(key).cloned()
    }

    pub(super) fn insert_bounded(
        &mut self,
        key: HighlightCacheKey,
        positions: Vec<u16>,
        max_entries: usize,
    ) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, Arc::new(positions));
        while self.order.len() > max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }
}

impl IgnoreMatcherCacheState {
    pub(super) fn compiled(
        &mut self,
        terms: &Arc<crate::ignore_list::IgnoreRules>,
        ignore_case: bool,
    ) -> Arc<CompiledIgnoreTerms> {
        if self.compiled.is_none()
            || self.scope_ignore_case != ignore_case
            || self.scope_terms.as_ptr() != Arc::as_ptr(terms)
        {
            self.scope_terms = Arc::downgrade(terms);
            self.scope_ignore_case = ignore_case;
            self.compiled = Some(Arc::new(CompiledIgnoreTerms::from_rules(
                terms,
                ignore_case,
            )));
        }
        Arc::clone(
            self.compiled
                .as_ref()
                .expect("ignore matcher is compiled for the requested scope"),
        )
    }
}

impl SortMetadataCacheState {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    pub(super) fn contains(&self, path: &Path) -> bool {
        self.entries.contains_key(path)
    }

    pub(super) fn get_map(&self) -> &HashMap<PathBuf, SortMetadata> {
        &self.entries
    }

    pub(super) fn insert_bounded(
        &mut self,
        path: PathBuf,
        metadata: SortMetadata,
        max_entries: usize,
    ) {
        match self.entries.entry(path) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                entry.insert(metadata);
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                self.order.push_back(entry.key().clone());
                entry.insert(metadata);
            }
        }
        while self.order.len() > max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn order_len(&self) -> usize {
        self.order.len()
    }

    #[cfg(test)]
    pub(super) fn contains_public(&self, path: &Path) -> bool {
        self.contains(path)
    }
}

// Index into the owned snapshot instead of cloning every FileList path.
// Check the original path after lookup so a collision can only omit a hint.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone))]
pub(super) struct KindHints {
    pub(super) filterable: bool,
    // Typed requests can deliver a live, already narrowed stream. That
    // stream cannot be widened by filtering the local snapshot.
    pub(super) has_resolved: bool,
    // A single resize at ~1.8M paths used to exceed an entire frame.
    // Route by the existing randomized path digest, without storing paths twice.
    // Allocate the directory only for tabs that actually receive hints.
    rows: Vec<nohash_hasher::IntMap<u64, u32>>,
    count: usize,
}
impl KindHints {
    // Reuse the randomized digest directly in each map. Select the shard
    // from the middle so the map still has well distributed low/high bits.
    fn shard(key: u64) -> usize {
        ((key >> 32) & 0xff) as usize
    }

    pub(super) fn can_filter(&self) -> bool {
        self.filterable && !self.has_resolved
    }

    pub(super) fn len(&self) -> usize {
        self.count
    }
    pub(super) fn observe(&mut self, path: &Path, row: usize, kind: EntryKind) {
        if !kind.needs_resolution() {
            self.has_resolved |= kind.is_dir.is_some();
            return;
        }
        self.filterable |= kind.snapshot_is_dir().is_some();
        self.insert_key(Self::key(path), row);
    }
    pub(super) fn key(path: &Path) -> u64 {
        use std::hash::BuildHasher;
        static HASH: std::sync::LazyLock<std::hash::RandomState> =
            std::sync::LazyLock::new(Default::default);
        HASH.hash_one(path)
    }
    pub(super) fn insert_key(&mut self, key: u64, row: usize) {
        if let Ok(i) = u32::try_from(row) {
            if self.rows.is_empty() {
                self.rows.resize_with(256, Default::default);
            }
            if self.rows[Self::shard(key)].insert(key, i).is_none() {
                self.count += 1;
            }
        }
    }
    pub(super) fn get(&self, path: &Path, entries: &[crate::entry::Entry]) -> Option<EntryKind> {
        self.get_split(path, &[], entries)
    }
    pub(super) fn get_split(
        &self,
        path: &Path,
        prefix: &[crate::entry::Entry],
        entries: &[crate::entry::Entry],
    ) -> Option<EntryKind> {
        let key = Self::key(path);
        let i = *self.rows.get(Self::shard(key))?.get(&key)? as usize;
        let entry = if i < prefix.len() {
            &prefix[i]
        } else {
            entries.get(i - prefix.len())?
        };
        (entry.path() == path)
            .then_some(entry.kind)
            .flatten()
            .filter(|k| k.needs_resolution())
    }
}
impl EntryKindCacheState {
    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.hints = KindHints::default();
        self.entries.clear();
    }

    pub(super) fn get(&self, path: &Path) -> Option<EntryKind> {
        self.entries.get(path).copied()
    }

    pub(super) fn set(&mut self, path: PathBuf, kind: EntryKind) {
        self.entries.insert(path, kind);
    }
}

#[cfg(test)]
impl KindHints {
    fn largest_hint_table(&self) -> usize {
        self.rows.iter().map(HashMap::len).max().unwrap_or_default()
    }
}

#[test]
fn tc_151_filelist_progress_avoids_whole_index_hint_growth() {
    let mut hints = KindHints::default();
    let file = EntryKind::filelist_hint(1).unwrap();
    let dir = EntryKind::filelist_hint(2).unwrap();
    let mut entries = Vec::new();
    for row in 0..100_000 {
        let path = PathBuf::from(format!("folder/item{row}"));
        hints.observe(&path, row, file);
        entries.push(crate::entry::Entry::new(path, Some(file)));
    }
    let path = entries[1].path.clone();
    hints.observe(&path, entries.len(), dir);
    entries.push(crate::entry::Entry::new(path.clone(), Some(dir)));
    assert_eq!(hints.len(), 100_000);
    let (prefix, tail) = entries.split_at(50_000);
    assert_eq!(hints.get_split(&path, prefix, tail), Some(dir));
    assert_eq!(
        hints.get_split(entries[123].path(), prefix, tail),
        Some(file)
    );
    assert_eq!(hints.get_split(&path, prefix, &[]), None);
    assert!(
        hints.largest_hint_table() < 1024,
        "one growth could rehash {} hints",
        hints.largest_hint_table()
    );
}

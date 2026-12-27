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

// Limit retained state to the last directory and its parent in this batch.
// Siblings share both levels. Files in adjacent subdirectories still share
// the upper level, even when every file has a different immediate parent.
#[derive(Default)]
pub(super) struct HintKeys<'a> {
    parent: HintPrefix<'a>,
    ancestor: HintPrefix<'a>,
}

type HintPrefix<'a> = Option<(&'a Path, std::hash::DefaultHasher)>;

impl<'a> HintKeys<'a> {
    fn extend(
        prefix: &mut HintPrefix<'a>,
        path: &'a Path,
        start: impl FnOnce(&'a Path) -> std::hash::DefaultHasher,
    ) -> std::hash::DefaultHasher {
        use std::hash::Hash;

        let mut components = path.components();
        let Some(std::path::Component::Normal(name)) = components.next_back() else {
            return HintKeys::start(path);
        };
        let parent = components.as_path();
        let mut hash = match prefix.as_ref() {
            Some((previous, hash)) if previous.as_os_str() == parent.as_os_str() => hash.clone(),
            _ => {
                let hash = start(parent);
                *prefix = Some((parent, hash.clone()));
                hash
            }
        };
        name.hash(&mut hash);
        hash
    }

    fn start(path: &Path) -> std::hash::DefaultHasher {
        use std::hash::{BuildHasher, Hash};
        static HASH: std::sync::LazyLock<std::hash::RandomState> =
            std::sync::LazyLock::new(Default::default);
        let mut hash = HASH.build_hasher();
        path.has_root().hash(&mut hash);
        path.hash(&mut hash);
        hash
    }

    pub(super) fn key(&mut self, path: &'a Path) -> u64 {
        use std::hash::Hasher;
        Self::extend(&mut self.parent, path, |p| {
            Self::extend(&mut self.ancestor, p, Self::start)
        })
        .finish()
    }
}

// Keep all 64 bits while avoiding alignment padding next to the u32 row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct HintKey([u8; 8]);

impl std::hash::Hash for HintKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(u64::from_ne_bytes(self.0));
    }
}

// The identity hasher requires exactly one integer write per key.
impl nohash_hasher::IsEnabled for HintKey {}

// Index into the owned snapshot instead of cloning every path.
// FileList hints can be omitted on collision. Walker kinds are authoritative.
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
    rows: Vec<nohash_hasher::IntMap<HintKey, u32>>,
    walker_overflow: HashMap<PathBuf, usize>,
    // Resolutions received before a Walker handoff travel with its rows.
    // The GUI keeps a separate map for anything arriving after the handoff.
    walker_resolutions: HashMap<PathBuf, EntryKind>,
    walker_prefix: usize,
    // Strictly increasing runs can index themselves. A small fixed cap
    // bounds the number of binary searches per result on the GUI.
    ordered: Vec<std::ops::Range<usize>>,
    count: usize,
}
impl KindHints {
    pub(super) const MAX_ORDERED_RUNS: usize = 8;
    const BASE_SHARDS: usize = 256;
    const HINTS_PER_SHARD: usize = 3072;

    // Scale the middle 16 bits into the fixed directory; preserve the low
    // and high bits for probing. With 256 shards this selects bits 32..40.
    fn shard(&self, key: u64) -> usize {
        ((key >> 24) as u16 as usize * self.rows.len()) >> 16
    }

    pub(super) fn prepare_filelist_batch(
        &mut self,
        capacity: usize,
        seen: usize,
        additional: usize,
    ) {
        if additional == 0 {
            return;
        }
        if seen == 0 && self.rows.is_empty() {
            // Use only the initial reservation. Never repartition live keys.
            let n = capacity
                .min(crate::indexer::MAX_FILELIST_CACHE_ROWS)
                .div_ceil(Self::HINTS_PER_SHARD);
            self.rows
                .resize_with(n.max(Self::BASE_SHARDS), Default::default);
        }
        let n = self.rows.len();
        if n <= Self::BASE_SHARDS || self.count < seen - seen / 8 {
            return;
        }
        // Once dense hints average 512 per shard, grow one table per 1024
        // more keys. This avoids hundreds of resizes at the same load factor.
        // Repeated keys don't advance the count, and never change routing.
        let cursor = |count: usize| (count.saturating_sub(n * 512) / 1024).min(n);
        let start = cursor(self.count);
        let end = cursor(self.count.saturating_add(additional.min(4096)));
        for shard in &mut self.rows[start..end] {
            let _ = shard.try_reserve(Self::HINTS_PER_SHARD.saturating_sub(shard.len()));
        }
    }

    pub(super) fn can_filter(&self) -> bool {
        self.filterable && !self.has_resolved
    }

    pub(super) fn len(&self) -> usize {
        self.count
            + self.walker_overflow.len()
            + self.walker_resolutions.capacity()
            + self.ordered.iter().map(|run| run.len()).sum::<usize>()
    }

    pub(super) fn extend_ordered(
        &mut self,
        prefix: &[crate::app::Entry],
        entries: &[crate::app::Entry],
        base: usize,
    ) -> bool {
        let end = prefix.len() + entries.len();
        if let Some(last) = self.ordered.last_mut() {
            let local = base - prefix.len();
            if last.end == base
                && entries[..local]
                    .last()
                    .or_else(|| prefix.last())
                    .is_some_and(|prev| prev.path() < entries[local].path())
            {
                last.end = end;
                return true;
            }
        }
        if self.ordered.len() == Self::MAX_ORDERED_RUNS {
            return false;
        }
        self.ordered.push(base..end);
        true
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
        HintKeys::default().key(path)
    }
    fn row_shard(&mut self, key: u64) -> &mut nohash_hasher::IntMap<HintKey, u32> {
        if self.rows.is_empty() {
            self.rows.resize_with(Self::BASE_SHARDS, Default::default);
        }
        let shard = self.shard(key);
        &mut self.rows[shard]
    }
    pub(super) fn insert_key(&mut self, key: u64, row: usize) {
        if let Ok(i) = u32::try_from(row) {
            if self
                .row_shard(key)
                .insert(HintKey(key.to_ne_bytes()), i)
                .is_none()
            {
                self.count += 1;
            }
        }
    }
    // The walker streams individual paths, with no borrowed batch in which
    // to reuse the two parent hash states prepared for FileList frames.
    fn walker_key(path: &Path) -> u64 {
        static HASH: std::sync::LazyLock<std::hash::RandomState> =
            std::sync::LazyLock::new(Default::default);
        #[cfg(windows)]
        {
            Self::walker_key_with(path, &HASH)
        }
        #[cfg(not(windows))]
        {
            use std::hash::BuildHasher;
            HASH.hash_one(path)
        }
    }
    #[cfg(windows)]
    fn walker_key_with(path: &Path, state: &std::hash::RandomState) -> u64 {
        use std::hash::BuildHasher;
        use std::path::{Component, Prefix};

        let raw = path.as_os_str().as_encoded_bytes();
        if !raw.starts_with(br"\\?\") {
            return state.hash_one(path);
        }
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return state.hash_one(path);
        };
        let Prefix::VerbatimDisk(drive) = prefix.kind() else {
            return state.hash_one(path);
        };
        if parts.next() != Some(Component::RootDir) {
            return state.hash_one(path);
        }

        // Verbatim paths preserve dots and forward slashes. Collapse only
        // repeated backslashes and ignore trailing separators.
        let bytes = match raw.get(prefix.as_os_str().len() + 1..) {
            Some(b) if !b.starts_with(b"\\") && !b.ends_with(b"\\") => b,
            _ => parts.as_path().as_os_str().as_encoded_bytes(),
        };
        // Keep this fold branchless so the compiler can vectorize the scan.
        let repeated = bytes
            .iter()
            .zip(bytes.iter().skip(1))
            .fold(0u8, |v, (&a, &b)| v | u8::from((a == b'\\') & (b == b'\\')));
        if repeated != 0 {
            let mut v = bytes.to_vec();
            v.dedup_by(|a, b| *a == b'\\' && *b == b'\\');
            return state.hash_one((drive, v.as_slice()));
        }
        state.hash_one((drive, bytes))
    }
    pub(super) fn observe_walker(&mut self, path: &Path, row: usize) {
        // A finalizer can inherit a partial build. Its initial rows already
        // have stable indices and need no second hash pass.
        if row < self.walker_prefix {
            return;
        }
        if !self.walker_resolutions.is_empty() {
            self.walker_resolutions.remove(path);
        }
        self.walker_prefix = row + 1;
        self.insert_walker(Self::walker_key(path), path, row);
    }
    fn insert_walker(&mut self, key: u64, path: &Path, row: usize) {
        if let Ok(i) = u32::try_from(row) {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                self.row_shard(key).entry(HintKey(key.to_ne_bytes()))
            {
                slot.insert(i);
                self.count += 1;
                return;
            }
        }
        // Preserve the exact path on a digest collision or a row beyond u32.
        self.walker_overflow.insert(path.to_owned(), row);
    }
    pub(super) fn hold_display_kind(&mut self, path: &Path, kind: EntryKind) {
        self.walker_resolutions.insert(path.to_owned(), kind);
    }
    pub(super) fn walker_resolution(&self, path: &Path) -> Option<EntryKind> {
        self.walker_resolutions.get(path).copied()
    }
    pub(super) fn take_walker_rows(&mut self) -> Option<Arc<Self>> {
        if self.walker_prefix == 0 {
            return None;
        }
        // Only the path-to-row index inherits the lifetime of all_entries.
        // Resolutions from a Warm handoff still belong to this tab and epoch.
        let mut rows = std::mem::take(self);
        self.walker_resolutions = std::mem::take(&mut rows.walker_resolutions);
        Some(Arc::new(rows))
    }
    fn hashed_row(&self, key: u64) -> Option<usize> {
        self.rows
            .get(self.shard(key))?
            .get(&HintKey(key.to_ne_bytes()))
            .map(|&row| row as usize)
    }
    pub(super) fn walker_kind(
        &self,
        path: &Path,
        prefix: &[crate::app::Entry],
        entries: &[crate::app::Entry],
    ) -> Option<EntryKind> {
        let row = match self.walker_overflow.get(path) {
            Some(&row) => row,
            None if self.walker_prefix == 0 => return None,
            None => self.hashed_row(Self::walker_key(path))?,
        };
        let entry = if row < prefix.len() {
            &prefix[row]
        } else {
            entries.get(row - prefix.len())?
        };
        (entry.path() == path).then_some(entry.kind).flatten()
    }
    pub(super) fn get(&self, path: &Path, entries: &[crate::app::Entry]) -> Option<EntryKind> {
        self.get_split(path, &[], entries)
    }
    pub(super) fn get_split(
        &self,
        path: &Path,
        prefix: &[crate::app::Entry],
        entries: &[crate::app::Entry],
    ) -> Option<EntryKind> {
        if self.count == 0 && self.ordered.is_empty() {
            return None;
        }
        let get = |i: usize| {
            if i < prefix.len() {
                prefix.get(i)
            } else {
                entries.get(i - prefix.len())
            }
        };
        let hashed = self.hashed_row(Self::key(path));
        // Later duplicates win, whether hashed or in another run. Most
        // runs are disjoint, so reject out-of-range paths at the endpoints.
        for run in self.ordered.iter().rev() {
            if hashed.is_some_and(|i| i >= run.start) {
                break;
            }
            if self.ordered.len() > 1
                && (path < get(run.start)?.path() || path > get(run.end - 1)?.path())
            {
                continue;
            }
            let mut range = run.clone();
            while !range.is_empty() {
                let mid = range.start + range.len() / 2;
                let row = get(mid)?;
                match row.path().cmp(path) {
                    std::cmp::Ordering::Less => range.start = mid + 1,
                    std::cmp::Ordering::Greater => range.end = mid,
                    std::cmp::Ordering::Equal => return row.kind.filter(|k| k.needs_resolution()),
                }
            }
        }
        let entry = get(hashed?)?;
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
        self.entries
            .get(path)
            .copied()
            .or_else(|| self.hints.walker_resolution(path))
    }

    pub(super) fn has_overrides(&self) -> bool {
        !self.entries.is_empty() || !self.hints.walker_resolutions.is_empty()
    }

    pub(super) fn take_walker_hints(&mut self) -> KindHints {
        // Each build hands off its prefix once. Keep subsequent resolutions
        // in entries so they win even after the completed hints return.
        let mut hints = std::mem::take(&mut self.hints);
        debug_assert!(hints.walker_resolutions.is_empty());
        hints.walker_resolutions = std::mem::take(&mut self.entries);
        hints
    }

    pub(super) fn set(&mut self, path: PathBuf, kind: EntryKind) {
        self.entries.insert(path, kind);
    }
}

#[cfg(test)]
impl KindHints {
    pub(super) fn hashed_rows(&self) -> usize {
        self.rows.iter().map(HashMap::len).sum()
    }
    fn largest_hint_table(&self) -> usize {
        self.rows.iter().map(HashMap::len).max().unwrap_or_default()
    }
}

#[test]
fn tc_151_walker_kind_digest_collisions_keep_both_paths_and_reject_old_rows() {
    use crate::app::Entry;
    let first = Entry::file("root/file".into());
    let second = Entry::dir("root/dir".into());
    let mut hints = KindHints::default();
    hints.observe_walker(first.path(), 0);
    hints.insert_walker(KindHints::walker_key(first.path()), second.path(), 1);
    let rows = [first, second];
    for row in &rows {
        assert_eq!(hints.walker_kind(row.path(), &[], &rows), row.kind);
        assert_eq!(hints.walker_kind(row.path(), &[], &[]), None);
    }
    let other = [
        Entry::dir("other/dir".into()),
        Entry::file("other/file".into()),
    ];
    for row in &rows {
        assert_eq!(hints.walker_kind(row.path(), &[], &other), None);
    }
}

#[cfg(windows)]
#[test]
fn tc_151_walker_verbatim_drive_hashes_the_normalized_native_suffix() {
    use std::hash::{BuildHasher, RandomState};
    use std::path::{Component, Prefix};

    let state = RandomState::new();
    for (path, suffix) in [
        (r"\\?\C:\", ""),
        (r"\\?\c:\a\b", r"a\b"),
        (r"\\?\C:\\a\\\b\\", r"a\b"),
        (r"\\?\C:\a\.\b/c\..\d", r"a\.\b/c\..\d"),
    ] {
        let path = Path::new(path);
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            panic!("missing prefix: {path:?}");
        };
        let Prefix::VerbatimDisk(drive) = prefix.kind() else {
            panic!("not a verbatim drive: {path:?}");
        };
        assert_eq!(components.next(), Some(Component::RootDir));
        assert_eq!(
            KindHints::walker_key_with(path, &state),
            state.hash_one((drive, suffix.as_bytes())),
            "{path:?}"
        );
    }
}

#[cfg(windows)]
#[test]
fn tc_151_walker_verbatim_lookup_preserves_native_names_and_prefixes() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    // Appending to OsString keeps the exact separators, even on verbatim paths.
    let path = |parent: &str, unit| {
        let mut raw = OsString::from(parent);
        raw.push(OsString::from_wide(&[unit]));
        PathBuf::from(raw)
    };
    let rows = [crate::app::Entry::file(path(r"\\?\C:\a\b\", 0xd800))];
    let mut hints = KindHints::default();
    hints.observe_walker(rows[0].path(), 0);
    let alias = path(r"\\?\c:\\a\\b\", 0xd800);
    assert_eq!(rows[0].path(), alias);
    assert_eq!(hints.walker_kind(&alias, &[], &rows), rows[0].kind);
    for other in [
        path(r"\\?\C:\a\b\", 0xd801),
        path(r"\\?\X:\a\b\", 0xd800),
        path(r"C:\a\b\", 0xd800),
        path(r"\\?\C:\a\.\b\", 0xd800),
        path(r"\\?\C:\a/b\", 0xd800),
    ] {
        assert_eq!(hints.walker_kind(&other, &[], &rows), None, "{other:?}");
    }
}

#[cfg(windows)]
#[test]
fn tc_151_walker_other_windows_paths_keep_the_standard_path_hash() {
    use std::hash::{BuildHasher, RandomState};

    let state = RandomState::new();
    for path in [
        r"C:/a/./b",
        r"C:a\b",
        r"\\host\share\a\b",
        r"\\?\UNC\host\share\a\b",
        r"\\?\C:",
        r"relative\name",
    ] {
        let path = Path::new(path);
        assert_eq!(
            KindHints::walker_key_with(path, &state),
            state.hash_one(path),
            "{path:?}"
        );
    }
}

#[test]
fn tc_151_filelist_progress_caps_ordered_runs_and_prefers_later_hashes() {
    let mut hints = KindHints::default();
    let mut rows = vec![];
    let path = Path::new("duplicate");
    for i in 0..KindHints::MAX_ORDERED_RUNS {
        let kind = EntryKind::filelist_hint(1 + (i % 4) as u8).unwrap();
        rows.push(crate::app::Entry::new(path.to_owned(), Some(kind)));
        assert!(hints.extend_ordered(&[], &rows, i));
        assert_eq!(hints.get(path, &rows), Some(kind));
    }
    let base = rows.len();
    let later = EntryKind::filelist_hint(5).unwrap();
    rows.push(crate::app::Entry::new(PathBuf::from("tail"), Some(later)));
    assert!(hints.extend_ordered(&[], &rows, base));
    rows.push(crate::app::Entry::new(path.to_owned(), Some(later)));
    assert!(!hints.extend_ordered(&[], &rows, base + 1));
    hints.observe(path, base + 1, later);
    assert_eq!(hints.get(path, &rows), Some(later));
    assert_eq!(hints.get(Path::new("tail"), &rows), Some(later));
    assert_eq!(hints.len(), rows.len());
    assert_eq!(hints.hashed_rows(), 1);
}

#[test]
fn tc_151_filelist_progress_reuses_only_the_matching_hint_parent() {
    let paths = [
        PathBuf::from("docs/α"),
        PathBuf::from("docs/β"),
        PathBuf::from("docs/./α"),
        PathBuf::from("other/α"),
        PathBuf::from("other/α/"),
        PathBuf::from("."),
        PathBuf::from(".."),
        PathBuf::from("docs/../α"),
    ];
    let mut batch = HintKeys::default();
    let first = batch.key(&paths[0]);
    assert_eq!(batch.key(&paths[1]), KindHints::key(&paths[1]));
    let parent = batch.parent.as_ref().expect("reuse the first directory").0;
    assert!(std::ptr::eq(parent, paths[0].parent().unwrap()));
    for path in &paths {
        assert_eq!(batch.key(path), KindHints::key(path));
    }
    assert_eq!(first, batch.key(&paths[2]));
    assert_eq!(batch.key(&paths[3]), batch.key(&paths[4]));
}

#[test]
fn tc_151_filelist_progress_reuses_a_shared_ancestor_across_directories() {
    let paths = [
        PathBuf::from("root/a/first"),
        PathBuf::from("root/b/second"),
        PathBuf::from("other/b/second"),
        PathBuf::from("root//b/./second/"),
    ];
    let mut batch = HintKeys::default();
    assert_eq!(batch.key(&paths[0]), KindHints::key(&paths[0]));
    let second = batch.key(&paths[1]);
    let ancestor = batch
        .ancestor
        .as_ref()
        .expect("reuse the shared ancestor")
        .0;
    assert!(std::ptr::eq(
        ancestor,
        paths[0].parent().unwrap().parent().unwrap()
    ));
    assert_eq!(second, KindHints::key(&paths[1]));
    assert_eq!(batch.key(&paths[2]), KindHints::key(&paths[2]));
    assert_eq!(batch.key(&paths[3]), second);
}

#[test]
fn tc_151_filelist_progress_packs_hint_keys_without_truncating_the_digest() {
    use std::hash::BuildHasher;
    fn row_bytes<K, V>(_: &nohash_hasher::IntMap<K, V>) -> usize {
        size_of::<(K, V)>()
    }

    let mut hints = KindHints::default();
    let digests = [0, 1, 1 << 40, 1 << 63, u64::MAX];
    for (i, key) in digests.into_iter().enumerate() {
        hints.insert_key(key, i);
    }
    hints.insert_key(1 << 63, 99);
    assert_eq!(hints.len(), digests.len());
    let mut actual = hints
        .rows
        .iter()
        .flat_map(|shard| {
            shard
                .iter()
                .map(|(key, &row)| (shard.hasher().hash_one(key), row))
        })
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(
        actual,
        [(0, 0), (1, 1), (1 << 40, 2), (1 << 63, 99), (u64::MAX, 4)]
    );
    assert_eq!(
        row_bytes(&hints.rows[0]),
        size_of::<u64>() + size_of::<u32>()
    );
}

#[test]
fn tc_151_filelist_progress_keeps_native_hint_identity() {
    #[cfg(unix)]
    let (name, parents) = {
        use std::os::unix::ffi::OsStringExt;
        (
            std::ffi::OsString::from_vec(vec![0xff]),
            [("/a/b", "/a//./b")],
        )
    };
    #[cfg(windows)]
    let (name, parents) = {
        use std::os::windows::ffi::OsStringExt;
        (
            std::ffi::OsString::from_wide(&[0xd800]),
            [
                (r"C:\a\b", r"C:/a/./b"),
                (r"\\host\share\a\b", r"\\host\share\a/b"),
                (r"\\?\C:\a\b", r"\\?\C:\a\b"),
                (r"\\?\UNC\host\share\a", r"\\?\UNC\host\share\a"),
            ],
        )
    };
    for (dir, alias) in parents {
        let original = Path::new(dir).join(&name);
        let duplicate = Path::new(alias).join(&name);
        assert_eq!(original, duplicate);
        let entries = [
            crate::app::Entry::new(original.clone(), EntryKind::filelist_hint(1)),
            crate::app::Entry::new(duplicate, EntryKind::filelist_hint(2)),
        ];
        let mut batch = HintKeys::default();
        let mut hints = KindHints::default();
        for (i, entry) in entries.iter().enumerate() {
            let key = batch.key(entry.path());
            assert_eq!(key, KindHints::key(entry.path()));
            hints.insert_key(key, i);
        }
        assert_eq!(hints.len(), 1);
        assert_eq!(hints.get(&original, &entries), entries[1].kind);
    }
}

#[test]
fn tc_151_filelist_progress_spreads_dense_hint_allocations_across_batches() {
    let capacity = 2_001_202;
    let mut hints = KindHints::default();
    hints.prepare_filelist_batch(capacity, 0, 0);
    assert!(hints.rows.is_empty());
    hints.prepare_filelist_batch(capacity, 0, 1024);
    let shards = hints.rows.len();
    assert!(shards > 256 && capacity.div_ceil(shards) <= 3072);
    assert!(hints.rows.iter().all(|m| m.capacity() == 0));
    let kind = EntryKind::filelist_hint(1).unwrap();
    let dir = EntryKind::filelist_hint(2).unwrap();
    let entries = [
        crate::app::Entry::new("docs/資料".into(), Some(kind)),
        crate::app::Entry::new("docs/資料".into(), Some(dir)),
    ];
    let path = entries[0].path();
    hints.observe(path, 0, kind);
    hints.observe(path, 1, dir);
    assert_eq!(hints.len(), 1);
    assert_eq!(
        hints.get_split(path, &entries[..1], &entries[1..]),
        Some(dir)
    );

    let n = shards * 512;
    let key = KindHints::key(path);
    for i in 1..n {
        // Distinct from the key above and spread across the directory.
        hints.insert_key(
            key.wrapping_add((i as u64).wrapping_mul(0x9e3779b97f4a7c15)),
            i + 1,
        );
    }
    let reserved = |h: &KindHints| h.rows.iter().filter(|m| m.capacity() >= 3072).count();
    assert_eq!(reserved(&hints), 0);
    hints.prepare_filelist_batch(capacity, n * 2, 4096);
    assert_eq!(reserved(&hints), 0, "skip sparse hint coverage");
    hints.prepare_filelist_batch(capacity, n + 1, 4096);
    assert_eq!(reserved(&hints), 4, "spread growth across arrivals");
    assert_eq!(hints.len(), n);
    assert_eq!(hints.get(path, &entries), Some(dir));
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
        entries.push(crate::app::Entry::new(path, Some(file)));
    }
    let path = entries[1].path.to_path_buf();
    hints.observe(&path, entries.len(), dir);
    entries.push(crate::app::Entry::new(path.clone(), Some(dir)));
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

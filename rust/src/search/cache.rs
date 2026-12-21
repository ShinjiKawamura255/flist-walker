use crate::entry::Entry;
use crate::japanese_bitmap::{JapaneseBitmap, JapaneseQuery};
use crate::path_bitmap::{supported, Bitmap, BLOCK};
use crate::path_utils::{normalize_windows_path, path_key};
use std::borrow::Borrow;
use std::collections::VecDeque;
use std::panic::RefUnwindSafe;
use std::path::Path;
use std::sync::{Arc, Weak};

// Identity only. The cache must never keep either kind of snapshot alive.
type SnapshotOwner = Weak<dyn Send + Sync + RefUnwindSafe>;

fn snapshot_owner<T: Send + Sync + RefUnwindSafe + 'static>(
    entries: &Arc<Vec<T>>,
) -> SnapshotOwner {
    Arc::<Vec<T>>::downgrade(entries)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct SearchEntriesSnapshotKey {
    pub(crate) ptr: usize,
    pub(crate) len: usize,
}

impl SearchEntriesSnapshotKey {
    pub(crate) fn from_entries<T>(entries: &Arc<Vec<T>>) -> Self {
        Self {
            ptr: Arc::as_ptr(entries) as usize,
            len: entries.len(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SearchPrefixCacheEntry {
    snapshot: SearchEntriesSnapshotKey,
    snapshot_owner: SnapshotOwner,
    root_key: String,
    ignore_case: bool,
    prefer_relative: bool,
    query: String,
    matched_indices: Arc<Vec<usize>>,
    approx_bytes: usize,
}

#[derive(Default)]
pub struct SearchPrefixCache {
    bitmap: SnapshotBitmap,
    pub(crate) entries: VecDeque<SearchPrefixCacheEntry>,
    pub(crate) total_bytes: usize,
}

impl SearchPrefixCache {
    pub(crate) const MAX_ENTRIES: usize = 64;
    pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
    pub(crate) const MAX_MATCHED_INDICES: usize = 20_000;
    const MIN_QUERY_LEN: usize = 3;

    pub(crate) fn is_cacheable_query(query: &str) -> bool {
        let q = query.trim();
        if q.len() < Self::MIN_QUERY_LEN {
            return false;
        }
        if q.contains(char::is_whitespace) {
            return false;
        }
        !q.contains(['|', '!', '\'', '^', '$', ':'])
    }

    pub(crate) fn is_safe_prefix_extension(prefix: &str, query: &str) -> bool {
        if !Self::is_cacheable_query(prefix) || !Self::is_cacheable_query(query) {
            return false;
        }
        query.strip_prefix(prefix).is_some_and(|suffix| {
            !suffix.is_empty() && !suffix.starts_with(['\u{3099}', '\u{309a}'])
        })
    }

    pub(crate) fn lookup_candidates(
        &mut self,
        entries: &Arc<Vec<impl Send + Sync + RefUnwindSafe + 'static>>,
        root: &Path,
        ignore_case: bool,
        prefer_relative: bool,
        query: &str,
    ) -> Option<Arc<Vec<usize>>> {
        if !Self::is_cacheable_query(query) {
            return None;
        }

        let snapshot = SearchEntriesSnapshotKey::from_entries(entries);
        let owner = snapshot_owner(entries);
        let root_key = path_key(&normalize_windows_path(root));
        let mut best_idx = None;
        let mut best_len = 0usize;
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.snapshot != snapshot {
                continue;
            }
            if !Weak::ptr_eq(&entry.snapshot_owner, &owner)
                || entry.snapshot_owner.upgrade().is_none()
                || entry.root_key != root_key
                || entry.ignore_case != ignore_case
                || entry.prefer_relative != prefer_relative
            {
                continue;
            }
            if !Self::is_safe_prefix_extension(&entry.query, query) {
                continue;
            }
            if entry.query.len() > best_len {
                best_len = entry.query.len();
                best_idx = Some(idx);
            }
        }

        let idx = best_idx?;
        let entry = self.entries.remove(idx)?;
        let matched = Arc::clone(&entry.matched_indices);
        self.entries.push_back(entry);
        Some(matched)
    }

    pub(crate) fn maybe_store(
        &mut self,
        entries: &Arc<Vec<impl Send + Sync + RefUnwindSafe + 'static>>,
        root: &Path,
        ignore_case: bool,
        prefer_relative: bool,
        query: &str,
        matched_indices: Vec<usize>,
    ) {
        if !Self::is_cacheable_query(query) {
            return;
        }
        if matched_indices.is_empty() || matched_indices.len() > Self::MAX_MATCHED_INDICES {
            return;
        }

        let snapshot = SearchEntriesSnapshotKey::from_entries(entries);
        let snapshot_owner = snapshot_owner(entries);
        let root_key = path_key(&normalize_windows_path(root));
        let query = query.trim().to_string();
        let approx_bytes = query.len().saturating_add(
            matched_indices
                .len()
                .saturating_mul(std::mem::size_of::<usize>()),
        );
        if approx_bytes > Self::MAX_BYTES {
            return;
        }

        if let Some(existing_pos) = self.entries.iter().position(|entry| {
            entry.snapshot == snapshot
                && Weak::ptr_eq(&entry.snapshot_owner, &snapshot_owner)
                && entry.root_key == root_key
                && entry.ignore_case == ignore_case
                && entry.prefer_relative == prefer_relative
                && entry.query == query
        }) {
            if let Some(old) = self.entries.remove(existing_pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.approx_bytes);
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(approx_bytes);
        self.entries.push_back(SearchPrefixCacheEntry {
            snapshot,
            snapshot_owner,
            root_key,
            ignore_case,
            prefer_relative,
            query,
            matched_indices: Arc::new(matched_indices),
            approx_bytes,
        });
        self.evict_over_limit();
    }

    fn evict_over_limit(&mut self) {
        while self.entries.len() > Self::MAX_ENTRIES || self.total_bytes > Self::MAX_BYTES {
            let Some(oldest) = self.entries.pop_front() else {
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(oldest.approx_bytes);
        }
    }
}

// The GUI may project, ignore-filter or replace batches after decoding the
// FileList. Never attach disk row numbers to a different live snapshot.
// Wait for reuse before spending time on a transient partial index.
#[derive(Default)]
struct SnapshotBitmap {
    owner: Option<SnapshotOwner>,
    blocks: Vec<Bitmap>,
    japanese: Vec<JapaneseBitmap>,
}

impl SearchPrefixCache {
    pub(super) fn bitmap_candidates(
        &mut self,
        entries: &Arc<Vec<impl Borrow<Entry> + Send + Sync + RefUnwindSafe + 'static>>,
        query: &str,
        cancel: &dyn Fn() -> bool,
    ) -> Option<Arc<Vec<usize>>> {
        if !(16_384..=1_200_000).contains(&entries.len()) {
            return None;
        }
        let jp = JapaneseQuery::new(query);
        if jp.is_none() && !supported(query) {
            return None;
        }
        let state = &mut self.bitmap;
        let owner = snapshot_owner(entries);
        if state
            .owner
            .as_ref()
            .is_none_or(|prev| !Weak::ptr_eq(prev, &owner))
        {
            *state = SnapshotBitmap {
                owner: Some(owner),
                ..Default::default()
            };
            return None;
        }
        if query.len() < 2 {
            return None;
        }
        // Build only the columns used by the query. Both maps belong to
        // the same immutable snapshot. A canceled build is never published.
        if let Some(jp) = jp {
            if state.japanese.is_empty() {
                state.japanese =
                    build_maps(entries, cancel, JapaneseBitmap::new, |map, i, path| {
                        // Preserve valid characters on either side of unrepresentable
                        // native bytes, just like the displayed path.
                        map.add(i, &path.to_string_lossy());
                    })?;
            }
            collect_masks(
                entries.len(),
                cancel,
                state.japanese.iter().map(|m| m.masks(&jp)),
            )
        } else {
            if state.blocks.is_empty() {
                state.blocks = build_maps(entries, cancel, Bitmap::new, |map, i, path| {
                    map.add(i, path.as_os_str().as_encoded_bytes());
                })?;
            }
            collect_masks(
                entries.len(),
                cancel,
                state.blocks.iter().map(|m| Some(m.masks(query))),
            )
        }
    }
}

// A full native path is a superset of the characters in its filename
// and relative display. Keep the existing bound on individual path lengths.
fn build_maps<T>(
    entries: &[impl Borrow<Entry> + Sync],
    cancel: &dyn Fn() -> bool,
    new: fn(usize) -> T,
    add: fn(&mut T, usize, &Path),
) -> Option<Vec<T>> {
    let mut blocks = Vec::new();
    for chunk in entries.chunks(BLOCK) {
        if cancel() {
            return None;
        }
        let mut map = new(chunk.len());
        for (i, entry) in chunk.iter().enumerate() {
            let entry = entry.borrow();
            let raw = entry.path().as_os_str().as_encoded_bytes();
            if raw.len() > 4096 || (i % 64 == 0 && cancel()) {
                return None;
            }
            add(&mut map, i, entry.path());
        }
        blocks.push(map);
    }
    Some(blocks)
}

fn collect_masks<I: IntoIterator<Item = u64>>(
    count: usize,
    cancel: &dyn Fn() -> bool,
    blocks: impl Iterator<Item = Option<I>>,
) -> Option<Arc<Vec<usize>>> {
    let mut indices = Vec::new();
    for (block, masks) in blocks.enumerate() {
        if cancel() {
            return None;
        }
        for (word, mut bits) in masks?.into_iter().enumerate() {
            if word % 4 == 0 && cancel() {
                return None;
            }
            while bits != 0 {
                indices.push(block * BLOCK + word * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
        // Preserve the contiguous parallel collector for dense queries.
        if indices.len() > count / 2 {
            return None;
        }
    }
    Some(Arc::new(indices))
}

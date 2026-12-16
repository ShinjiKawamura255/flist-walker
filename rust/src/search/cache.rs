use crate::entry::Entry;
use crate::path_utils::{normalize_windows_path, path_key};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct SearchEntriesSnapshotKey {
    pub(crate) ptr: usize,
    pub(crate) len: usize,
}

impl SearchEntriesSnapshotKey {
    pub(crate) fn from_entries(entries: &Arc<Vec<Entry>>) -> Self {
        Self {
            ptr: Arc::as_ptr(entries) as usize,
            len: entries.len(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SearchPrefixCacheEntry {
    snapshot: SearchEntriesSnapshotKey,
    snapshot_owner: Weak<Vec<Entry>>,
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
        query.starts_with(prefix) && query.len() > prefix.len()
    }

    pub(crate) fn lookup_candidates(
        &mut self,
        entries: &Arc<Vec<Entry>>,
        root: &Path,
        ignore_case: bool,
        prefer_relative: bool,
        query: &str,
    ) -> Option<Arc<Vec<usize>>> {
        if !Self::is_cacheable_query(query) {
            return None;
        }

        let snapshot = SearchEntriesSnapshotKey::from_entries(entries);
        let owner = Arc::downgrade(entries);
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
        entries: &Arc<Vec<Entry>>,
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
        let snapshot_owner = Arc::downgrade(entries);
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
    owner: Weak<Vec<Entry>>,
    blocks: Vec<crate::path_bitmap::Bitmap>,
}

impl SearchPrefixCache {
    pub(super) fn bitmap_candidates(
        &mut self,
        entries: &Arc<Vec<Entry>>,
        query: &str,
        cancel: &dyn Fn() -> bool,
    ) -> Option<Arc<Vec<usize>>> {
        use crate::path_bitmap::{supported, Bitmap, BLOCK};
        if !(16_384..=1_200_000).contains(&entries.len()) || !supported(query) {
            return None;
        }
        let state = &mut self.bitmap;
        let owner = Arc::downgrade(entries);
        if !Weak::ptr_eq(&state.owner, &owner) {
            *state = SnapshotBitmap {
                owner,
                blocks: Vec::new(),
            };
            return None;
        }
        if query.len() < 2 {
            return None;
        }
        if state.blocks.is_empty() {
            let mut blocks = Vec::new();
            for chunk in entries.chunks(BLOCK) {
                if cancel() {
                    return None;
                }
                let mut map = Bitmap::new(chunk.len());
                for (i, entry) in chunk.iter().enumerate() {
                    // Name and relative display can only drop ASCII letters
                    // or digits from the full native path. Retain a superset
                    // across root, display and case changes.
                    let raw = entry.path().as_os_str().as_encoded_bytes();
                    if raw.len() > 4096 {
                        return None;
                    }
                    if i % 64 == 0 && cancel() {
                        return None;
                    }
                    map.add(i, raw);
                }
                blocks.push(map);
            }
            state.blocks = blocks;
        }
        let mut indices = Vec::new();
        for (block, map) in state.blocks.iter().enumerate() {
            if cancel() {
                return None;
            }
            for (word, mut bits) in map.masks(query).enumerate() {
                if word % 4 == 0 && cancel() {
                    return None;
                }
                while bits != 0 {
                    indices.push(block * BLOCK + word * 64 + bits.trailing_zeros() as usize);
                    bits &= bits - 1;
                }
            }
            // Preserve the contiguous parallel collector for dense queries.
            if indices.len() > entries.len() / 2 {
                return None;
            }
        }
        Some(Arc::new(indices))
    }
}

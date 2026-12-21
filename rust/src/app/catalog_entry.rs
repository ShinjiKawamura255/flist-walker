//! GUI rows either own a path or share it across the original index
//! and the filtered candidates. Public entries keep their owned PathBuf.
use super::IndexEntry;
use crate::entry::Entry as Row;
#[cfg(test)]
use crate::entry::EntryKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Entry(Storage);

#[derive(Clone)]
enum Storage {
    Single(Row),
    // Only from_frame makes these handles. The row index is local to
    // this immutable frame and unrelated to a position in the result list.
    Shared(Arc<Vec<Row>>, usize),
}

impl Entry {
    pub(super) fn from_frame(rows: Vec<IndexEntry>, selected_path_bytes: usize) -> Vec<Self> {
        // The handles fit in the same slot as an inline row. Charge the
        // entire input allocation and one Arc header against the copies
        // avoided, even for an incomplete or sparsely matched frame.
        let overhead =
            rows.capacity() * size_of::<Row>() + size_of::<Vec<Row>>() + 2 * size_of::<usize>();
        if selected_path_bytes <= overhead || rows.len() > super::index_worker::FILELIST_BATCH_SIZE
        {
            return rows.into_iter().map(Self::from).collect();
        }
        let frame = Arc::new(rows.into_iter().map(Row::from).collect::<Vec<_>>());
        (0..frame.len())
            .map(|i| Self(Storage::Shared(Arc::clone(&frame), i)))
            .collect()
    }

    // A declined assembly returns owned paths to the ordinary worker.
    pub(super) fn into_path(self) -> PathBuf {
        match self.0 {
            Storage::Single(row) => row.path,
            Storage::Shared(rows, i) => rows[i].path.clone(),
        }
    }

    pub(super) fn unknown(path: PathBuf) -> Self {
        Self(Storage::Single(Row::unknown(path)))
    }

    #[cfg(test)]
    pub(super) fn new(path: PathBuf, kind: Option<EntryKind>) -> Self {
        Self(Storage::Single(Row::new(path, kind)))
    }

    #[cfg(test)]
    pub(super) fn file(path: PathBuf) -> Self {
        Self::new(path, Some(EntryKind::file()))
    }

    #[cfg(test)]
    pub(super) fn dir(path: PathBuf) -> Self {
        Self::new(path, Some(EntryKind::dir()))
    }
}

impl From<IndexEntry> for Entry {
    fn from(row: IndexEntry) -> Self {
        Self(Storage::Single(row.into()))
    }
}

impl From<PathBuf> for Entry {
    fn from(path: PathBuf) -> Self {
        Self::unknown(path)
    }
}

impl std::ops::Deref for Entry {
    type Target = Row;
    fn deref(&self) -> &Row {
        match &self.0 {
            Storage::Single(row) => row,
            Storage::Shared(rows, i) => &rows[*i],
        }
    }
}

impl std::borrow::Borrow<Row> for Entry {
    fn borrow(&self) -> &Row {
        self
    }
}

impl AsRef<Path> for Entry {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}
impl Eq for Entry {}

impl PartialEq<PathBuf> for Entry {
    fn eq(&self, other: &PathBuf) -> bool {
        self.path == *other
    }
}
impl PartialEq<Entry> for PathBuf {
    fn eq(&self, other: &Entry) -> bool {
        *self == other.path
    }
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

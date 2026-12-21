//! GUI rows own a path or point into a bounded immutable frame. Filtering
//! and search borrow the path. Public entries keep their owned PathBuf.
use super::IndexEntry;
use crate::entry::{Entry as Row, EntryKind, EntryView};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Entry {
    pub(super) path: StoredPath,
    pub(super) kind: Option<EntryKind>,
}

#[derive(Clone)]
pub(super) struct StoredPath(Storage);

#[derive(Clone)]
enum Storage {
    Single(PathBuf),
    Packed(PackedPath),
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
            .map(|i| Self {
                path: StoredPath(Storage::Shared(Arc::clone(&frame), i)),
                kind: frame[i].kind,
            })
            .collect()
    }

    // A declined assembly returns owned paths to the ordinary worker.
    pub(super) fn into_path(self) -> PathBuf {
        match self.path {
            StoredPath(Storage::Single(path)) => path,
            other => other.to_path_buf(),
        }
    }

    pub(super) fn unknown(path: PathBuf) -> Self {
        Self::new(path, None)
    }

    pub(super) fn packed(path: PackedPath, kind: Option<EntryKind>) -> Self {
        Self {
            path: StoredPath(Storage::Packed(path)),
            kind,
        }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn matches_filelist_filter(&self, files: bool, dirs: bool) -> bool {
        Row::kind_matches_filelist_filter(self.kind, files, dirs)
    }
    pub(super) fn is_visible_for_flags(&self, files: bool, dirs: bool) -> bool {
        Row::kind_visible_for_flags(self.kind, files, dirs)
    }

    pub(super) fn new(path: PathBuf, kind: Option<EntryKind>) -> Self {
        Self {
            path: StoredPath(Storage::Single(path)),
            kind,
        }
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
        Self {
            kind: row.entry_kind(),
            path: StoredPath(Storage::Single(row.path)),
        }
    }
}

impl From<PathBuf> for Entry {
    fn from(path: PathBuf) -> Self {
        Self::unknown(path)
    }
}

// A packed row references one immutable, bounded IPC frame. Keep native
// bytes on Unix and validated UTF-8 on Windows. Neither requires unsafe
// conversion or per-lookup decoding.
#[cfg(unix)]
pub(super) type FrameText = Vec<u8>;
#[cfg(windows)]
pub(super) type FrameText = String;

#[derive(Clone)]
pub(super) struct PackedPath {
    pub(super) text: Arc<FrameText>,
    pub(super) bytes: std::ops::Range<u32>,
}

impl PackedPath {
    pub(super) fn path(&self) -> &Path {
        let slice = &self.text[self.bytes.start as usize..self.bytes.end as usize];
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Path::new(std::ffi::OsStr::from_bytes(slice))
        }
        #[cfg(windows)]
        {
            Path::new(slice)
        }
    }
}

impl std::ops::Deref for StoredPath {
    type Target = Path;
    fn deref(&self) -> &Path {
        match &self.0 {
            Storage::Single(path) => path,
            Storage::Shared(rows, i) => rows[*i].path(),
            Storage::Packed(path) => path.path(),
        }
    }
}

impl AsRef<Path> for StoredPath {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl PartialEq<PathBuf> for StoredPath {
    fn eq(&self, other: &PathBuf) -> bool {
        **self == *other
    }
}

impl PartialEq<StoredPath> for PathBuf {
    fn eq(&self, other: &StoredPath) -> bool {
        *self == **other
    }
}

impl std::fmt::Debug for StoredPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

impl EntryView for Entry {
    fn path(&self) -> &Path {
        self.path()
    }
    fn kind(&self) -> Option<EntryKind> {
        self.kind
    }
}

impl AsRef<Path> for Entry {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.path() == other.path() && self.kind == other.kind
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
        f.debug_struct("Entry")
            .field("path", &self.path)
            .field("kind", &self.kind)
            .finish()
    }
}

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryDisplayKind {
    File,
    Dir,
    Link,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryKind {
    pub display: EntryDisplayKind,
    /// None for a display-only FileList hint, unresolved link, or non-file target.
    pub is_dir: Option<bool>,
    /// Snapshot-only LINK target. Never treat this as a live resolution.
    pub cached_link_is_dir: Option<bool>,
}

impl EntryKind {
    pub const fn file() -> Self {
        Self {
            cached_link_is_dir: None,
            display: EntryDisplayKind::File,
            is_dir: Some(false),
        }
    }

    pub const fn dir() -> Self {
        Self {
            cached_link_is_dir: None,
            display: EntryDisplayKind::Dir,
            is_dir: Some(true),
        }
    }

    pub const fn link(is_dir: bool) -> Self {
        Self {
            cached_link_is_dir: None,
            display: EntryDisplayKind::Link,
            is_dir: Some(is_dir),
        }
    }

    pub const fn link_unknown() -> Self {
        Self {
            cached_link_is_dir: None,
            display: EntryDisplayKind::Link,
            is_dir: None,
        }
    }

    pub const fn other() -> Self {
        Self {
            cached_link_is_dir: None,
            display: EntryDisplayKind::Other,
            is_dir: None,
        }
    }

    pub(crate) fn filelist_hint(code: u8) -> Option<Self> {
        let display = match code {
            1 => EntryDisplayKind::File,
            2 => EntryDisplayKind::Dir,
            3..=5 => EntryDisplayKind::Link,
            _ => return None,
        };
        Some(Self {
            display,
            is_dir: None,
            cached_link_is_dir: match code {
                4 => Some(false),
                5 => Some(true),
                _ => None,
            },
        })
    }

    pub(crate) fn snapshot_is_dir(self) -> Option<bool> {
        match self.display {
            EntryDisplayKind::File => Some(false),
            EntryDisplayKind::Dir => Some(true),
            EntryDisplayKind::Link => self.cached_link_is_dir.or(self.is_dir),
            EntryDisplayKind::Other => None,
        }
    }

    pub const fn needs_resolution(self) -> bool {
        !matches!(self.display, EntryDisplayKind::Other) && self.is_dir.is_none()
    }

    pub const fn is_link(self) -> bool {
        matches!(self.display, EntryDisplayKind::Link)
    }

    pub const fn is_visible_for_flags(self, include_files: bool, include_dirs: bool) -> bool {
        if self.needs_resolution() {
            return include_files && include_dirs;
        }
        match self.display {
            EntryDisplayKind::File => include_files,
            EntryDisplayKind::Dir => include_dirs,
            EntryDisplayKind::Link => match self.is_dir {
                Some(true) => include_dirs,
                Some(false) => include_files,
                None => include_files && include_dirs,
            },
            EntryDisplayKind::Other => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: Option<EntryKind>,
}

// Searching a GUI frame only needs the borrowed spelling and kind.
// Public CLI/TUI rows keep their owned PathBuf.
pub(crate) trait EntryView {
    fn path(&self) -> &Path;
    fn kind(&self) -> Option<EntryKind>;
}

impl EntryView for Entry {
    fn path(&self) -> &Path {
        self.path()
    }
    fn kind(&self) -> Option<EntryKind> {
        self.kind
    }
}

impl Entry {
    pub fn new(path: PathBuf, kind: Option<EntryKind>) -> Self {
        Self { path, kind }
    }

    pub fn unknown(path: PathBuf) -> Self {
        Self::new(path, None)
    }

    pub fn file(path: PathBuf) -> Self {
        Self::new(path, Some(EntryKind::file()))
    }

    pub fn dir(path: PathBuf) -> Self {
        Self::new(path, Some(EntryKind::dir()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn matches_filelist_filter(&self, files: bool, dirs: bool) -> bool {
        Self::kind_matches_filelist_filter(self.kind, files, dirs)
    }

    pub(crate) fn kind_matches_filelist_filter(
        kind: Option<EntryKind>,
        files: bool,
        dirs: bool,
    ) -> bool {
        match kind.and_then(EntryKind::snapshot_is_dir) {
            Some(true) => dirs,
            Some(false) => files,
            None => files && dirs,
        }
    }

    pub fn is_visible_for_flags(&self, include_files: bool, include_dirs: bool) -> bool {
        Self::kind_visible_for_flags(self.kind, include_files, include_dirs)
    }

    pub(crate) fn kind_visible_for_flags(
        kind: Option<EntryKind>,
        include_files: bool,
        include_dirs: bool,
    ) -> bool {
        match kind {
            Some(kind) => kind.is_visible_for_flags(include_files, include_dirs),
            None => include_files && include_dirs,
        }
    }
}

impl From<PathBuf> for Entry {
    fn from(path: PathBuf) -> Self {
        Self::unknown(path)
    }
}

impl AsRef<Path> for Entry {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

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

#[cfg(test)]
mod tests {
    use super::{Entry, EntryKind};
    use std::path::PathBuf;

    #[test]
    fn unresolved_link_is_visible_only_when_both_filters_are_enabled() {
        let entry = Entry::new(PathBuf::from("link"), Some(EntryKind::link_unknown()));

        assert!(entry.is_visible_for_flags(true, true));
        assert!(!entry.is_visible_for_flags(true, false));
        assert!(!entry.is_visible_for_flags(false, true));
    }

    #[test]
    fn other_entries_are_never_visible_as_files_or_directories() {
        let entry = Entry::new(PathBuf::from("socket"), Some(EntryKind::other()));

        assert!(!entry.is_visible_for_flags(true, true));
        assert!(!entry.is_visible_for_flags(true, false));
        assert!(!entry.is_visible_for_flags(false, true));
    }
}

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) struct ChildPaths(Option<String>);

impl ChildPaths {
    pub(crate) fn new(parent: &Path) -> Self {
        // Only verbatim paths require std to rebuild every parent component
        // on join. Let std do that once, including its UNC and separator rules.
        if !parent.as_os_str().as_encoded_bytes().starts_with(br"\\?\") {
            return Self(None);
        }
        let prefix = parent
            .join("x")
            .into_os_string()
            .into_string()
            .ok()
            .and_then(|mut path| (path.pop() == Some('x') && path.ends_with('\\')).then_some(path));
        Self(prefix)
    }

    pub(crate) fn join(&self, parent: &Path, name: &OsStr) -> PathBuf {
        self.try_join(name).unwrap_or_else(|| parent.join(name))
    }

    fn try_join(&self, name: &OsStr) -> Option<PathBuf> {
        let prefix = self.0.as_ref()?;
        let name = name.to_str()?;
        // Only append a single ordinary directory entry. All other input
        // retains the exact replacement/normalization behavior of Path::join.
        if matches!(name, "" | "." | "..") || name.contains(['\\', '/', ':', '\0']) {
            return None;
        }
        let mut path = String::with_capacity(prefix.len() + name.len());
        path.push_str(prefix);
        path.push_str(name);
        Some(PathBuf::from(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    fn check_join(paths: &ChildPaths, parent: &Path, name: &OsStr) {
        // Path equality can hide differences in separators and dot components.
        assert_eq!(
            paths.join(parent, name).as_os_str(),
            parent.join(name).as_os_str(),
            "parent={parent:?}, name={name:?}"
        );
    }

    #[test]
    fn verbatim_siblings_use_the_fast_path() {
        for parent in [r"\\?\C:\work\src", r"\\?\UNC\server\share\work"] {
            let parent = Path::new(parent);
            let paths = ChildPaths::new(parent);
            for name in ["first.txt", "資料🗂.rs", "last"] {
                let fast = paths.try_join(OsStr::new(name)).expect("fast child path");
                assert_eq!(fast.as_os_str(), parent.join(name).as_os_str());
            }
        }
    }

    #[test]
    fn child_paths_match_std_join_across_parent_forms() {
        for parent in [
            r"\\?\C:\",
            r"\\?\C:\work\src\",
            r"\\?\C:\work\\src",
            r"\\?\C:\work\..\src",
            r"\\?\C:\work\.\src",
            r"\\?\UNC\server\share",
            r"\\?\UNC\server\share\",
            r"\\?\UNC\server\share\資料\",
            r"C:\work\src",
            r"\\server\share\src",
            r"C:",
            r"relative\src",
        ] {
            let parent = Path::new(parent);
            let paths = ChildPaths::new(parent);
            for name in ["file.txt", "日本語.txt", "🗂", "trailing. ", ".hidden"] {
                check_join(&paths, parent, OsStr::new(name));
            }
        }
    }

    #[test]
    fn unusual_names_and_unpaired_surrogates_keep_std_join() {
        let parent = Path::new(r"\\?\C:\work\src");
        let paths = ChildPaths::new(parent);
        for name in [
            "",
            ".",
            "..",
            r"\root",
            r"sub\file",
            "sub/file",
            "C:file",
            "a\0b",
        ] {
            let name = OsStr::new(name);
            assert!(paths.try_join(name).is_none(), "name={name:?}");
            check_join(&paths, parent, name);
        }
        let unpaired = OsString::from_wide(&[0xd800, 0x61]);
        assert!(paths.try_join(&unpaired).is_none());
        check_join(&paths, parent, &unpaired);

        let parent = parent.join(unpaired);
        let paths = ChildPaths::new(&parent);
        let name = OsStr::new("file.txt");
        assert!(paths.try_join(name).is_none());
        check_join(&paths, &parent, name);
    }
}

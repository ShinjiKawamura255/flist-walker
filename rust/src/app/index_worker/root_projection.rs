use super::{IndexResponse, IndexResponseSink};
use std::path::{Component, Path, PathBuf};

/// Walker emits only descendants built from the exact read_dir root. Strip
/// that prefix directly, even for verbatim drive and UNC paths. Unlike FileList
/// rows, these cannot be external absolute paths or contain parent components.
pub(super) struct WalkerProjection<'a> {
    resolved: &'a Path,
    requested: &'a Path,
    unchanged: bool,
    #[cfg(windows)]
    prefixes: Option<(String, String)>,
}

impl<'a> WalkerProjection<'a> {
    pub(super) fn new(resolved: &'a Path, requested: &'a Path) -> Self {
        let unchanged = resolved.as_os_str() == requested.as_os_str();
        Self {
            resolved,
            requested,
            unchanged,
            #[cfg(windows)]
            prefixes: if unchanged || !resolved.is_absolute() {
                None
            } else {
                Self::joined_prefix(resolved).zip(Self::joined_prefix(requested))
            },
        }
    }

    pub(super) fn project(&self, path: &Path) -> Option<PathBuf> {
        if self.unchanged {
            return None;
        }
        #[cfg(windows)]
        if let Some(projected) = self.project_exact(path) {
            return Some(projected);
        }
        let suffix = path.strip_prefix(self.resolved).ok()?;
        let mut result =
            PathBuf::with_capacity(self.requested.as_os_str().len() + 1 + suffix.as_os_str().len());
        result.push(self.requested);
        result.push(suffix);
        Some(result)
    }

    #[cfg(windows)]
    fn joined_prefix(root: &Path) -> Option<String> {
        if root
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
        {
            return None;
        }
        // Ask Path::join for the spelling once. Reject normalization of
        // either root and include its separator in the exact prefix match.
        let joined = root.join("x");
        let prefix = joined.to_str()?.strip_suffix('x')?;
        if !prefix.ends_with(['\\', '/'])
            || !matches!(prefix.strip_prefix(root.to_str()?), Some("" | "\\"))
        {
            return None;
        }
        Some(prefix.to_owned())
    }

    #[cfg(windows)]
    fn project_exact(&self, path: &Path) -> Option<PathBuf> {
        let (resolved, requested) = self.prefixes.as_ref()?;
        let suffix = path.to_str()?.strip_prefix(resolved.as_str())?;
        // Only native descendant names can be concatenated without another
        // join. Preserve normal component handling for every other spelling.
        if suffix.bytes().any(|b| matches!(b, b'/' | b':' | 0))
            || suffix
                .split('\\')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return None;
        }
        let mut result = String::with_capacity(requested.len() + suffix.len());
        result.push_str(requested);
        result.push_str(suffix);
        Some(result.into())
    }
}

/// Keep index internals on the resolved root while exposing the user's lexical
/// root to every GUI path consumer. Projection is lexical and runs in the worker;
/// resolving each result here would lose descendant link aliases and add I/O.
pub(super) struct RootProjectionSink<'a, S> {
    inner: &'a S,
    resolved_root: PathBuf,
    requested_root: &'a Path,
}

impl<'a, S> RootProjectionSink<'a, S> {
    pub(super) fn new(inner: &'a S, resolved_root: &Path, requested_root: &'a Path) -> Self {
        #[cfg(windows)]
        let resolved_root = crate::path_utils::windows_non_verbatim_path(resolved_root)
            .unwrap_or_else(|| resolved_root.to_path_buf());
        #[cfg(not(windows))]
        let resolved_root = resolved_root.to_path_buf();
        Self {
            inner,
            resolved_root,
            requested_root,
        }
    }

    fn project(&self, path: &Path) -> Option<PathBuf> {
        // Equal roots can still receive verbatim Windows candidates. Skip
        // projection only if this entry already uses the requested root.
        if self.requested_root == self.resolved_root && path.starts_with(self.requested_root) {
            return None;
        }
        #[cfg(windows)]
        let normalized = crate::path_utils::windows_non_verbatim_path(path);
        #[cfg(windows)]
        let path = normalized.as_deref().unwrap_or(path);
        let relative = relative_to(path, &self.resolved_root)?;
        // Parent components can escape a linked root into a different parent.
        // Leave such absolute FileList paths intact rather than change targets.
        if relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return None;
        }
        Some(self.requested_root.join(relative))
    }
}

impl<S: IndexResponseSink> IndexResponseSink for RootProjectionSink<'_, S> {
    fn cache_capacity(&self, rows: usize) -> Result<(), ()> {
        self.inner.cache_capacity(rows)
    }
    #[cfg(test)]
    fn observe_nested_input(&self, reused: bool) {
        self.inner.observe_nested_input(reused);
    }
    fn send(&self, mut response: IndexResponse) -> Result<(), ()> {
        if let IndexResponse::Batch { entries, .. } | IndexResponse::ReplaceAll { entries, .. } =
            &mut response
        {
            entries.retain_mut(|entry| {
                if let Some(projected) = self.project(&entry.path) {
                    entry.path = projected;
                }
                // Absolute rows can already name the chosen link, or become
                // that root during Windows namespace projection.
                entry.path != self.requested_root
            });
        }
        self.inner.send(response)
    }
}

#[cfg(not(windows))]
fn relative_to<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    path.strip_prefix(root).ok()
}

#[cfg(windows)]
fn relative_to<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    use std::os::windows::ffi::OsStrExt;
    fn fold_ascii(unit: u16) -> u16 {
        if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
            unit + 32
        } else {
            unit
        }
    }
    let mut parts = path.components();
    for root_part in root.components() {
        let path_part = parts.next()?;
        if !root_part
            .as_os_str()
            .encode_wide()
            .map(fold_ascii)
            .eq(path_part.as_os_str().encode_wide().map(fold_ascii))
        {
            return None;
        }
    }
    Some(parts.as_path())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::RootProjectionSink;
    use crate::path_utils::display_path_with_mode;

    #[test]
    #[ignore = "release measurement of the GUI path projection used by Walker"]
    fn perf_walker_root_projection() {
        #[cfg(not(windows))]
        let resolved = Path::new("physical/storage/projects/production/docs");
        #[cfg(windows)]
        let resolved = Path::new(r"\\?\C:\physical\storage\projects\production\docs");
        let requested = Path::new("chosen/link");
        let paths: Vec<_> = (0..100_000)
            .map(|i| resolved.join("reports").join(format!("資料-{i}.txt")))
            .collect();
        let walker = super::WalkerProjection::new(resolved, requested);
        let general = RootProjectionSink::new(&(), resolved, requested);
        for path in &paths {
            assert_eq!(walker.project(path), general.project(path));
        }
        let measure = |project: &dyn Fn(&Path) -> Option<PathBuf>| {
            let start = Instant::now();
            for path in &paths {
                std::hint::black_box(project(path).unwrap());
            }
            start.elapsed()
        };
        let mut times = [Vec::new(), Vec::new()];
        for round in 0..8 {
            for index in [round % 2, 1 - round % 2] {
                times[index].push(if index == 0 {
                    measure(&|p| general.project(p))
                } else {
                    measure(&|p| walker.project(p))
                });
            }
        }
        let [general, walker] = times.map(|mut t| {
            t.sort();
            (t[3] + t[4]) / 2
        });
        eprintln!("100k linked Walker paths, warm median general={general:?} walker={walker:?}");
    }

    #[test]
    fn walker_projection_matches_linked_root_and_retains_unmodified_paths() {
        let root = Path::new("physical/root");
        let requested = Path::new("chosen/link");
        let path = root.join("資料/alias-a/child.txt");
        assert_eq!(
            super::WalkerProjection::new(root, root).project(&path),
            None
        );
        assert_eq!(
            super::WalkerProjection::new(root, requested).project(&path),
            RootProjectionSink::new(&(), root, requested).project(&path)
        );
    }

    #[test]
    fn root_projection_preserves_aliases_and_unrelated_absolute_paths_without_io() {
        let resolved = Path::new("physical/root");
        let requested = Path::new("chosen/link");
        let sink = RootProjectionSink::new(&(), resolved, requested);
        for child in ["資料/entry.txt", "alias-a/entry.txt", "alias-b/entry.txt"] {
            assert_eq!(
                sink.project(&resolved.join(child)),
                Some(requested.join(child))
            );
        }
        for unchanged in [
            "physical/root-other/entry.txt",
            "outside/entry.txt",
            "physical/root/../outside.txt",
        ] {
            assert_eq!(sink.project(Path::new(unchanged)), None);
        }
    }

    #[test]
    fn root_projection_rewrites_batches_and_replacements_but_preserves_identity_and_source() {
        let (tx, rx) = mpsc::channel();
        let sink = RootProjectionSink::new(&tx, Path::new("physical"), Path::new("linked"));
        for replace in [false, true] {
            let entries = vec![IndexEntry {
                path: PathBuf::from("physical/alias/entry.txt"),
                kind: EntryKind::link_unknown(),
                kind_known: false,
            }];
            sink.send(if replace {
                IndexResponse::ReplaceAll {
                    request_id: 23,
                    entries,
                }
            } else {
                IndexResponse::Batch {
                    request_id: 23,
                    entries,
                }
            })
            .unwrap();
            match rx.recv().unwrap() {
                IndexResponse::Batch {
                    request_id,
                    entries,
                }
                | IndexResponse::ReplaceAll {
                    request_id,
                    entries,
                } => {
                    assert_eq!(request_id, 23);
                    assert_eq!(entries[0].path, Path::new("linked/alias/entry.txt"));
                    assert_eq!(entries[0].kind, EntryKind::link_unknown());
                    assert!(!entries[0].kind_known);
                }
                _ => panic!("unexpected response"),
            }
        }
        let source = IndexSource::FileList(PathBuf::from("physical/FileList.txt"));
        sink.send(IndexResponse::Started {
            request_id: 23,
            source: source.clone(),
        })
        .unwrap();
        match rx.recv().unwrap() {
            IndexResponse::Started {
                request_id: 23,
                source: actual,
            } => assert_eq!(actual, source),
            _ => panic!("source identity changed"),
        }
    }

    #[test]
    #[cfg(windows)]
    fn walker_projects_verbatim_drive_and_unc_roots_without_unicode_conversion() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        let name = OsString::from_wide(&[0xd800]);
        for (resolved, requested) in [
            (r"\\?\C:\Physical", r"D:\Linked"),
            (r"\\?\UNC\server\share\Physical", r"\\server\share\Linked"),
        ] {
            let root = Path::new(resolved);
            let alias = Path::new(requested);
            assert_eq!(
                super::WalkerProjection::new(root, alias).project(&root.join("資料").join(&name)),
                Some(alias.join("資料").join(&name))
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn root_projection_accepts_windows_drive_and_unc_namespaces_without_lossy_conversion() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        for (resolved, path, requested) in [
            (
                r"\\?\C:\Physical",
                r"c:\physical\資料\entry.txt",
                r"C:\Linked",
            ),
            (
                r"C:\Physical",
                r"\\?\C:\PHYSICAL\資料\entry.txt",
                r"C:\Linked",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\SHARE\physical\資料\entry.txt",
                r"C:\Linked",
            ),
        ] {
            let sink = RootProjectionSink::new(&(), Path::new(resolved), Path::new(requested));
            assert_eq!(
                sink.project(Path::new(path)),
                Some(Path::new(requested).join("資料").join("entry.txt"))
            );
        }
        let sink =
            RootProjectionSink::new(&(), Path::new(r"\\?\C:\Physical"), Path::new(r"C:\Linked"));
        let unpaired_surrogate = OsString::from_wide(&[0xd800]);
        assert_eq!(
            sink.project(&Path::new(r"C:\Physical").join(&unpaired_surrogate)),
            Some(Path::new(r"C:\Linked").join(unpaired_surrogate))
        );
        assert_eq!(sink.project(Path::new(r"C:\PhysicalOther\entry.txt")), None);
    }

    #[test]
    #[cfg(windows)]
    fn equal_root_projection_keeps_the_requested_windows_namespace() {
        for (resolved, requested, entry) in [
            (
                r"\\?\C:\Physical",
                r"C:\Physical",
                r"\\?\C:\Physical\資料\alias-a\entry.txt",
            ),
            (
                r"C:\Physical",
                r"C:\Physical",
                r"\\?\C:\Physical\資料\alias-a\entry.txt",
            ),
            (
                r"C:\Physical",
                r"C:\Physical",
                r"c:\PHYSICAL\資料\alias-a\entry.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical",
                r"\\?\UNC\server\share\Physical\資料\alias-a\entry.txt",
            ),
            (
                r"\\server\share\Physical",
                r"\\server\share\Physical",
                r"\\?\UNC\SERVER\SHARE\PHYSICAL\資料\alias-a\entry.txt",
            ),
            (
                r"\\?\C:\Physical",
                r"\\?\C:\Physical",
                r"C:\Physical\資料\alias-a\entry.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical\資料\alias-a\entry.txt",
            ),
        ] {
            let sink = RootProjectionSink::new(&(), Path::new(resolved), Path::new(requested));
            assert_eq!(
                sink.project(Path::new(entry)),
                Some(
                    Path::new(requested)
                        .join("資料")
                        .join("alias-a")
                        .join("entry.txt")
                ),
                "requested={requested:?}, resolved={resolved:?}, entry={entry:?}"
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn equal_root_projection_preserves_external_entries_and_wide_aliases() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        for (resolved, requested, unchanged) in [
            (
                r"\\?\C:\Physical",
                r"C:\Physical",
                r"C:\Physical\alias-a\entry.txt",
            ),
            (
                r"\\?\C:\Physical",
                r"C:\Physical",
                r"\\?\C:\PhysicalOther\entry.txt",
            ),
            (
                r"\\?\C:\Physical",
                r"C:\Physical",
                r"\\?\D:\Physical\entry.txt",
            ),
            (
                r"\\?\C:\Physical",
                r"C:\Physical",
                r"\\?\C:\Physical\..\outside.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical",
                r"\\server\share\Physical\alias-a\entry.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical",
                r"\\?\UNC\server\other-share\Physical\entry.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical",
                r"\\?\UNC\server\share\PhysicalOther\entry.txt",
            ),
            (
                r"\\?\UNC\server\share\Physical",
                r"\\server\share\Physical",
                r"\\?\UNC\server\share\Physical\..\outside.txt",
            ),
        ] {
            let sink = RootProjectionSink::new(&(), Path::new(resolved), Path::new(requested));
            assert_eq!(sink.project(Path::new(unchanged)), None, "{unchanged:?}");
        }

        let root_suffix = OsString::from_wide(&[0xd800]);
        let file_suffix = OsString::from_wide(&[0xdfff]);
        let requested = Path::new(r"C:\Physical").join(&root_suffix);
        let resolved = Path::new(r"\\?\C:\Physical").join(&root_suffix);
        let entry = resolved.join("alias-a").join(&file_suffix);
        let sink = RootProjectionSink::new(&(), &resolved, &requested);
        assert_eq!(
            sink.project(&entry),
            Some(requested.join("alias-a").join(file_suffix))
        );
    }

    #[test]
    #[cfg(windows)]
    fn equal_root_projection_rewrites_both_data_messages_without_changing_identity() {
        let requested = Path::new(r"C:\Physical");
        let resolved = Path::new(r"\\?\C:\Physical");
        let outside = PathBuf::from(r"\\?\C:\Outside\entry.txt");
        let (tx, rx) = mpsc::channel();
        let sink = RootProjectionSink::new(&tx, resolved, requested);
        for replace in [false, true] {
            let entries = vec![
                IndexEntry {
                    path: resolved.join("alias-a").join("entry.txt"),
                    kind: EntryKind::link_unknown(),
                    kind_known: false,
                },
                IndexEntry {
                    path: outside.clone(),
                    kind: EntryKind::link_unknown(),
                    kind_known: true,
                },
                IndexEntry {
                    path: PathBuf::from(r"c:\PHYSICAL"),
                    kind: EntryKind::link_unknown(),
                    kind_known: false,
                },
            ];
            sink.send(if replace {
                IndexResponse::ReplaceAll {
                    request_id: 23,
                    entries,
                }
            } else {
                IndexResponse::Batch {
                    request_id: 23,
                    entries,
                }
            })
            .unwrap();
            match rx.recv().unwrap() {
                IndexResponse::Batch {
                    request_id,
                    entries,
                }
                | IndexResponse::ReplaceAll {
                    request_id,
                    entries,
                } => {
                    assert_eq!(request_id, 23);
                    assert_eq!(entries[0].path, requested.join("alias-a").join("entry.txt"));
                    assert_eq!(entries[1].path, outside);
                    assert_eq!(entries.len(), 2);
                    assert_eq!(entries[0].kind, EntryKind::link_unknown());
                    assert_eq!(entries[1].kind, EntryKind::link_unknown());
                    assert!(!entries[0].kind_known);
                    assert!(entries[1].kind_known);
                }
                _ => panic!("unexpected response"),
            }
        }
        let source = IndexSource::FileList(resolved.join("FileList.txt"));
        sink.send(IndexResponse::Started {
            request_id: 23,
            source: source.clone(),
        })
        .unwrap();
        match rx.recv().unwrap() {
            IndexResponse::Started {
                request_id: 23,
                source: actual,
            } => assert_eq!(actual, source),
            _ => panic!("source identity changed"),
        }
    }

    fn linked_root_results(use_filelist: bool) {
        static NEXT_FIXTURE: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let fixture = std::env::temp_dir().join(format!(
            "flistwalker-linked-root-{}-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let physical = fixture.join("physical");
        let linked = fixture.join("linked");
        std::fs::create_dir_all(physical.join("資料")).unwrap();
        std::fs::write(physical.join("資料/entry.txt"), "test").unwrap();
        let outside = fixture.join("outside.txt");
        std::fs::write(&outside, "outside").unwrap();
        if use_filelist {
            std::fs::create_dir_all(physical.join("child")).unwrap();
            std::fs::write(physical.join("child/new.txt"), "new").unwrap();
            std::fs::write(physical.join("child/filelist.txt"), "new.txt\n").unwrap();
            std::fs::write(
                physical.join("FileList.txt"),
                format!(
                    "資料/entry.txt\n{}\n{}\nchild\nchild/old.txt\nchild/filelist.txt\n",
                    outside.display(),
                    linked.display()
                ),
            )
            .unwrap();
            // Windows requires write access to change the fixture timestamp.
            std::fs::OpenOptions::new()
                .write(true)
                .open(physical.join("FileList.txt"))
                .unwrap()
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(2))
                .unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&physical, &linked).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&linked)
            .arg(&physical)
            .output()
            .expect("create native junction")
            .status
            .success());

        let shutdown = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(HashMap::from([(7, 1)])));
        let (tx, _rx, mailboxes, handles) = spawn_index_worker(Arc::clone(&shutdown), latest);
        let mailbox = Arc::new(IndexResponseMailbox::new());
        mailboxes.lock().unwrap().insert(1, Arc::clone(&mailbox));
        tx.send(IndexRequest {
            request_id: 1,
            tab_id: 7,
            root: linked.clone(),
            use_filelist,
            include_files: true,
            include_dirs: true,
            max_depth: MaxDepth::unlimited(),
            follow_links: false,
            complete_walker_snapshot: false,
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut paths = Vec::new();
        let mut error = None;
        let mut replaced = false;
        loop {
            match mailbox.try_recv() {
                Some(IndexResponse::Batch { entries, .. }) => {
                    paths.extend(entries.into_iter().map(|entry| entry.path));
                }
                Some(IndexResponse::ReplaceAll { entries, .. }) => {
                    replaced = true;
                    paths = entries.into_iter().map(|entry| entry.path).collect();
                }
                Some(IndexResponse::Finished { .. }) => break,
                Some(IndexResponse::Failed { error: message, .. }) => {
                    error = Some(message);
                    break;
                }
                Some(IndexResponse::Canceled { .. }) => {
                    error = Some("unexpected cancellation".into());
                    break;
                }
                _ => {}
            }
            if Instant::now() >= deadline {
                error = Some("index timed out".into());
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        shutdown.store(true, Ordering::Relaxed);
        drop(tx);
        for handle in handles {
            handle.join().unwrap();
        }
        #[cfg(windows)]
        std::fs::remove_dir(&linked).unwrap();
        std::fs::remove_dir_all(&fixture).unwrap();
        assert!(error.is_none(), "{error:?}");
        let expected = linked.join("資料/entry.txt");
        assert!(
            paths.contains(&expected),
            "lexical linked Root lost: {paths:?}"
        );
        assert_eq!(
            display_path_with_mode(&expected, &linked, true),
            "資料/entry.txt"
        );
        if use_filelist {
            assert!(
                replaced,
                "nested FileList must exercise ReplaceAll projection"
            );
            assert!(!paths.contains(&linked), "empty display row: {paths:?}");
            assert!(paths.contains(&linked.join("child/new.txt")));
            assert!(!paths.iter().any(|path| path.ends_with("old.txt")));
            assert!(
                paths.contains(&outside),
                "outside absolute FileList entry changed"
            );
        }
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn linked_root_walker_results_use_relative_display() {
        linked_root_results(false);
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn linked_root_filelist_results_use_relative_display() {
        linked_root_results(true);
    }
}

#[cfg(all(test, windows))]
mod walker_projection_tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    fn check(resolved: &Path, requested: &Path, path: &Path, fast: bool) {
        let projection = WalkerProjection::new(resolved, requested);
        let expected = path.strip_prefix(resolved).ok().map(|s| requested.join(s));
        let projected = projection.project_exact(path);
        assert_eq!(projected.is_some(), fast, "{path:?} -> {requested:?}");
        // Path equality can hide changes to separators and namespace spelling.
        let spelling = |p: PathBuf| p.into_os_string();
        if fast {
            assert_eq!(projected.map(spelling), expected.clone().map(spelling));
        }
        assert_eq!(
            projection.project(path).map(spelling),
            expected.map(spelling)
        );
    }

    #[test]
    fn walker_projection_reuses_exact_windows_prefixes() {
        for (resolved, requested) in [
            (r"\\?\C:\Physical", r"C:\Linked"),
            (r"\\?\UNC\server\share\資料", r"\\server\share\Linked"),
            (r"\\?\C:\", r"C:\"),
            (r"C:\Physical\", r"C:/Linked/"),
            (r"C:\Physical", r"\\?\C:\Chosen"),
            (r"\\?\C:\Physical", "chosen/link"),
        ] {
            let root = Path::new(resolved);
            for name in [r"資料\#100% [A+B].tXt", ".hidden", "🙂.txt"] {
                check(root, Path::new(requested), &root.join(name), true);
            }
        }
    }

    #[test]
    fn walker_projection_keeps_native_fallback_outside_exact_windows_prefixes() {
        let root = Path::new(r"\\?\C:\Physical");
        let alias = Path::new(r"C:\Linked");
        for path in [
            r"\\?\C:\Physical",
            r"\\?\C:\PhysicalOther\x",
            r"\\?\C:\PHYSICAL\x",
            r"\\?\C:\Physical\\x",
            r"\\?\C:\Physical\x\..\y",
            r"\\?\C:\Physical\.\x",
            r"\\?\C:\Physical\C:\outside",
            r"\\?\C:\Physical\x/y",
        ] {
            check(root, alias, Path::new(path), false);
        }
        check(root, Path::new(r"C:\a\..\b"), &root.join("x"), false);
        let wide = OsString::from_wide(&[0xd800]);
        check(root, alias, &root.join(&wide), false);
        check(root, &alias.join(&wide), &root.join("x"), false);
        let wide_root = root.join(&wide);
        check(&wide_root, alias, &wide_root.join("x"), false);
    }
}

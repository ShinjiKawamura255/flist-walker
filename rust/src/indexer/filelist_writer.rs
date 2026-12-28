use crate::fs_atomic::{atomic_write_replaced_destination, AtomicWriteMetadata};
use crate::path_utils::path_key;
use anyhow::{Context, Result};
use std::any::Any;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use super::filelist_cache::{Generated, Generator};
use super::filelist_reader::{
    compare_filelist_path_precedence, filelist_candidate, looks_like_windows_absolute_path,
    read_filelist_snapshot, strip_wrapping_quotes,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileListWriteTargetKind {
    Root,
    Ancestor,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FileListReplacementPhase {
    Commit,
    Rollback,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileListWriteOptions {
    pub allow_root_overwrite: bool,
    pub propagate_to_ancestors: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileListWriteFailure {
    pub path: PathBuf,
    pub error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileListWriteStatus {
    Completed,
    Canceled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileListWriteReport {
    pub status: FileListWriteStatus,
    pub root_target: PathBuf,
    pub committed: Vec<PathBuf>,
    pub failed: Vec<FileListWriteFailure>,
    pub rolled_back: Vec<PathBuf>,
    pub rollback_failed: Vec<FileListWriteFailure>,
}

impl FileListWriteReport {
    fn completed(root_target: PathBuf) -> Self {
        Self {
            status: FileListWriteStatus::Completed,
            root_target,
            committed: Vec::new(),
            failed: Vec::new(),
            rolled_back: Vec::new(),
            rollback_failed: Vec::new(),
        }
    }

    fn preflight_failed(root_target: PathBuf, failure_path: PathBuf, error: impl ToString) -> Self {
        Self {
            status: FileListWriteStatus::Failed,
            root_target: root_target.clone(),
            committed: Vec::new(),
            failed: vec![FileListWriteFailure {
                path: failure_path,
                error: error.to_string(),
            }],
            rolled_back: Vec::new(),
            rollback_failed: Vec::new(),
        }
    }

    fn canceled(root_target: PathBuf) -> Self {
        Self {
            status: FileListWriteStatus::Canceled,
            root_target,
            committed: Vec::new(),
            failed: Vec::new(),
            rolled_back: Vec::new(),
            rollback_failed: Vec::new(),
        }
    }

    pub fn exit_code(&self) -> i32 {
        match self.status {
            FileListWriteStatus::Completed => 0,
            FileListWriteStatus::Canceled
                if self.failed.is_empty() && self.rollback_failed.is_empty() =>
            {
                130
            }
            FileListWriteStatus::Canceled | FileListWriteStatus::Failed => 1,
        }
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        for failure in self.failed.iter().chain(&self.rollback_failed) {
            parts.push(format!("{}: {}", failure.path.display(), failure.error));
        }
        if parts.is_empty() && self.status == FileListWriteStatus::Canceled {
            "filelist creation canceled".to_string()
        } else if parts.is_empty() {
            "filelist write failed".to_string()
        } else {
            parts.join("; ")
        }
    }
}

#[derive(Debug, Clone)]
struct PriorFileState {
    // Large manual overwrites need only the policy prefix in memory.
    // The full prior stream remains available for comparison and rollback.
    backup: Option<std::sync::Arc<super::filelist_cache::Spool>>,
    bytes: Option<Vec<u8>>,
    fingerprint: Option<FileMetadataFingerprint>,
    permissions: Option<fs::Permissions>,
    modified: Option<SystemTime>,
    accessed: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FileSystemObjectIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume_serial_number: u32,
    #[cfg(windows)]
    file_index: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileMetadataFingerprint {
    identity: FileSystemObjectIdentity,
    len: u64,
    modified: SystemTime,
    readonly: bool,
    #[cfg(unix)]
    mode: u32,
    #[cfg(windows)]
    file_attributes: u32,
}

#[derive(Debug, Clone)]
pub struct FileListWriteTarget {
    pub path: PathBuf,
    pub kind: FileListWriteTargetKind,
    content: Vec<u8>,
    kinds: Vec<u8>,
    generated: Option<std::sync::Arc<Generated>>,
    cache_part: Option<super::filelist_cache::StandalonePart>,
    // A text destination may replace a standalone list. Keep its binary
    // rollback state separate from the verified logical settings.
    prior_standalone: Option<Box<FileListWriteTarget>>,
    creation_ignore: Option<String>,
    // No portable copy existed at confirmation. Its creation is best effort
    // for text output, but required when explicitly removing the text.
    optional_pair: Option<Box<TextMirror>>,
    ancestor: Option<Box<ancestors::Append>>,
    prior: PriorFileState,
    parent_identity: FileSystemObjectIdentity,
    requested_root: Option<PathBuf>,
    preserve_mtime_on_success: bool,
    partial: bool,
}

#[derive(Debug, Clone)]
pub struct FileListWritePlan {
    root: PathBuf,
    root_target: PathBuf,
    targets: Vec<FileListWriteTarget>,
    // Snapshot the alternative output before requesting overwrite consent.
    prior_cache: Option<FileMetadataFingerprint>,
    // A pre-existing portable list must be kept in sync transactionally.
    mirror: Option<Box<TextMirror>>,
    // Root paths emitted by Create File List, excluding headers and ancestor edits.
    pub(crate) created_entries: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WalkedRoot {
    pub(crate) path: PathBuf,
    pub(crate) identity: FileSystemObjectIdentity,
    pub(crate) warnings: auto::Warnings,
}

impl WalkedRoot {
    // Unlike the GUI, standalone writers receive an already selected directory.
    // Check the final component before resolving any parent aliases.
    pub(crate) fn standalone(root: &Path) -> Result<Self> {
        let identity = filelist_directory_identity(root)?;
        Ok(Self {
            path: root.canonicalize()?,
            warnings: Default::default(),
            identity,
        })
    }

    pub(crate) fn capture(resolved: &Path) -> Result<Self> {
        Ok(Self {
            path: resolved.to_owned(),
            identity: filelist_directory_identity(resolved)?,
            warnings: Default::default(),
        })
    }
}

impl FileListWriteTarget {
    fn prior_text(&self) -> &[u8] {
        self.prior
            .bytes
            .as_deref()
            .or_else(|| {
                self.prior_standalone
                    .as_ref()
                    .map(|cache| cache.content.as_slice())
            })
            .unwrap_or_default()
    }

    fn capture_standalone(
        &mut self,
        cancel: &impl Fn() -> bool,
    ) -> Result<Option<FileMetadataFingerprint>> {
        if self.prior.bytes.is_some() {
            return Ok(None);
        }
        let path = self.path.with_file_name(super::filelist_cache::CACHE_NAME);
        let fingerprint = inspect_filelist_target(&path)
            .ok()
            .flatten()
            .and_then(|meta| file_metadata_fingerprint(&path, &meta).ok());
        if fingerprint.is_some() && super::filelist_cache::standalone(&path) {
            let mut cache = prepare_filelist_target(path, TargetRead::Manual, cancel)?;
            anyhow::ensure!(
                cache.parent_identity == self.parent_identity
                    && cache.prior.fingerprint == fingerprint,
                "FileList.cache changed while planning"
            );
            // A damaged cache cannot contribute settings or rows. A new text
            // list can still be created, subject to checking the original bytes.
            if let Ok((text, kinds)) =
                super::filelist_cache::standalone_snapshot(&cache.path, cancel)
            {
                cache.content = text;
                cache.kinds = kinds;
            }
            anyhow::ensure!(!cancel(), "filelist creation canceled");
            revalidate_filelist_target(&cache)?;
            self.prior_standalone = Some(Box::new(cache));
        }
        Ok(fingerprint)
    }
}

fn prepare_cache_part(path: PathBuf, cancel: &impl Fn() -> bool) -> Result<FileListWriteTarget> {
    let check = || -> Result<()> {
        anyhow::ensure!(!cancel(), "Canceled");
        anyhow::ensure!(
            inspect_filelist_target(&path)?.is_none() || super::filelist_cache::generated(&path),
            "Refusing to replace unrelated {}",
            path.display()
        );
        Ok(())
    };
    check()?;
    let target = prepare_filelist_target(path.clone(), TargetRead::Manual, cancel)?;
    check()?;
    Ok(target)
}

// Capture both sidecars before scanning or asking about an overwrite. A
// disposable accelerator must never become a standalone list by accident.
#[derive(Debug, Clone)]
struct TextMirror {
    cache: FileListWriteTarget,
    heatmap: FileListWriteTarget,
}

impl TextMirror {
    fn capture(
        source: &FileListWriteTarget,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Option<Box<Self>>> {
        use super::filelist_cache::{standalone, CACHE_NAME, HEATMAP_NAME};
        if source.prior.bytes.is_none() || super::is_cache_list(&source.path) {
            return Ok(None);
        }
        let path = source.path.with_file_name(CACHE_NAME);
        if !standalone(&path) {
            return Ok(None);
        }
        let cache = prepare_cache_part(path, &cancel)?;
        let heatmap = prepare_cache_part(source.path.with_file_name(HEATMAP_NAME), &cancel)?;
        anyhow::ensure!(
            cache.parent_identity == source.parent_identity
                && heatmap.parent_identity == source.parent_identity
                && cache.prior.bytes.is_some()
                && standalone(&cache.path),
            "FileList.cache changed while planning"
        );
        Ok(Some(Box::new(Self { cache, heatmap })))
    }

    fn capture_new(source: &FileListWriteTarget, cancel: &impl Fn() -> bool) -> Result<Box<Self>> {
        use super::filelist_cache::{standalone, CACHE_NAME, HEATMAP_NAME};
        let cache = prepare_cache_part(source.path.with_file_name(CACHE_NAME), cancel)?;
        let heatmap = prepare_cache_part(source.path.with_file_name(HEATMAP_NAME), cancel)?;
        anyhow::ensure!(
            cache.parent_identity == source.parent_identity
                && heatmap.parent_identity == source.parent_identity
                && !standalone(&cache.path),
            "FileList.cache changed while planning"
        );
        Ok(Box::new(Self { cache, heatmap }))
    }

    fn stage(
        &mut self,
        source: &FileListWriteTarget,
        text: &[u8],
        kinds: &[u8],
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        self.stage_with_reuse(source, text, kinds, None, cancel)
    }

    fn stage_with_reuse(
        &mut self,
        source: &FileListWriteTarget,
        text: &[u8],
        kinds: &[u8],
        reuse: Option<super::filelist_cache::Reuse>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        let canonical = if source.generated.is_none() {
            auto::mirror_text(
                source.path.parent().context("Missing FileList root")?,
                text,
                cancel,
            )?
        } else {
            Cow::Borrowed(text)
        };
        // Reuse spans have byte offsets into the exact updated text. Any
        // normalization, even stripping a BOM, invalidates those offsets.
        let reuse = reuse.filter(|_| std::ptr::eq(canonical.as_ref(), text));
        self.stage_rows(source, &canonical, kinds, reuse, cancel)
    }

    fn stage_rows(
        &mut self,
        source: &FileListWriteTarget,
        text: &[u8],
        kinds: &[u8],
        reuse: Option<super::filelist_cache::Reuse>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        let parts = super::filelist_cache::standalone_parts_with_reuse(
            &self.cache.path,
            source.generated.as_ref(),
            text,
            kinds,
            &cancel,
            reuse,
        )
        .context("Cannot synchronize FileList.cache. Check the text list and cache limits.")?;
        for (target, part) in [&mut self.heatmap, &mut self.cache].into_iter().zip(parts) {
            target.requested_root.clone_from(&source.requested_root);
            target.cache_part = Some(part);
        }
        Ok(())
    }

    fn targets(&self) -> [&FileListWriteTarget; 2] {
        [&self.heatmap, &self.cache]
    }

    fn current(&self) -> std::io::Result<bool> {
        for target in self.targets() {
            revalidate_filelist_target(target)?;
            let Some(part) = &target.cache_part else {
                return Err(std::io::Error::other("Missing prepared cache data"));
            };
            if target.prior.bytes.is_none() || !part.matches(&target.path)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn publish_local(&self, list: &Path, cancel: &impl Fn() -> bool) {
        // Reuse the encoded frames. Publication verifies the exact text digest,
        // so a normalized mirror cannot be used to accelerate different bytes.
        if let Some(part) = &self.cache.cache_part {
            let _ = part.data.publish(list, None, cancel);
        }
    }
}

// The cache is the authoritative artifact. Commit the heatmap first and
// retain the original binary snapshots for comparison and rollback.
fn standalone_pair_plan(
    mut cache: FileListWriteTarget,
    [maps, data]: [super::filelist_cache::StandalonePart; 2],
    created_entries: usize,
    cancel: &impl Fn() -> bool,
) -> Result<FileListWritePlan> {
    let root = cache
        .path
        .parent()
        .context("Missing FileList root")?
        .to_owned();
    anyhow::ensure!(
        cache.path == root.join(data.name),
        "Invalid cache destination"
    );
    let mut heatmap = prepare_cache_part(root.join(maps.name), cancel)?;
    anyhow::ensure!(
        heatmap.parent_identity == cache.parent_identity,
        "FileList root changed"
    );
    heatmap.requested_root.clone_from(&cache.requested_root);
    heatmap.cache_part = Some(maps);
    cache.cache_part = Some(data);
    cache.content = Vec::new();
    cache.kinds = Vec::new();
    Ok(FileListWritePlan {
        root,
        root_target: cache.path.clone(),
        prior_cache: None,
        mirror: None,
        targets: vec![heatmap, cache],
        created_entries,
    })
}

fn standalone_update_plan(
    target: FileListWriteTarget,
    cancel: &impl Fn() -> bool,
) -> Result<FileListWritePlan> {
    check_cache_root_selection(&target.path, cancel)?;
    let parts = super::filelist_cache::standalone_parts(
        &target.path,
        None,
        &target.content,
        &target.kinds,
        cancel,
    )?;
    standalone_pair_plan(target, parts, 0, cancel)
}

impl FileListWritePlan {
    fn mirror_source(&self) -> Option<&FileListWriteTarget> {
        self.targets.last().filter(|_| self.mirror.is_some())
    }

    fn stage_mirror(&mut self, cancel: &dyn Fn() -> bool) -> Result<()> {
        self.stage_mirror_with_reuse(None, cancel)
    }

    fn stage_mirror_with_reuse(
        &mut self,
        reuse: Option<super::filelist_cache::Reuse>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<()> {
        if let Some(mirror) = &mut self.mirror {
            let source = self.targets.last().context("Missing text source")?;
            mirror.stage_with_reuse(source, &source.content, &source.kinds, reuse, cancel)?;
        }
        Ok(())
    }

    pub(crate) fn existing_output(&self) -> Option<PathBuf> {
        self.existing_root_target().map(Path::to_owned).or_else(|| {
            self.targets.iter().find_map(|target| {
                target
                    .prior_standalone
                    .as_ref()
                    .map(|cache| cache.path.clone())
            })
        })
    }

    pub(super) fn standalone_plan(&self, cancel: &impl Fn() -> bool) -> Result<Self> {
        let root = self
            .targets
            .iter()
            .find(|target| target.kind == FileListWriteTargetKind::Root)
            .context("Missing FileList root")?;
        anyhow::ensure!(root.prior.bytes.is_none(), "FileList.txt already exists");
        validate_requested_root(root)?;
        let path = self.root.join(super::filelist_cache::CACHE_NAME);
        check_cache_root_selection(&path, cancel)?;
        let mut plan = self.pair_only(root, cancel)?;
        let TextMirror { cache, heatmap } = *plan.mirror.take().context("Missing cache output")?;
        let current = inspect_filelist_target(&path)?
            .map(|meta| file_metadata_fingerprint(&path, &meta))
            .transpose()?;
        anyhow::ensure!(
            current == self.prior_cache && cache.prior.fingerprint == self.prior_cache,
            "FileList.cache changed after confirmation"
        );
        let child = root
            .requested_root
            .as_ref()
            .unwrap_or(&self.root)
            .join(super::filelist_cache::CACHE_NAME);
        for parent in self
            .targets
            .iter()
            .filter(|target| target.kind == FileListWriteTargetKind::Ancestor)
        {
            anyhow::ensure!(!cancel(), "Canceled");
            plan.targets.push(parent.for_cache_child(&child)?);
        }
        plan.root_target = path;
        plan.targets.extend([heatmap, cache]);
        Ok(plan)
    }

    pub(crate) fn write_standalone(
        &self,
        cancel: &impl Fn() -> bool,
    ) -> std::result::Result<(), Box<FileListWriteReport>> {
        let cache = self.root.join(super::filelist_cache::CACHE_NAME);
        let plan = self.standalone_plan(cancel).map_err(|error| {
            Box::new(if cancel() {
                FileListWriteReport::canceled(cache.clone())
            } else {
                FileListWriteReport::preflight_failed(cache.clone(), cache.clone(), error)
            })
        })?;
        let (report, _) = commit_filelist_write_plan(&plan, self, cancel);
        if report.status == FileListWriteStatus::Completed {
            Ok(())
        } else {
            Err(Box::new(report))
        }
    }

    fn pair_only(&self, source: &FileListWriteTarget, cancel: &impl Fn() -> bool) -> Result<Self> {
        let pair = if let Some(pair) = &self.mirror {
            pair.clone()
        } else {
            let mut pair = source
                .optional_pair
                .clone()
                .context(super::CacheSkip::SharedStorage)?;
            pair.stage_rows(source, &source.content, &source.kinds, None, cancel)?;
            pair
        };
        Ok(Self {
            root: self.root.clone(),
            root_target: source.path.clone(),
            prior_cache: None,
            mirror: Some(pair),
            targets: Vec::new(),
            created_entries: self.created_entries,
        })
    }

    // The walker saw the text while it still existed. Remove its row before
    // hashing, encoding or applying the user's settings to the new cache.
    pub(crate) fn exclude_replaced_text(&mut self, cancel: &impl Fn() -> bool) -> Result<()> {
        let [source] = self.targets.as_mut_slice() else {
            anyhow::bail!("Cache only cannot update ancestor lists");
        };
        if let Some(generated) = &source.generated {
            if generated.needs_filter {
                let mut text = String::new();
                source.generated = generated
                    .filter_managed(&source.path, &mut source.kinds, &mut text, cancel)?
                    .map(std::sync::Arc::new);
                source.content = text.into_bytes();
            }
        } else {
            let mut offset = 0;
            // A valid conversion has exactly one text spelling and the writer
            // has already removed duplicates and management artifacts.
            for (index, line) in std::str::from_utf8(&source.content)?
                .split_inclusive('\n')
                .enumerate()
            {
                if index % 1024 == 0 {
                    anyhow::ensure!(!cancel(), "Canceled");
                }
                if auto::excluded(&source.path, line.trim_end_matches('\n')) {
                    source.content.drain(offset..offset + line.len());
                    source.kinds.remove(index);
                    break;
                }
                offset += line.len();
            }
        }
        self.created_entries = source.kinds.len();
        Ok(())
    }

    // Only the separate, explicitly confirmed GUI action may remove a text
    // list. Until the final unlink the text remains the authoritative copy.
    pub(crate) fn write_cache_replacing_text(
        &self,
        cancel: &impl Fn() -> bool,
    ) -> std::result::Result<(), Box<FileListWriteReport>> {
        let error = |error: anyhow::Error| {
            Box::new(if cancel() {
                FileListWriteReport::canceled(self.root_target.clone())
            } else {
                FileListWriteReport::preflight_failed(
                    self.root_target.clone(),
                    self.root_target.clone(),
                    error,
                )
            })
        };
        let [source] = self.targets.as_slice() else {
            return Err(error(anyhow::anyhow!(
                "Cache only cannot update ancestor lists"
            )));
        };
        let check_source = || -> std::io::Result<()> {
            if source.partial
                || source.prior.bytes.is_none()
                || source.kind != FileListWriteTargetKind::Root
            {
                return Err(std::io::Error::other(
                    "Cache only requires a complete scan and one unchanged text list",
                ));
            }
            for entry in fs::read_dir(&self.root)? {
                check_canceled(cancel)?;
                if filelist_candidate(&entry?).is_some_and(|path| path != source.path) {
                    return Err(std::io::Error::other("Multiple text lists. Keep only one FileList.txt before switching to Cache only."));
                }
            }
            // The second check runs after our own cache became visible.
            // Validate the original text independently of its new companion.
            validate_requested_root(source)?;
            revalidate_filelist_state(source, false, source.prior.fingerprint.as_ref())
        };
        check_source().map_err(|e| error(e.into()))?;
        let plan = self.pair_only(source, cancel).map_err(error)?;
        let lease = auto::reserve_write(&plan).map_err(error)?;
        let check = || -> std::io::Result<()> {
            if cancel() {
                return Err(std::io::Error::other(ReplacementCanceled));
            }
            if lease.as_ref().is_none_or(|lease| !lease.current()) {
                return Err(std::io::Error::other("FileList update lock lost"));
            }
            Ok(())
        };
        let report = execute_and_finalize(
            &plan,
            cancel,
            &mut |target, bytes, phase, fp| {
                write_filelist_target_guarded(
                    target,
                    bytes,
                    phase,
                    fp,
                    Some(source),
                    || check_canceled(cancel),
                    check,
                )
            },
            &|committed| {
                check()?;
                check_source()?;
                // The directory walk and full text comparison can take time.
                // Recheck the lease, cancellation and all three identities
                // after that pass, immediately before the irreversible step.
                check()?;
                validate_requested_root(source)?;
                for (target, fingerprint) in committed {
                    check_fingerprint(&target.path, fingerprint.as_ref())?;
                }
                check_fingerprint(&source.path, source.prior.fingerprint.as_ref())?;
                fs::remove_file(&source.path)
            },
        );
        if report.status == FileListWriteStatus::Completed {
            Ok(())
        } else {
            Err(Box::new(report))
        }
    }

    fn publish_new_pair(
        &self,
        source: &FileListWriteTarget,
        committed: Option<&FileMetadataFingerprint>,
        cancel: &impl Fn() -> bool,
    ) -> std::result::Result<(), super::CacheSkip> {
        use super::CacheSkip;
        let plan = self.pair_only(source, cancel).map_err(|e| {
            if cancel() {
                CacheSkip::Canceled
            } else {
                e.downcast_ref::<CacheSkip>()
                    .copied()
                    .unwrap_or(CacheSkip::SharedStorage)
            }
        })?;
        let check = || -> std::io::Result<()> {
            check_canceled(cancel)?;
            validate_requested_root(source)?;
            check_root_selection(source)?;
            if filelist_directory_identity(&self.root).map_err(std::io::Error::other)?
                != source.parent_identity
            {
                return Err(std::io::Error::other(
                    "FileList root changed during cache creation",
                ));
            }
            check_fingerprint(&source.path, committed)
        };
        let report = execute_and_finalize(
            &plan,
            cancel,
            &mut |target, bytes, phase, fp| {
                write_filelist_target_checked(
                    target,
                    bytes,
                    phase,
                    fp,
                    || check_canceled(cancel),
                    || Ok(()),
                    check,
                )
            },
            &|_| {
                check()?;
                if let Some(generated) = &source.generated {
                    // Private publication validates the complete committed text
                    // even when storage is unavailable. Share that single scan.
                    match generated.publish(&source.path, None, cancel) {
                        Ok(()) | Err(CacheSkip::Storage) => return check(),
                        Err(CacheSkip::Canceled) => {
                            return Err(std::io::Error::other(ReplacementCanceled))
                        }
                        Err(CacheSkip::SourceUnavailable | CacheSkip::TooSmall) => {}
                        Err(_) => {
                            return Err(std::io::Error::other(
                                "FileList changed during cache creation",
                            ))
                        }
                    }
                }
                revalidate_filelist_state(source, true, committed)
            },
        );
        match report.status {
            FileListWriteStatus::Completed => Ok(()),
            FileListWriteStatus::Canceled => Err(CacheSkip::Canceled),
            FileListWriteStatus::Failed => Err(CacheSkip::SharedStorage),
        }
    }

    // Reuse the preflight target (including its original fingerprint, parent
    // identity and rollback data). Never re-open an edited list as a new baseline.
    pub(crate) fn use_observed_rows<'a>(
        &mut self,
        entries: impl Iterator<Item = (&'a Path, u8)>,
        cancel: &impl Fn() -> bool,
    ) -> Result<()> {
        let target = self
            .targets
            .iter_mut()
            .find(|t| t.kind == FileListWriteTargetKind::Root)
            .context("Missing FileList target")?;
        anyhow::ensure!(
            target.partial && (target.prior.bytes.is_some() || target.prior_standalone.is_some()),
            "Missing partial overwrite"
        );
        target.generated = None;
        target.content = Vec::new();
        target.kinds = Vec::new();
        let (text, kinds, generated) = serialize_filelist(
            entries,
            target.requested_root.as_deref().unwrap_or(&self.root),
            Some(&target.path),
            None,
            cancel,
            append_checked_line,
        )?;
        target.content = text.into_bytes();
        target.generated = generated.map(std::sync::Arc::new);
        target.kinds = kinds;
        self.created_entries = target.kinds.len();
        Ok(())
    }

    pub fn root_target(&self) -> &Path {
        &self.root_target
    }

    pub(crate) fn existing_root_target(&self) -> Option<&Path> {
        // Consent follows the snapshot we may replace. A transient stat
        // failure must never turn a planned overwrite into a new file.
        self.targets
            .iter()
            .find(|target| {
                target.kind == FileListWriteTargetKind::Root && target.prior.bytes.is_some()
            })
            .map(|target| target.path.as_path())
    }

    pub fn targets(&self) -> &[FileListWriteTarget] {
        &self.targets
    }

    pub fn into_root_only(mut self) -> Self {
        self.targets
            .retain(|target| target.kind == FileListWriteTargetKind::Root);
        self
    }
}

pub fn build_filelist_text(entries: &[PathBuf], root: &Path) -> String {
    // Keep the infallible lexical API usable with arbitrary paths. All disk
    // writes and the fallible builder check representability before publishing.
    serialize_filelist(
        entries.iter().map(|p| (p.as_path(), 0)),
        root,
        None,
        None,
        &|| false,
        |text, line, _| {
            append_path(text, "", line);
            Ok(())
        },
    )
    .expect("infallible lexical formatting")
    .0
}

pub fn build_filelist_text_cancellable<C>(
    entries: &[PathBuf],
    root: &Path,
    should_cancel: &C,
) -> Result<String>
where
    C: Fn() -> bool,
{
    serialize_filelist(
        entries.iter().map(|p| (p.as_path(), 0)),
        root,
        None,
        None,
        should_cancel,
        append_checked_line,
    )
    .map(|(text, _, _)| text)
}

fn link_snapshot_code(path: &Path) -> u8 {
    match crate::walker_runtime::link_target_is_dir(path) {
        Some(false) => 4,
        Some(true) => 5,
        None => 3,
    }
}

fn serialize_filelist<'a, 'walk: 'a>(
    entries: impl Iterator<Item = (&'walk Path, u8)>,
    root: &Path,
    stage: Option<&Path>,
    retained: Option<RetainedRows<'a>>,
    should_cancel: &impl Fn() -> bool,
    append: impl Fn(&mut String, &str, &Path) -> Result<()>,
) -> Result<(String, Vec<u8>, Option<Generated>)> {
    let root_canonical = root.canonicalize().ok();
    let prefix = root.to_str().filter(|_| root.is_absolute()).map(|s| {
        let mut prefix = s.to_owned();
        if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
            prefix.push(std::path::MAIN_SEPARATOR);
        }
        prefix
    });
    let capacity = entries
        .size_hint()
        .1
        .unwrap_or(0)
        .min(super::FILELIST_RESERVE_ROWS);
    let mut seen = HashSet::with_capacity(capacity);
    let mut owned = HashSet::<String>::new();
    let mut generator = Generator::default();
    let reserve = capacity * super::FILELIST_ESTIMATED_ROW_BYTES;
    let mut text = String::with_capacity(if stage.is_some() {
        reserve.min(256 * 1024)
    } else {
        reserve
    });
    let mut kinds = Vec::with_capacity(capacity);
    let mut insert = |line: Cow<'a, str>, entry: &Path, kind| -> Result<()> {
        // Even a manual mirror uses the shared writer lease. Preserve the
        // manual list's own text entry while excluding root control files.
        if line.starts_with('.') && stage.is_some_and(|list| auto::excluded(list, &line)) {
            return Ok(());
        }
        let start = text.len();
        append(&mut text, &line, entry)?;
        text.push('\n');
        let unique = match line {
            Cow::Borrowed(s) => (owned.is_empty() || !owned.contains(s)) && seen.insert(s),
            Cow::Owned(s) => !seen.contains(s.as_str()) && owned.insert(s),
        };
        if !unique {
            text.truncate(start);
        } else {
            kinds.push(kind);
            if let Some(list) = stage {
                generator.flush(list, &mut text, &kinds, false, should_cancel)?;
            }
        }
        Ok(())
    };
    for (entry, kind) in entries {
        if should_cancel() {
            anyhow::bail!("filelist creation canceled");
        }
        // Borrow only an exact, component-delimited, already normalized suffix.
        // Aliases, invalid Unicode and nonstandard spellings use the original
        // resolver and participate in the same first-occurrence ordering.
        let relative = prefix
            .as_deref()
            .and_then(|p| entry.to_str()?.strip_prefix(p))
            .or_else(|| {
                // A walker can return an absolute canonical path for a relative
                // or non-verbatim root. Preserve lexical precedence for aliases.
                entry
                    .strip_prefix(root)
                    .ok()
                    .or_else(|| entry.strip_prefix(root_canonical.as_deref()?).ok())?
                    .to_str()
            });
        let line = match relative.filter(|s| already_normalized(s)) {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Owned(filelist_line_for_entry(
                entry,
                root,
                root_canonical.as_deref(),
            )),
        };
        // Only the cache of a nested directory without a text source
        // represents a child list. Never include the root's own artifacts.
        if stage.is_some()
            && super::filelist_cache::generated(entry)
            && !(line.contains(['/', '\\']) && super::standalone_child_cache(entry))
        {
            continue;
        }
        // Only probe links observed by the Walker. Never open a retained
        // path from a previous list or reclassify ordinary files here.
        let kind = if kind == 3 && stage.is_some() {
            link_snapshot_code(entry)
        } else {
            kind
        };
        insert(line, entry, kind)?;
    }
    if let Some(rows) = retained {
        rows.append_to(root, should_cancel, insert)?;
    }
    if let Some(list) = stage {
        generator.flush(list, &mut text, &kinds, true, should_cancel)?;
    }
    let generated = generator.finish(&kinds);
    Ok((text, kinds, generated))
}

// The reader trims and skips comments before removing one pair of quotes.
// Quoting the entire spelling also preserves literal matching quote pairs.
fn needs_quotes(dir: &str, name: &str) -> bool {
    let start = if dir.is_empty() { name } else { dir };
    start.starts_with(['#', '\u{feff}', '\'', '"'])
        || start.trim_start() != start
        || name.trim_end() != name
}

pub(super) fn append_path(text: &mut String, dir: &str, name: &str) {
    let quote = needs_quotes(dir, name);
    if quote {
        text.push('"');
    }
    text.push_str(dir);
    text.push_str(name);
    if quote {
        text.push('"');
    }
}

fn append_checked_line(text: &mut String, line: &str, entry: &Path) -> Result<()> {
    let start = text.len();
    append_path(text, "", line);
    anyhow::ensure!(
        !line.is_empty()
            && !line.contains(['\n', '\r', '\0'])
            && !(cfg!(unix) && line.contains('\\'))
            && entry.to_str().is_some()
            && text.len() - start <= super::filelist_reader::FILELIST_MAX_LINE_PAYLOAD_BYTES,
        "FileList cannot represent path {entry:?}. Rename the item and retry."
    );
    Ok(())
}

fn already_normalized(line: &str) -> bool {
    // A drive prefix in a later component changes how PathBuf::push resolves it.
    #[cfg(windows)]
    if line.contains(':') {
        return false;
    }
    super::filelist_cache::safe_relative(line)
}

pub(super) fn filelist_line_for_entry(
    entry: &Path,
    root_lexical: &Path,
    root_canonical: Option<&Path>,
) -> String {
    if let Ok(relative) = entry.strip_prefix(root_lexical) {
        return normalize_relative_lexically(relative)
            .to_string_lossy()
            .to_string();
    }
    if let Some(root) = root_canonical {
        if let Ok(relative) = entry.strip_prefix(root) {
            return normalize_relative_lexically(relative)
                .to_string_lossy()
                .to_string();
        }
    }

    if let Some(root) = root_canonical {
        if let Ok(canonical_entry) = entry.canonicalize() {
            if let Ok(relative) = canonical_entry.strip_prefix(root) {
                return relative.to_string_lossy().to_string();
            }
            return canonical_entry.to_string_lossy().to_string();
        }
    }

    entry.to_string_lossy().to_string()
}

fn normalize_relative_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let popped = out.pop();
                if !popped {
                    out.push(component.as_os_str());
                }
            }
            Component::Normal(segment) => out.push(segment),
            Component::RootDir | Component::Prefix(_) => out.push(component.as_os_str()),
        }
    }
    out
}

pub(crate) fn filelist_modified_time(path: &Path) -> Option<SystemTime> {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
}

#[cfg(test)]
pub(crate) fn annotate_write_target_error(out: &Path, err: std::io::Error) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return anyhow::anyhow!(
            "permission denied while writing {}. destination directory may be protected (for example C:\\ root/UAC), existing FileList.txt may be read-only, or another process may be locking the file. original error: {}",
            out.display(),
            err
        );
    }
    anyhow::Error::new(err)
}

pub(crate) fn visit_ancestor_directories(path: &Path, mut visit: impl FnMut(&Path) -> bool) {
    let mut current = path.parent();
    while let Some(ancestor) = current {
        if !visit(ancestor) {
            break;
        }
        current = ancestor.parent();
    }
}

fn find_all_filelists_in_directory(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut matches = Vec::new();
    let mut seen = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Some(path) = filelist_candidate(&entry) else {
            continue;
        };
        if seen.insert(path.clone()) {
            matches.push(path);
        }
    }
    matches.sort_by(|left, right| compare_filelist_path_precedence(left, right));
    Ok(matches)
}

fn preferred_root_filelist_write_target(root: &Path) -> std::io::Result<PathBuf> {
    Ok(find_all_filelists_in_directory(root)?
        .into_iter()
        .next()
        .unwrap_or_else(|| root.join("FileList.txt")))
}

fn check_cache_root_selection(path: &Path, cancel: &impl Fn() -> bool) -> std::io::Result<()> {
    let root = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing FileList root"))?;
    if super::filelist_reader::has_text_candidate(root, || check_canceled(cancel))? {
        return Err(std::io::Error::other("FileList selection changed"));
    }
    Ok(())
}

// Only an existing highest-priority list cannot be displaced by a sibling.
// An absent default target must yield to any newly created spelling.
fn check_root_selection(target: &FileListWriteTarget) -> std::io::Result<()> {
    let path = &target.path;
    if super::is_cache_list(path) {
        return check_cache_root_selection(path, &|| false);
    }
    let root = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing FileList root"))?;
    if (target.prior.bytes.is_some() && path.file_name().is_some_and(|s| s == "FileList.txt"))
        || preferred_root_filelist_write_target(root)? == *path
    {
        return Ok(());
    }
    Err(std::io::Error::other("FileList selection changed"))
}

#[derive(Debug)]
pub(crate) struct AncestorFileListDiscovery {
    pub(crate) candidates: Vec<PathBuf>,
    scan_complete: bool,
}

impl AncestorFileListDiscovery {
    pub(crate) fn next_ancestor<'a>(&self, directory: &'a Path) -> Option<&'a Path> {
        self.scan_complete.then(|| directory.parent()).flatten()
    }
}

pub(crate) fn sort_and_deduplicate_filelist_candidates_by<F>(
    candidates: &mut Vec<PathBuf>,
    mut resolve_identity: F,
) where
    F: FnMut(&Path) -> PathBuf,
{
    candidates.sort_by(|left, right| compare_filelist_path_precedence(left, right));
    let mut seen = HashSet::new();
    candidates.retain(|candidate| seen.insert(path_key(&resolve_identity(candidate))));
}

fn filelist_candidate_identity(path: &Path) -> PathBuf {
    // A case-insensitive macOS volume can report both canonical spellings as
    // files even though they address one directory entry. Resolve regular-file
    // aliases before deduplication, but keep symlinks lexical so the later
    // target-safety check can reject them instead of hiding them behind a peer.
    if fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        return path.to_path_buf();
    }
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn sort_and_deduplicate_filelist_candidates(candidates: &mut Vec<PathBuf>) {
    sort_and_deduplicate_filelist_candidates_by(candidates, filelist_candidate_identity);
}

pub(crate) fn finalize_ancestor_filelist_discovery(
    mut directly_proven: Vec<PathBuf>,
    scan: std::result::Result<Vec<PathBuf>, (Vec<PathBuf>, std::io::Error)>,
) -> AncestorFileListDiscovery {
    let scan_complete = scan.is_ok();
    if let Ok(scanned) = scan {
        directly_proven.extend(scanned);
    }
    // Partial scan results are untrusted after any iterator error. Only
    // canonical paths proven independently may remain eligible.
    sort_and_deduplicate_filelist_candidates(&mut directly_proven);
    AncestorFileListDiscovery {
        candidates: directly_proven,
        scan_complete,
    }
}

fn discover_ancestor_filelists_in_directory(dir: &Path) -> AncestorFileListDiscovery {
    let directly_proven = ["FileList.txt", "filelist.txt"]
        .into_iter()
        .map(|name| dir.join(name))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();

    let mut scanned = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            return finalize_ancestor_filelist_discovery(directly_proven, Err((scanned, error)))
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                return finalize_ancestor_filelist_discovery(directly_proven, Err((scanned, error)))
            }
        };
        if let Some(path) = filelist_candidate(&entry) {
            scanned.push(path);
        }
    }
    if directly_proven.is_empty() && scanned.is_empty() {
        let cache = dir.join(super::filelist_cache::CACHE_NAME);
        if super::filelist_cache::standalone(&cache) {
            scanned.push(cache);
        }
    }
    finalize_ancestor_filelist_discovery(directly_proven, Ok(scanned))
}

pub(crate) fn normalize_filelist_entry_for_text_compare(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let raw = strip_wrapping_quotes(trimmed);
    if raw.is_empty() {
        return None;
    }

    let normalized = if looks_like_windows_absolute_path(raw) || raw.starts_with("//") {
        raw.replace('\\', "/").to_ascii_lowercase()
    } else {
        let lexical = normalize_relative_lexically(Path::new(&raw.replace('\\', "/")));
        lexical.to_string_lossy().replace('\\', "/")
    };
    let normalized = normalized.trim_start_matches("./").to_string();
    if normalized.is_empty() {
        None
    } else {
        Some(normalized)
    }
}

fn child_filelist_reference_keys(parent_dir: &Path, child_filelist: &Path) -> HashSet<String> {
    let mut keys = HashSet::new();
    let parent_canonical = parent_dir.canonicalize().ok();
    let relative = filelist_line_for_entry(child_filelist, parent_dir, parent_canonical.as_deref());
    let mut encoded = String::new();
    append_path(&mut encoded, "", &relative);
    if let Some(key) = normalize_filelist_entry_for_text_compare(&encoded) {
        keys.insert(key);
    }
    if let Some(key) =
        normalize_filelist_entry_for_text_compare(child_filelist.to_string_lossy().as_ref())
    {
        keys.insert(key);
    }
    if let Ok(canonical) = child_filelist.canonicalize() {
        if let Some(key) =
            normalize_filelist_entry_for_text_compare(canonical.to_string_lossy().as_ref())
        {
            keys.insert(key);
        }
    }
    keys
}

fn parent_filelist_contains_child_reference(
    parent_filelist: &Path,
    child_filelist: &Path,
) -> std::io::Result<bool> {
    let content = if super::is_cache_list(parent_filelist) {
        let (text, _) = super::filelist_cache::standalone_snapshot(parent_filelist, &|| false)
            .map_err(std::io::Error::other)?;
        String::from_utf8(text).map_err(std::io::Error::other)?
    } else {
        read_filelist_snapshot(parent_filelist, fs::File::open(parent_filelist)?, &|| false)?
    };
    Ok(parent_filelist_content_contains_child_reference(
        parent_filelist,
        child_filelist,
        content.strip_prefix('\u{feff}').unwrap_or(&content),
    ))
}

fn parent_filelist_content_contains_child_reference(
    parent_filelist: &Path,
    child_filelist: &Path,
    content: &str,
) -> bool {
    let Some(parent_dir) = parent_filelist.parent() else {
        return false;
    };
    let mut child_keys = child_filelist_reference_keys(parent_dir, child_filelist);
    if super::hierarchy_name_supported(child_filelist) {
        let cache = child_filelist.with_file_name(super::filelist_cache::CACHE_NAME);
        // A missing cache reference can resolve to the text being created.
        // An existing file must pass the same checks as a nested read.
        let missing = cache
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        let portable = !missing
            && super::filelist_hierarchy::resolve_child(&cache, parent_dir, parent_dir, &|| false)
                .is_some();
        if missing || portable {
            child_keys.extend(child_filelist_reference_keys(parent_dir, &cache));
        }
        // A former lowercase text reference still resolves after converting
        // to Cache only. Distinct, existing text lists remain independent.
        if portable {
            let other = child_filelist.with_file_name(
                if child_filelist
                    .file_name()
                    .is_some_and(|n| n == "FileList.txt")
                {
                    "filelist.txt"
                } else {
                    "FileList.txt"
                },
            );
            if other
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                || filelist_candidate_identity(&other)
                    == filelist_candidate_identity(child_filelist)
            {
                child_keys.extend(child_filelist_reference_keys(parent_dir, &other));
            }
        }
    }
    content
        .lines()
        .filter_map(normalize_filelist_entry_for_text_compare)
        .any(|line| child_keys.contains(&line))
}

pub fn has_ancestor_filelists(root: &Path) -> bool {
    let mut found = false;
    visit_ancestor_directories(root, |ancestor_dir| {
        let discovery = discover_ancestor_filelists_in_directory(ancestor_dir);
        if discovery.candidates.is_empty() {
            discovery.scan_complete
        } else {
            found = true;
            false
        }
    });
    found
}

pub fn ancestor_filelist_propagation_needed(root: &Path) -> bool {
    let child_filelist =
        preferred_root_filelist_write_target(root).unwrap_or_else(|_| root.join("FileList.txt"));
    let mut needs_confirmation = false;
    visit_ancestor_directories(root, |ancestor_dir| {
        let discovery = discover_ancestor_filelists_in_directory(ancestor_dir);
        for parent_filelist in discovery.candidates {
            match parent_filelist_contains_child_reference(&parent_filelist, &child_filelist) {
                Ok(true) => {}
                Ok(false) => {
                    needs_confirmation = true;
                    return false;
                }
                Err(_) => return false,
            }
        }
        discovery.scan_complete
    });
    needs_confirmation
}

/// Precompute every FileList replacement, including the prior bytes and
/// metadata required to restore already committed targets after a later error.
/// This function performs no writes.
pub fn plan_filelist_write(
    root: &Path,
    entries: &[PathBuf],
    options: FileListWriteOptions,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>> {
    plan_filelist_write_cancellable(root, entries, options, &|| false)
}

/// Build a write plan without mutating the filesystem. Cancellation during
/// entry serialization or ancestor discovery returns a clean cancellation
/// report; no replacement has started at that point.
pub fn plan_filelist_write_cancellable<C>(
    root: &Path,
    entries: &[PathBuf],
    options: FileListWriteOptions,
    should_cancel: &C,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>>
where
    C: Fn() -> bool,
{
    plan_filelist_write_cancellable_inner(
        root,
        entries.iter().map(|p| (p.as_path(), 0)),
        options,
        PlanSource::Manual,
        None,
        should_cancel,
    )
}

pub(crate) fn plan_snapshot(
    root: &Path,
    entries: &super::WalkSnapshot,
    options: FileListWriteOptions,
    should_cancel: &impl Fn() -> bool,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>> {
    if should_cancel() {
        return Err(Box::new(FileListWriteReport::canceled(
            root.join("FileList.txt"),
        )));
    }
    validate_filelist_directory(root).map_err(|error| {
        Box::new(FileListWriteReport::preflight_failed(
            root.join("FileList.txt"),
            root.to_owned(),
            error,
        ))
    })?;
    plan_filelist_write_cancellable_inner(
        root,
        entries.rows(),
        options,
        PlanSource::Snapshot(entries.walked.as_ref()),
        None,
        should_cancel,
    )
}
#[cfg(test)]
pub(crate) fn plan_walked_filelist<'a>(
    root: &Path,
    entries: impl IntoIterator<Item = &'a PathBuf>,
    options: FileListWriteOptions,
    walked: Option<&WalkedRoot>,
    should_cancel: &impl Fn() -> bool,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>> {
    plan_filelist_write_cancellable_inner(
        root,
        entries.into_iter().map(|p| (p.as_path(), 0)),
        options,
        PlanSource::Snapshot(walked),
        None,
        should_cancel,
    )
}
pub(crate) fn plan_walked_rows<'a>(
    root: &Path,
    entries: impl IntoIterator<Item = (&'a Path, u8)>,
    options: FileListWriteOptions,
    walked: Option<&WalkedRoot>,
    include_retained: &dyn Fn(&Path) -> bool,
    should_cancel: &impl Fn() -> bool,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>> {
    plan_filelist_write_cancellable_inner(
        root,
        entries,
        options,
        PlanSource::Preflight(walked, include_retained),
        None,
        should_cancel,
    )
}

#[cfg(test)]
pub(crate) fn plan_filelist_write_cancellable_with_ancestor_boundary<C>(
    root: &Path,
    entries: &[PathBuf],
    options: FileListWriteOptions,
    exclusive_ancestor_boundary: &Path,
    should_cancel: &C,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>>
where
    C: Fn() -> bool,
{
    plan_filelist_write_cancellable_inner(
        root,
        entries.iter().map(|p| (p.as_path(), 0)),
        options,
        PlanSource::Manual,
        Some(exclusive_ancestor_boundary),
        should_cancel,
    )
}

// Scope old absolute and ./ spellings to the scanned root. Never resolve an
// unreadable child through the filesystem, or guess at a parent traversal.
fn prior_relative<'a>(normalized: &'a str, root: &Path) -> Result<&'a str> {
    let raw = normalized.trim_end_matches('/');
    let relative =
        if raw.starts_with('/') || super::filelist_reader::looks_like_windows_absolute_path(raw) {
            let root = crate::path_utils::normalize_windows_path(root);
            // Avoid allocating a replacement absolute path for every UNC row.
            // Strip the namespace from both sides, retaining the server and
            // share as components of the prefix that must match.
            let (raw, base) = if raw
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("//?/UNC/"))
            {
                let share = root
                    .to_str()
                    .and_then(|s| s.strip_prefix(r"\\").or_else(|| s.strip_prefix("//")))
                    .context("UNC path outside the scan root")?;
                (&raw[8..], Path::new(share))
            } else {
                #[cfg(windows)]
                let raw = raw.strip_prefix("//?/").unwrap_or(raw);
                (raw, root.as_path())
            };
            Path::new(raw)
                .strip_prefix(base)
                .context("Previous FileList path is outside the scan root")?
                .to_str()
                .context("Invalid prior path")?
        } else {
            raw
        };
    let relative = relative.trim_start_matches("./");
    anyhow::ensure!(
        !relative.split('/').any(|c| matches!(c, "" | "." | "..")),
        "Ambiguous previous FileList path"
    );
    #[cfg(windows)]
    anyhow::ensure!(
        Path::new(relative)
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Invalid relative FileList path"
    );
    Ok(relative)
}

// Preserve rows only from the exact preflight snapshot that commit revalidates.
// A failed directory does not authorize dropping any of its descendants.
struct RetainedRows<'a> {
    text: &'a str,
    kinds: Vec<u8>,
    warnings: &'a auto::Warnings,
    include: &'a dyn Fn(&Path) -> bool,
}

impl<'a> RetainedRows<'a> {
    fn append_to(
        self,
        root: &Path,
        cancel: &impl Fn() -> bool,
        mut insert: impl FnMut(Cow<'a, str>, &Path, u8) -> Result<()>,
    ) -> Result<()> {
        let blocked: HashSet<_> = self.warnings.paths().collect();
        let mut absolute = PathBuf::new();
        let mut emit = |name: &'a str, path: &str, kind| -> Result<()> {
            anyhow::ensure!(!cancel(), "Canceled");
            // Borrow canonical spellings for deduplication. Only legacy rows
            // requiring separator or root conversion need their own string.
            let local = if name.len() == path.len() && already_normalized(name) {
                Cow::Borrowed(name)
            } else {
                Cow::Owned(path.replace('/', std::path::MAIN_SEPARATOR_STR))
            };
            absolute.clear();
            absolute.push(root);
            absolute.push(local.as_ref());
            if (self.include)(&absolute) {
                insert(local, &absolute, kind)?;
            }
            anyhow::ensure!(!cancel(), "Canceled");
            Ok(())
        };
        for (i, line) in self
            .text
            .lines()
            .filter_map(super::filelist_reader::entry_line)
            .enumerate()
        {
            if i % 1024 == 0 {
                anyhow::ensure!(!cancel(), "Canceled")
            }
            anyhow::ensure!(
                i < super::filelist_cache::MAX_ROWS,
                "Previous FileList exceeds partial update limit"
            );
            let name = strip_wrapping_quotes(line);
            let normalized;
            let path = prior_relative(
                if name.contains('\\') {
                    normalized = name.replace('\\', "/");
                    &normalized
                } else {
                    name
                },
                root,
            )?;
            if blocked.contains(path)
                || path
                    .match_indices('/')
                    .any(|(n, _)| blocked.contains(&path[..n]))
            {
                emit(name, path, self.kinds.get(i).copied().unwrap_or(0))?;
            }
        }
        // A failed file_type still identifies the entry. Emit it last so
        // measured and retained kinds take priority on duplicate paths.
        for path in self.warnings.paths() {
            emit(path, path, 0)?;
        }
        Ok(())
    }
}

enum PlanSource<'a> {
    Manual,
    Snapshot(Option<&'a WalkedRoot>),
    // The GUI chooses the policy after inspecting the destination.
    Preflight(Option<&'a WalkedRoot>, &'a dyn Fn(&Path) -> bool),
}

fn plan_filelist_write_cancellable_inner<'a, C>(
    root: &Path,
    entries: impl IntoIterator<Item = (&'a Path, u8)>,
    options: FileListWriteOptions,
    source: PlanSource<'_>,
    exclusive_ancestor_boundary: Option<&Path>,
    should_cancel: &C,
) -> std::result::Result<FileListWritePlan, Box<FileListWriteReport>>
where
    C: Fn() -> bool,
{
    let fallback_target = root.join("FileList.txt");
    if should_cancel() {
        return Err(Box::new(FileListWriteReport::canceled(fallback_target)));
    }
    // Only the explicitly selected root may be a directory link. Pin the
    // physical destination before discovery, consent, locking and replacement.
    // Keep list rows and ancestor references relative to the selected alias.
    let preflight_error = |error: anyhow::Error| {
        Box::new(FileListWriteReport::preflight_failed(
            fallback_target.clone(),
            root.to_path_buf(),
            error,
        ))
    };
    let walked = match source {
        PlanSource::Manual => None,
        PlanSource::Snapshot(walked) | PlanSource::Preflight(walked, _) => {
            Some(walked.ok_or_else(|| {
                preflight_error(anyhow::anyhow!(
                    "Walker root unavailable. Run Refresh Index, then retry Create File List."
                ))
            })?)
        }
    };
    let destination = if let Some(walked) = walked {
        let resolved = root.canonicalize().map_err(|e| preflight_error(e.into()))?;
        if resolved != walked.path
            || filelist_directory_identity(&resolved).map_err(preflight_error)? != walked.identity
        {
            return Err(preflight_error(anyhow::anyhow!(
                "Walker root changed. Run Refresh Index, then retry Create File List."
            )));
        }
        resolved
    } else {
        validate_filelist_directory(root).map_err(preflight_error)?;
        root.to_path_buf()
    };
    let root_target = preferred_root_filelist_write_target(&destination)
        .map_err(|e| preflight_error(e.into()))?;
    let missing_consent = || {
        Box::new(FileListWriteReport::preflight_failed(
            root_target.clone(),
            root_target.clone(),
            format!(
                "refusing to overwrite existing FileList target {} without explicit consent",
                root_target.display()
            ),
        ))
    };
    if !options.allow_root_overwrite && fs::symlink_metadata(&root_target).is_ok() {
        return Err(missing_consent());
    }

    let planning_error = |error: anyhow::Error| {
        if should_cancel() {
            Box::new(FileListWriteReport::canceled(root_target.clone()))
        } else {
            Box::new(FileListWriteReport::preflight_failed(
                root_target.clone(),
                root_target.clone(),
                error,
            ))
        }
    };
    let empty = auto::Warnings::default();
    let warnings = walked.map(|w| &w.warnings).unwrap_or(&empty);
    let partial = !warnings.is_empty();
    let mut prior_kinds = Vec::new();
    let read = if partial {
        TargetRead::Partial(&mut prior_kinds)
    } else {
        TargetRead::Manual
    };
    let mut root_write_target = prepare_filelist_target(root_target.clone(), read, should_cancel)
        .map_err(planning_error)?;
    root_write_target.partial = partial;
    let mut mirror =
        TextMirror::capture(&root_write_target, should_cancel).map_err(planning_error)?;
    let prior_cache = root_write_target
        .capture_standalone(should_cancel)
        .map_err(planning_error)?;
    if root_write_target.prior_standalone.is_some()
        && !options.allow_root_overwrite
        && matches!(source, PlanSource::Snapshot(_))
    {
        return Err(Box::new(FileListWriteReport::preflight_failed(
            root_target.clone(),
            destination.join(super::filelist_cache::CACHE_NAME),
            "refusing to overwrite FileList.cache without explicit consent",
        )));
    }
    if root_write_target.prior_standalone.is_none() && mirror.is_none() {
        root_write_target.optional_pair =
            TextMirror::capture_new(&root_write_target, should_cancel).ok();
        if should_cancel() {
            return Err(Box::new(FileListWriteReport::canceled(root_target.clone())));
        }
    }
    if let Some(cache) = &mut root_write_target.prior_standalone {
        if partial {
            prior_kinds = std::mem::take(&mut cache.kinds);
        } else {
            cache.content.truncate(4104);
            cache.content.shrink_to_fit();
            cache.kinds = Vec::new();
        }
    }
    let ignore = if matches!(source, PlanSource::Snapshot(_)) {
        auto::creation_ignore(&root_write_target).map_err(planning_error)?
    } else {
        None
    };
    let mut scratch = String::new();
    let include = |path: &Path, kind: u8, scratch: &mut String| {
        !ignore.as_ref().is_some_and(|(matcher, ignore_case)| {
            matcher.matches_entry_buffered(
                path,
                crate::query::QueryScope {
                    root: Some(root),
                    prefer_relative: true,
                    ignore_case: *ignore_case,
                },
                scratch,
                || match kind {
                    1 | 4 => false,
                    2 | 5 => true,
                    _ => path.is_dir(),
                },
            )
        })
    };
    let include_prior = |path: &Path| include(path, 0, &mut String::new());
    let retained = if partial {
        let bytes = root_write_target.prior_text();
        let text = std::str::from_utf8(bytes).map_err(|e| planning_error(e.into()))?;
        if text.contains('\0') {
            return Err(planning_error(anyhow::anyhow!(
                "Cannot retain rows from an invalid FileList"
            )));
        }
        Some(RetainedRows {
            text: text.trim_start_matches('\u{feff}'),
            kinds: prior_kinds,
            warnings,
            include: match source {
                PlanSource::Preflight(_, include) => include,
                _ => &include_prior,
            },
        })
    } else {
        None
    };
    let (root_text, kinds, generated) = serialize_filelist(
        entries.into_iter().filter(|(entry, kind)| {
            ignore.is_none() || should_cancel() || include(entry, *kind, &mut scratch)
        }),
        root,
        Some(&root_target),
        retained,
        should_cancel,
        append_checked_line,
    )
    .map_err(planning_error)?;
    if partial {
        if let Some(cache) = &mut root_write_target.prior_standalone {
            cache.content.truncate(4104);
            cache.content.shrink_to_fit();
        }
    }
    if let Some(cache) = &root_write_target.prior_standalone {
        let heatmap = prepare_cache_part(
            destination.join(super::filelist_cache::HEATMAP_NAME),
            should_cancel,
        )
        .map_err(planning_error)?;
        if heatmap.parent_identity != root_write_target.parent_identity {
            return Err(planning_error(anyhow::anyhow!("FileList root changed")));
        }
        mirror = Some(Box::new(TextMirror {
            cache: (**cache).clone(),
            heatmap,
        }));
    }
    root_write_target.content = root_text.into_bytes();
    if let Some(walked) = walked {
        if walked.identity != root_write_target.parent_identity {
            return Err(preflight_error(anyhow::anyhow!(
                "FileList root changed during planning. Run Refresh Index, then retry Create File List."
            )));
        }
        root_write_target.requested_root = Some(root.to_owned());
        validate_requested_root(&root_write_target).map_err(|e| preflight_error(e.into()))?;
    }
    // A peer may have created the list while we serialized the entries.
    if !options.allow_root_overwrite
        && (root_write_target.prior.bytes.is_some() || fs::symlink_metadata(&root_target).is_ok())
    {
        return Err(missing_consent());
    }
    let mut targets = Vec::new();

    if options.propagate_to_ancestors {
        let child_reference = root.join(root_target.file_name().expect("selected FileList name"));
        let mut ancestor = root.parent();
        'ancestors: while let Some(directory) = ancestor {
            // Regression guard: tests inject an exclusive fixture boundary so
            // ancestor discovery cannot observe or mutate a developer's real
            // FileList. Production callers pass no boundary and keep full traversal.
            if exclusive_ancestor_boundary.is_some_and(|boundary| directory == boundary) {
                break;
            }
            if should_cancel() {
                return Err(Box::new(FileListWriteReport::canceled(root_target.clone())));
            }
            let discovery = discover_ancestor_filelists_in_directory(directory);
            for (index, parent_filelist) in discovery.candidates.iter().enumerate() {
                if should_cancel() {
                    return Err(Box::new(FileListWriteReport::canceled(root_target.clone())));
                }
                let planned =
                    ancestors::append(parent_filelist, &child_reference, index == 0, should_cancel);
                if should_cancel() {
                    return Err(Box::new(FileListWriteReport::canceled(root_target.clone())));
                }
                match planned {
                    Ok(Some(target))
                        if target.parent_identity == root_write_target.parent_identity =>
                    {
                        break 'ancestors
                    }
                    Ok(Some(target)) => targets.push(target),
                    Ok(None) => {}
                    Err(_) => break 'ancestors,
                }
            }
            ancestor = discovery.next_ancestor(directory);
        }
    }
    root_write_target.kinds = kinds;
    root_write_target.generated = generated.map(std::sync::Arc::new);
    let created_entries = match source {
        PlanSource::Preflight(..) => root_write_target.kinds.len(),
        _ => auto::apply_creation_policy(&mut root_write_target, None, should_cancel)
            .map_err(planning_error)?,
    };
    targets.push(root_write_target);

    let mut plan = FileListWritePlan {
        root: destination,
        prior_cache,
        mirror,
        root_target: root_target.clone(),
        targets,
        created_entries,
    };
    if !matches!(source, PlanSource::Preflight(..)) {
        plan.stage_mirror(should_cancel).map_err(planning_error)?;
    }
    Ok(plan)
}

/// Execute a previously validated plan. Cancellation is sampled immediately
/// before every target replacement; any committed target is then restored in
/// reverse order before the report is returned.
pub fn execute_filelist_write_plan<C>(
    plan: &FileListWritePlan,
    should_cancel: &C,
) -> FileListWriteReport
where
    C: Fn() -> bool,
{
    execute_filelist_write_plan_with_cache(plan, should_cancel).0
}

pub(crate) fn execute_filelist_write_plan_with_cache(
    plan: &FileListWritePlan,
    should_cancel: &impl Fn() -> bool,
) -> (FileListWriteReport, Option<super::CacheSkip>) {
    let (report, fingerprint) = commit_filelist_write_plan(plan, plan, should_cancel);
    // Only seed the disposable cache after a successful commit and releasing
    // the write claim. A cache failure never changes the transaction result.
    let mut cache_skip = None;
    if report.status == FileListWriteStatus::Completed {
        if let Some(target) = plan
            .targets
            .iter()
            .find(|t| t.kind == FileListWriteTargetKind::Root)
        {
            if let Some(mirror) = &plan.mirror {
                mirror.publish_local(&target.path, should_cancel);
                return (report, None);
            }
            cache_skip = plan
                .publish_new_pair(target, fingerprint.as_ref(), should_cancel)
                .err();
        }
    }
    (report, cache_skip)
}

fn commit_filelist_write_plan(
    plan: &FileListWritePlan,
    logical: &FileListWritePlan,
    should_cancel: &impl Fn() -> bool,
) -> (FileListWriteReport, Option<FileMetadataFingerprint>) {
    for target in &plan.targets {
        if let Err(error) = validate_requested_root(target) {
            return (
                FileListWriteReport::preflight_failed(
                    plan.root_target.clone(),
                    target.path.clone(),
                    error,
                ),
                None,
            );
        }
    }
    let claim = match auto::reserve_write(logical) {
        Ok(claim) => claim,
        Err(error) => {
            return (
                FileListWriteReport::preflight_failed(
                    plan.root_target.clone(),
                    plan.root_target.clone(),
                    error,
                ),
                None,
            )
        }
    };
    let mut root_fingerprint = None;
    let mut parent_versions: Vec<(PathBuf, FileMetadataFingerprint)> = Vec::new();
    let report =
        execute_filelist_write_plan_with(plan, should_cancel, &mut |target, bytes, phase, fp| {
            let committing_child = target.path == plan.root_target && !parent_versions.is_empty();
            write_filelist_target_checked(
                target,
                bytes,
                phase,
                fp,
                || check_canceled(should_cancel),
                || {
                    if committing_child {
                        // A parent directory scan may take time. Finish it
                        // before the final validation of the child itself.
                        for parent in &plan.targets {
                            parent.check_parent_selection(should_cancel)?;
                        }
                    }
                    check_companion_selection(target, plan.companion_source(target), should_cancel)
                },
                || {
                    if committing_child {
                        for (path, expected) in &parent_versions {
                            check_fingerprint(path, Some(expected))?;
                        }
                    }
                    if claim.as_ref().is_some_and(|lease| !lease.current()) {
                        return Err(std::io::Error::other("FileList update lock lost"));
                    }
                    Ok(())
                },
            )?;
            if matches!(phase, FileListReplacementPhase::Commit) {
                if target.path == plan.root_target {
                    root_fingerprint.clone_from(fp);
                } else if target.kind == FileListWriteTargetKind::Ancestor {
                    if let Some(version) = fp {
                        parent_versions.push((target.path.clone(), version.clone()));
                    }
                }
            }
            Ok(())
        });
    drop(claim);
    (report, root_fingerprint)
}

type CommittedTarget<'a> = (&'a FileListWriteTarget, Option<FileMetadataFingerprint>);

type ReplaceTarget<'a> = dyn FnMut(
        &FileListWriteTarget,
        &[u8],
        FileListReplacementPhase,
        &mut Option<FileMetadataFingerprint>,
    ) -> std::io::Result<()>
    + 'a;

pub(super) fn execute_filelist_write_plan_with(
    plan: &FileListWritePlan,
    should_cancel: &dyn Fn() -> bool,
    replace: &mut ReplaceTarget<'_>,
) -> FileListWriteReport {
    execute_and_finalize(plan, should_cancel, replace, &|_| Ok(()))
}

// An unchanged scan can still repair a stale standalone list. Keep its
// rollback snapshots until the check record has also been committed.
fn execute_and_finalize(
    plan: &FileListWritePlan,
    should_cancel: &dyn Fn() -> bool,
    replace: &mut ReplaceTarget<'_>,
    finalize: &dyn Fn(&[CommittedTarget<'_>]) -> std::io::Result<()>,
) -> FileListWriteReport {
    let mut report = FileListWriteReport::completed(plan.root_target.clone());
    if !super::is_cache_list(&plan.root_target) {
        match preferred_root_filelist_write_target(&plan.root) {
            Ok(current_target) if path_key(&current_target) == path_key(&plan.root_target) => {}
            Ok(current_target) => {
                report.status = FileListWriteStatus::Failed;
                report.failed.push(FileListWriteFailure {
                    path: current_target,
                    error: "preferred FileList target changed after planning".to_string(),
                });
                return report;
            }
            Err(error) => {
                report.status = FileListWriteStatus::Failed;
                report.failed.push(FileListWriteFailure {
                    path: plan.root.clone(),
                    error: error.to_string(),
                });
                return report;
            }
        }
    }
    let pairs = match plan.stage_ancestors(should_cancel) {
        Ok(pairs) => pairs,
        Err(_) if should_cancel() => {
            return FileListWriteReport::canceled(plan.root_target.clone())
        }
        Err(error) => {
            return FileListWriteReport::preflight_failed(
                plan.root_target.clone(),
                plan.root_target.clone(),
                error,
            )
        }
    };
    // Write the two companions before the authoritative text. They participate
    // in the same reverse-order rollback if a later replacement fails.
    let mirror = plan.mirror.iter().flat_map(|pair| pair.targets());
    if let Some(missing) = mirror.clone().find(|target| target.cache_part.is_none()) {
        return FileListWriteReport::preflight_failed(
            plan.root_target.clone(),
            missing.path.clone(),
            "Missing prepared cache data",
        );
    }
    let mut remaining = pairs.iter().peekable();
    let mut ordered = Vec::with_capacity(plan.targets.len() + pairs.len() * 2);
    for (index, target) in plan.targets.iter().enumerate() {
        if let Some((_, pair)) = remaining.next_if(|(i, _)| *i == index) {
            ordered.extend(pair.targets());
            if super::is_cache_list(&target.path) {
                continue;
            }
        }
        ordered.push(target);
    }
    let mut committed_targets = Vec::new();
    for target in mirror.chain(ordered) {
        if should_cancel() {
            report.status = FileListWriteStatus::Canceled;
            rollback_committed_targets(&committed_targets, &mut report, replace);
            return report;
        }
        if let Err(error) = revalidate_filelist_target(target) {
            report.status = FileListWriteStatus::Failed;
            report.failed.push(FileListWriteFailure {
                path: target.path.clone(),
                error: error.to_string(),
            });
            rollback_committed_targets(&committed_targets, &mut report, replace);
            return report;
        }
        if should_cancel() {
            report.status = FileListWriteStatus::Canceled;
            rollback_committed_targets(&committed_targets, &mut report, replace);
            return report;
        }
        // The second check belongs in the atomic writer, after syncing
        // the temporary file. Large writes can outlast a concurrent edit.
        let mut committed_fingerprint = None;
        if let Err(error) = replace_filelist_target(
            replace,
            target,
            &target.content,
            FileListReplacementPhase::Commit,
            &mut committed_fingerprint,
        ) {
            if error
                .get_ref()
                .is_some_and(|e| e.is::<ReplacementCanceled>())
            {
                report.status = FileListWriteStatus::Canceled;
                rollback_committed_targets(&committed_targets, &mut report, replace);
                return report;
            }
            if atomic_write_replaced_destination(&error) {
                report.committed.push(target.path.clone());
                committed_targets.push((target, committed_fingerprint));
            }
            report.status = FileListWriteStatus::Failed;
            report.failed.push(FileListWriteFailure {
                path: target.path.clone(),
                error: error.to_string(),
            });
            rollback_committed_targets(&committed_targets, &mut report, replace);
            return report;
        }
        report.committed.push(target.path.clone());
        committed_targets.push((target, committed_fingerprint));
        #[cfg(test)]
        abort_after_filelist_commit_if_requested(committed_targets.len());
    }
    let verify_and_finalize = || {
        if plan.targets.is_empty() && plan.mirror.is_some() {
            for (target, fingerprint) in &committed_targets {
                if should_cancel() {
                    return Err(std::io::Error::other(ReplacementCanceled));
                }
                revalidate_filelist_state(target, true, fingerprint.as_ref())?;
            }
        }
        finalize(&committed_targets)
    };
    if let Err(error) = catch_unwind(AssertUnwindSafe(verify_and_finalize))
        .map_err(replacement_panic_error)
        .and_then(std::convert::identity)
    {
        if error
            .get_ref()
            .is_some_and(|e| e.is::<ReplacementCanceled>())
        {
            report.status = FileListWriteStatus::Canceled;
        } else {
            report.status = FileListWriteStatus::Failed;
            report.failed.push(FileListWriteFailure {
                path: plan.root_target.clone(),
                error: error.to_string(),
            });
        }
        rollback_committed_targets(&committed_targets, &mut report, replace);
    }
    report
}

// Distinguish an explicit cancellation from an interrupted I/O operation.
#[derive(Debug)]
struct ReplacementCanceled;

impl std::fmt::Display for ReplacementCanceled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FileList replacement canceled")
    }
}

impl std::error::Error for ReplacementCanceled {}

#[cfg(test)]
pub(super) fn write_filelist_target_atomically(
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
) -> std::io::Result<()> {
    write_filelist_target_guarded(
        target,
        bytes,
        phase,
        fingerprint,
        None,
        || Ok(()),
        || Ok(()),
    )
}

fn check_companion_selection(
    target: &FileListWriteTarget,
    mirror_source: Option<&FileListWriteTarget>,
    cancel: &impl Fn() -> bool,
) -> std::io::Result<()> {
    if target.cache_part.is_some() {
        if let Some(text) = mirror_source {
            if text.kind == FileListWriteTargetKind::Root {
                check_root_selection(text)?;
            }
            revalidate_filelist_target(text)?;
        } else {
            check_cache_root_selection(&target.path, cancel)?;
        }
    }
    Ok(())
}

pub(super) fn write_filelist_target_guarded(
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
    mirror_source: Option<&FileListWriteTarget>,
    check_commit: impl Fn() -> std::io::Result<()>,
    before_commit: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    write_filelist_target_checked(
        target,
        bytes,
        phase,
        fingerprint,
        &check_commit,
        || check_companion_selection(target, mirror_source, &|| check_commit().is_err()),
        before_commit,
    )
}

pub(super) fn check_canceled(cancel: &impl Fn() -> bool) -> std::io::Result<()> {
    if cancel() {
        return Err(std::io::Error::other(ReplacementCanceled));
    }
    Ok(())
}

fn write_filelist_target_checked(
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
    check_commit: impl Fn() -> std::io::Result<()>,
    check_selection: impl Fn() -> std::io::Result<()>,
    before_commit: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    crate::fs_atomic::write_stream_atomic(
        &target.path,
        |file| write_content(target, bytes, phase, file, &check_commit),
        filelist_write_metadata(target, phase),
        |tmp| {
            let committing = matches!(phase, FileListReplacementPhase::Commit);
            if committing {
                check_selection()?;
            }
            capture_prepared_filelist_target(target, tmp, phase, fingerprint)?;
            if committing {
                before_commit()?;
                check_commit()?;
            }
            Ok(())
        },
    )
}

fn write_content(
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    file: &mut fs::File,
    check_commit: &impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write;
    if matches!(phase, FileListReplacementPhase::Commit) {
        if let Some(part) = &target.cache_part {
            let result = part.write(file, &|| check_commit().is_err());
            check_commit()?;
            return result;
        }
        if let Some(generated) = &target.generated {
            return generated.write_text(file, check_commit);
        }
    } else if let Some(backup) = &target.prior.backup {
        return backup.copy(file, &|| false);
    }
    file.write_all(bytes)
}

fn filelist_write_metadata(
    target: &FileListWriteTarget,
    phase: FileListReplacementPhase,
) -> AtomicWriteMetadata {
    let preserve_times =
        matches!(phase, FileListReplacementPhase::Rollback) || target.preserve_mtime_on_success;
    AtomicWriteMetadata {
        permissions: target.prior.permissions.clone(),
        accessed: preserve_times.then_some(target.prior.accessed).flatten(),
        modified: preserve_times.then_some(target.prior.modified).flatten(),
    }
}

fn capture_prepared_filelist_target(
    target: &FileListWriteTarget,
    tmp: &Path,
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
) -> std::io::Result<()> {
    match phase {
        FileListReplacementPhase::Commit => {
            if target.kind == FileListWriteTargetKind::Root && target.cache_part.is_none() {
                check_root_selection(target)?;
            }
            revalidate_filelist_target(target)?;
        }
        FileListReplacementPhase::Rollback => {
            // The restore must still be replacing the exact object we committed.
            revalidate_filelist_state(target, true, fingerprint.as_ref())?;
        }
    }
    let parent = target
        .path
        .parent()
        .ok_or_else(|| std::io::Error::other("FileList target has no parent"))?;
    let identity = filelist_directory_identity(parent)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    if identity != target.parent_identity {
        return Err(std::io::Error::other(
            "FileList parent changed before replacement",
        ));
    }
    // Observe our prepared object before rename: a post-replace sync can fail
    // after another writer has already replaced or edited the destination.
    *fingerprint = Some(
        file_metadata_fingerprint(tmp, &fs::symlink_metadata(tmp)?)
            .map_err(|error| std::io::Error::other(error.to_string()))?,
    );
    Ok(())
}

#[cfg(test)]
pub(super) fn write_filelist_target_with_sync_for_test<S>(
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
    sync: S,
) -> std::io::Result<()>
where
    S: FnMut(&Path) -> std::io::Result<()>,
{
    crate::fs_atomic::write_stream_atomic_inner(
        &target.path,
        |file| write_content(target, bytes, phase, file, &|| Ok(())),
        filelist_write_metadata(target, phase),
        |tmp| capture_prepared_filelist_target(target, tmp, phase, fingerprint),
        sync,
    )
}

fn replace_filelist_target(
    replace: &mut ReplaceTarget<'_>,
    target: &FileListWriteTarget,
    bytes: &[u8],
    phase: FileListReplacementPhase,
    fingerprint: &mut Option<FileMetadataFingerprint>,
) -> std::io::Result<()> {
    catch_unwind(AssertUnwindSafe(|| {
        replace(target, bytes, phase, fingerprint)
    }))
    .map_err(replacement_panic_error)?
}

#[cfg(test)]
fn abort_after_filelist_commit_if_requested(committed_count: usize) {
    let requested = std::env::var("FLISTWALKER_TEST_ABORT_AFTER_FILELIST_COMMITS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok());
    if requested == Some(committed_count) {
        std::process::abort();
    }
}

fn replacement_panic_error(payload: Box<dyn Any + Send>) -> std::io::Error {
    let detail = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .and_then(concise_panic_detail);
    let message = match detail {
        Some(detail) => format!("FileList replacement panicked: {detail}"),
        None => "FileList replacement panicked".to_string(),
    };
    std::io::Error::other(message)
}

fn concise_panic_detail(message: &str) -> Option<String> {
    const MAX_CHARS: usize = 160;

    let normalized = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    let mut detail: String = normalized.chars().take(MAX_CHARS).collect();
    if normalized.chars().nth(MAX_CHARS).is_some() {
        detail.push('…');
    }
    Some(detail)
}

fn validate_filelist_directory(directory: &Path) -> Result<()> {
    inspect_filelist_directory(directory).map(|_| ())
}

fn inspect_filelist_directory(directory: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(directory).with_context(|| {
        format!(
            "failed to inspect FileList directory {}",
            directory.display()
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!("refusing unsafe FileList directory {}", directory.display());
    }
    // Windows uses directory READONLY for shell customization. The temporary
    // file creation and replacement check actual access without changing ACLs.
    // The read-only bit on an existing FileList file is still enforced below.
    #[cfg(not(windows))]
    if metadata.permissions().readonly() {
        anyhow::bail!(
            "refusing read-only FileList directory {}",
            directory.display()
        );
    }
    Ok(metadata)
}

pub(super) fn file_system_object_identity(
    _path: &Path,
    metadata: &fs::Metadata,
) -> Result<FileSystemObjectIdentity> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        Ok(FileSystemObjectIdentity {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        windows_file_system_object_identity(_path).map_err(Into::into)
    }
}

#[cfg(windows)]
#[repr(C)]
struct FileTime {
    low_date_time: u32,
    high_date_time: u32,
}

#[cfg(windows)]
#[repr(C)]
struct ByHandleFileInformation {
    file_attributes: u32,
    creation_time: FileTime,
    last_access_time: FileTime,
    last_write_time: FileTime,
    volume_serial_number: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    file_index_high: u32,
    file_index_low: u32,
}

#[cfg(windows)]
fn windows_handle_info(
    handle: std::os::windows::io::RawHandle,
) -> std::io::Result<ByHandleFileInformation> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            file: *mut c_void,
            information: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let mut information = std::mem::MaybeUninit::<ByHandleFileInformation>::uninit();
    // SAFETY: the caller keeps the handle live, and the C-layout output
    // buffer is read only when the Windows call succeeds.
    if unsafe { GetFileInformationByHandle(handle, information.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { information.assume_init() })
}

#[cfg(windows)]
fn windows_file_system_object_identity(path: &Path) -> std::io::Result<FileSystemObjectIdentity> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *mut c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: *mut c_void,
        ) -> *mut c_void;
        fn CloseHandle(object: *mut c_void) -> i32;
    }

    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const INVALID_HANDLE_VALUE: *mut c_void = -1_isize as *mut c_void;

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let information = windows_handle_info(handle);
    let close_ok = unsafe { CloseHandle(handle) };
    let information = information?;
    if close_ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(FileSystemObjectIdentity {
        volume_serial_number: information.volume_serial_number,
        file_index: (u64::from(information.file_index_high) << 32)
            | u64::from(information.file_index_low),
    })
}

pub(super) fn file_metadata_fingerprint(
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<FileMetadataFingerprint> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;

    Ok(FileMetadataFingerprint {
        identity: file_system_object_identity(path, metadata)?,
        len: metadata.len(),
        modified: metadata.modified()?,
        readonly: metadata.permissions().readonly(),
        #[cfg(unix)]
        mode: metadata.permissions().mode(),
        #[cfg(windows)]
        file_attributes: metadata.file_attributes(),
    })
}

pub(super) fn filelist_directory_identity(directory: &Path) -> Result<FileSystemObjectIdentity> {
    file_system_object_identity(directory, &inspect_filelist_directory(directory)?)
}

pub(super) fn inspect_filelist_target(path: &Path) -> Result<Option<fs::Metadata>> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("FileList target has no parent: {}", path.display()))?;
    validate_filelist_directory(parent)?;
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                anyhow::bail!("refusing unsafe FileList target {}", path.display());
            }
            if metadata.permissions().readonly() {
                anyhow::bail!("refusing read-only FileList target {}", path.display());
            }
            Ok(Some(metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// Keep only the rollback snapshot, even for a multi-million-row list.
// Stop at the expected length plus one byte if the source grows.
fn matches_filelist_bytes(
    reader: &mut impl std::io::Read,
    expected: &[u8],
) -> std::io::Result<bool> {
    let mut buffer = [0; 64 * 1024];
    for chunk in expected.chunks(buffer.len()) {
        let bytes = &mut buffer[..chunk.len()];
        reader.read_exact(bytes)?;
        if bytes != chunk {
            return Ok(false);
        }
    }
    Ok(reader.read(&mut [0])? == 0)
}

fn validate_requested_root(target: &FileListWriteTarget) -> std::io::Result<()> {
    if let Some(link) = &target.requested_root {
        let resolved = link.canonicalize()?;
        if Some(resolved.as_path()) != target.path.parent()
            || filelist_directory_identity(&resolved).map_err(std::io::Error::other)?
                != target.parent_identity
        {
            return Err(std::io::Error::other(
                "FileList root changed after planning. Run Refresh Index, then retry Create File List.",
            ));
        }
    }
    Ok(())
}

fn check_fingerprint(
    path: &Path,
    expected: Option<&FileMetadataFingerprint>,
) -> std::io::Result<()> {
    let meta = inspect_filelist_target(path)
        .map_err(std::io::Error::other)?
        .ok_or_else(|| std::io::Error::other("FileList output disappeared"))?;
    if Some(&file_metadata_fingerprint(path, &meta).map_err(std::io::Error::other)?) != expected {
        return Err(std::io::Error::other(
            "FileList output changed before commit",
        ));
    }
    Ok(())
}

fn revalidate_filelist_target(target: &FileListWriteTarget) -> std::io::Result<()> {
    validate_requested_root(target)?;
    target.check_parent_selection(&|| false)?;
    // An existing portable copy is checked and replaced by the mirror
    // transaction itself, before the authoritative text is committed.
    if target.prior_standalone.is_none()
        && target.kind == FileListWriteTargetKind::Root
        && target.cache_part.is_none()
        && (target.prior.bytes.is_none() || target.optional_pair.is_some())
        && super::filelist_cache::standalone(
            &target
                .path
                .with_file_name(super::filelist_cache::CACHE_NAME),
        )
    {
        return Err(std::io::Error::other(
            "FileList.cache appeared after planning",
        ));
    }
    revalidate_filelist_state(target, false, target.prior.fingerprint.as_ref())
}

fn revalidate_filelist_state(
    target: &FileListWriteTarget,
    committed: bool,
    expected_fingerprint: Option<&FileMetadataFingerprint>,
) -> std::io::Result<()> {
    let changed = || {
        std::io::Error::other(format!(
            "FileList target changed after planning: {}",
            target.path.display()
        ))
    };
    let parent = target.path.parent().ok_or_else(changed)?;
    let parent_before = filelist_directory_identity(parent)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    if parent_before != target.parent_identity {
        return Err(changed());
    }
    let metadata_before = inspect_filelist_target(&target.path)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let expected_bytes = if committed {
        Some(target.content.as_slice())
    } else {
        target.prior.bytes.as_deref()
    };
    match (expected_bytes, expected_fingerprint, metadata_before) {
        (None, None, None) => {
            let parent_after = filelist_directory_identity(parent)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            if parent_after != target.parent_identity
                || inspect_filelist_target(&target.path)
                    .map_err(|error| std::io::Error::other(error.to_string()))?
                    .is_some()
            {
                Err(changed())
            } else {
                Ok(())
            }
        }
        (Some(expected_bytes), Some(expected_fingerprint), Some(metadata_before)) => {
            if file_metadata_fingerprint(&target.path, &metadata_before)
                .map_err(|error| std::io::Error::other(error.to_string()))?
                != *expected_fingerprint
            {
                return Err(changed());
            }
            let matches = if let Some(part) = target.cache_part.as_ref().filter(|_| committed) {
                part.matches(&target.path)?
            } else if let Some(generated) = target.generated.as_ref().filter(|_| committed) {
                generated.matches(&target.path)?
            } else if let Some(backup) = target.prior.backup.as_ref().filter(|_| !committed) {
                backup.matches(&target.path)?
            } else {
                matches_filelist_bytes(&mut fs::File::open(&target.path)?, expected_bytes)?
            };
            if !matches {
                return Err(changed());
            }
            let metadata_after = inspect_filelist_target(&target.path)
                .map_err(|error| std::io::Error::other(error.to_string()))?
                .ok_or_else(changed)?;
            let parent_after = filelist_directory_identity(parent)
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            if file_metadata_fingerprint(&target.path, &metadata_after)
                .map_err(|error| std::io::Error::other(error.to_string()))?
                == *expected_fingerprint
                && parent_after == target.parent_identity
            {
                Ok(())
            } else {
                Err(changed())
            }
        }
        (None, None, Some(_)) => Err(std::io::Error::other(format!(
            "FileList target appeared after planning: {}",
            target.path.display()
        ))),
        (Some(_), Some(_), None) => Err(std::io::Error::other(format!(
            "FileList target disappeared after planning: {}",
            target.path.display()
        ))),
        _ => Err(changed()),
    }
}

enum TargetRead<'a> {
    Ancestor,
    Manual,
    Partial(&'a mut Vec<u8>),
    Managed,
}

fn prepare_filelist_target(
    path: PathBuf,
    read: TargetRead<'_>,
    should_cancel: &impl Fn() -> bool,
) -> Result<FileListWriteTarget> {
    let kind = match read {
        TargetRead::Ancestor => FileListWriteTargetKind::Ancestor,
        _ => FileListWriteTargetKind::Root,
    };
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("FileList target has no parent: {}", path.display()))?;
    let parent_identity = filelist_directory_identity(parent)?;
    let prior = match inspect_filelist_target(&path)? {
        Some(metadata_before) => {
            let fingerprint = file_metadata_fingerprint(&path, &metadata_before)?;
            let accessed = match metadata_before.accessed() {
                Ok(time) => Some(time),
                Err(error) if error.kind() == std::io::ErrorKind::Unsupported => None,
                Err(error) => return Err(error.into()),
            };
            use std::io::Read;
            let len = metadata_before.len();
            anyhow::ensure!(
                matches!(read, TargetRead::Ancestor | TargetRead::Manual)
                    || len <= super::filelist_cache::MAX as u64,
                "Oversized FileList"
            );
            let mut source = fs::File::open(&path)?.take(len.saturating_add(1));
            let manual = matches!(read, TargetRead::Manual);
            let mut backup = None;
            let bytes = if kind == FileListWriteTargetKind::Ancestor {
                read_filelist_snapshot(&path, source, should_cancel)?.into_bytes()
            } else if manual && len > 1024 * 1024 {
                let mut saved = super::filelist_cache::Spool::default();
                let mut prefix = Vec::new();
                let mut buf = [0; 64 * 1024];
                loop {
                    anyhow::ensure!(!should_cancel(), "filelist creation canceled");
                    let n = source.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    let part = &buf[..n];
                    saved.append(part)?;
                    prefix.extend_from_slice(&part[..n.min(4104 - prefix.len())]);
                }
                backup = Some(std::sync::Arc::new(saved));
                prefix
            } else {
                let mut bytes = Vec::new();
                source.read_to_end(&mut bytes).with_context(|| {
                    format!("failed to read prior FileList target {}", path.display())
                })?;
                bytes
            };
            anyhow::ensure!(
                backup.as_ref().map_or(bytes.len(), |s| s.len()) as u64 == len,
                "FileList length changed while planning: {}",
                path.display()
            );
            if let TargetRead::Partial(kinds) = read {
                // Capture the rollback bytes first. A concurrent edit during or
                // after kind lookup must still fail the byte check at commit,
                // even if the editor restores the timestamp and length.
                *kinds = super::filelist_cache::preserved_kinds(&path, should_cancel)
                    .unwrap_or_default();
                anyhow::ensure!(!should_cancel(), "filelist creation canceled");
            }
            let metadata_after = inspect_filelist_target(&path)?.ok_or_else(|| {
                anyhow::anyhow!("FileList target changed while planning: {}", path.display())
            })?;
            if file_metadata_fingerprint(&path, &metadata_after)? != fingerprint
                || filelist_directory_identity(parent)? != parent_identity
            {
                anyhow::bail!("FileList target changed while planning: {}", path.display());
            }
            PriorFileState {
                backup,
                bytes: Some(bytes),
                fingerprint: Some(fingerprint),
                permissions: Some(metadata_before.permissions()),
                modified: Some(metadata_before.modified()?),
                accessed,
            }
        }
        None => {
            if filelist_directory_identity(parent)? != parent_identity
                || inspect_filelist_target(&path)?.is_some()
            {
                anyhow::bail!("FileList target changed while planning: {}", path.display());
            }
            PriorFileState {
                backup: None,
                bytes: None,
                fingerprint: None,
                permissions: None,
                modified: None,
                accessed: None,
            }
        }
    };
    Ok(FileListWriteTarget {
        path,
        kind,
        content: Vec::new(),
        kinds: Vec::new(),
        generated: None,
        cache_part: None,
        prior_standalone: None,
        creation_ignore: None,
        optional_pair: None,
        ancestor: None,
        prior,
        parent_identity,
        requested_root: None,
        partial: false,
        preserve_mtime_on_success: kind == FileListWriteTargetKind::Ancestor,
    })
}

fn rollback_committed_targets(
    committed_targets: &[CommittedTarget<'_>],
    report: &mut FileListWriteReport,
    replace: &mut ReplaceTarget<'_>,
) {
    for &(target, ref fingerprint) in committed_targets.iter().rev() {
        let result = fingerprint
            .as_ref()
            .ok_or_else(|| std::io::Error::other("FileList committed object identity unavailable"))
            .and_then(|fingerprint| revalidate_filelist_state(target, true, Some(fingerprint)))
            .and_then(|_| match &target.prior.bytes {
                Some(bytes) => replace_filelist_target(
                    replace,
                    target,
                    bytes,
                    FileListReplacementPhase::Rollback,
                    &mut fingerprint.clone(),
                ),
                None => fs::remove_file(&target.path),
            });
        match result {
            Ok(()) => report.rolled_back.push(target.path.clone()),
            Err(error) => report.rollback_failed.push(FileListWriteFailure {
                path: target.path.clone(),
                error: error.to_string(),
            }),
        }
    }
}

pub fn write_filelist(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
) -> Result<PathBuf> {
    write_filelist_cancellable(root, entries, filename, propagate_to_ancestors, &|| false)
}

pub fn write_filelist_cancellable<C>(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
    should_cancel: &C,
) -> Result<PathBuf>
where
    C: Fn() -> bool,
{
    write_filelist_cancellable_inner(
        root,
        entries,
        filename,
        propagate_to_ancestors,
        None,
        should_cancel,
    )
}

#[cfg(test)]
pub(crate) fn write_filelist_cancellable_with_ancestor_boundary<C>(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
    exclusive_ancestor_boundary: &Path,
    should_cancel: &C,
) -> Result<PathBuf>
where
    C: Fn() -> bool,
{
    write_filelist_cancellable_inner(
        root,
        entries,
        filename,
        propagate_to_ancestors,
        Some(exclusive_ancestor_boundary),
        should_cancel,
    )
}

fn write_filelist_cancellable_inner<C>(
    root: &Path,
    entries: &[PathBuf],
    filename: &str,
    propagate_to_ancestors: bool,
    exclusive_ancestor_boundary: Option<&Path>,
    should_cancel: &C,
) -> Result<PathBuf>
where
    C: Fn() -> bool,
{
    if filename != "FileList.txt" && filename != "filelist.txt" {
        anyhow::bail!("unsupported FileList filename {filename}");
    }
    if should_cancel() {
        anyhow::bail!("filelist creation canceled");
    }
    let plan = plan_filelist_write_cancellable_inner(
        root,
        entries.iter().map(|p| (p.as_path(), 0)),
        FileListWriteOptions {
            // The legacy GUI reaches this adapter only after its overwrite
            // confirmation. New CLI/TUI callers use the public option model.
            allow_root_overwrite: true,
            propagate_to_ancestors,
        },
        PlanSource::Manual,
        exclusive_ancestor_boundary,
        should_cancel,
    )
    .map_err(|report| anyhow::anyhow!(report.summary()))?;
    let root_target = plan.root_target.clone();
    let report = execute_filelist_write_plan(&plan, should_cancel);
    if report.exit_code() == 0 {
        Ok(root_target)
    } else {
        Err(anyhow::anyhow!(report.summary()))
    }
}
mod ancestors;
pub(crate) mod auto;

#[cfg(test)]
mod ancestor_tests;

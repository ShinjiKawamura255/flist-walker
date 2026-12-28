//! Preflight keeps one logical append per parent list. Resolve the child's
//! output spelling and encode companion files only once its format is known.
use super::*;
use crate::indexer::{filelist_cache, is_cache_list};

#[derive(Debug, Clone)]
pub(super) struct Append {
    reference_start: usize,
    preferred: bool,
    pair: Option<Box<TextMirror>>,
}

fn capture_pair(
    target: &FileListWriteTarget,
    cancel: &impl Fn() -> bool,
) -> Result<Option<Box<TextMirror>>> {
    if !is_cache_list(&target.path) {
        return TextMirror::capture(target, cancel);
    }
    let heatmap = prepare_cache_part(
        target.path.with_file_name(filelist_cache::HEATMAP_NAME),
        cancel,
    )?;
    anyhow::ensure!(
        heatmap.parent_identity == target.parent_identity,
        "Parent FileList root changed"
    );
    Ok(Some(Box::new(TextMirror {
        cache: target.clone(),
        heatmap,
    })))
}

pub(super) fn append(
    path: &Path,
    child: &Path,
    preferred: bool,
    cancel: &impl Fn() -> bool,
) -> Result<Option<FileListWriteTarget>> {
    let standalone = is_cache_list(path);
    let mut target = prepare_filelist_target(
        path.to_owned(),
        if standalone {
            TargetRead::Manual
        } else {
            TargetRead::Ancestor
        },
        cancel,
    )?;
    target.kind = FileListWriteTargetKind::Ancestor;
    target.preserve_mtime_on_success = true;
    let mut kinds = Vec::new();
    let mut text = if standalone {
        let (bytes, prior_kinds) = filelist_cache::standalone_snapshot(path, cancel)?;
        revalidate_filelist_target(&target)?;
        kinds = prior_kinds;
        String::from_utf8(bytes)?
    } else {
        let prior = target
            .prior
            .bytes
            .as_deref()
            .context("Ancestor FileList disappeared")?;
        let prior = std::str::from_utf8(prior)?;
        prior.strip_prefix('\u{feff}').unwrap_or(prior).to_owned()
    };
    if parent_filelist_content_contains_child_reference(path, child, &text) {
        return Ok(None);
    }
    // An unusable parent stops discovery here. A peer change after this
    // snapshot is a conflict and fails the whole write instead.
    let pair = if preferred {
        capture_pair(&target, cancel)?
    } else {
        None
    };
    if pair.is_some() && !standalone {
        kinds = filelist_cache::preserved_kinds(path, cancel).unwrap_or_default();
    }
    if !kinds.is_empty() {
        kinds.push(1);
    }
    target.kinds = kinds;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    target.ancestor = Some(Box::new(Append {
        reference_start: text.len(),
        preferred,
        pair,
    }));
    append_reference(&mut text, path, child)?;
    target.content = text.into_bytes();
    Ok(Some(target))
}

fn append_reference(text: &mut String, parent: &Path, child: &Path) -> Result<()> {
    let relative =
        filelist_line_for_entry(child, parent.parent().context("Missing ancestor")?, None);
    append_checked_line(text, &relative, child)?;
    text.push('\n');
    Ok(())
}

impl FileListWriteTarget {
    pub(super) fn for_cache_child(&self, child: &Path) -> Result<Self> {
        let mut target = self.clone();
        let append = self
            .ancestor
            .as_ref()
            .context("Missing ancestor snapshot")?;
        target.content.truncate(append.reference_start);
        let mut text = String::from_utf8(target.content)?;
        append_reference(&mut text, &target.path, child)?;
        target.content = text.into_bytes();
        Ok(target)
    }

    pub(super) fn has_parent_pair(&self) -> bool {
        self.ancestor
            .as_ref()
            .is_some_and(|append| append.pair.is_some())
    }

    pub(super) fn check_parent_selection(&self, cancel: &impl Fn() -> bool) -> std::io::Result<()> {
        let Some(append) = &self.ancestor else {
            return Ok(());
        };
        if is_cache_list(&self.path) {
            return check_cache_root_selection(&self.path, cancel);
        }
        if append.preferred {
            check_root_selection(self)?;
            if append.pair.is_none()
                && filelist_cache::standalone(&self.path.with_file_name(filelist_cache::CACHE_NAME))
            {
                return Err(std::io::Error::other(
                    "Parent FileList.cache appeared after planning",
                ));
            }
        } else {
            // Only the preferred spelling owns the cache. A secondary
            // append was planned without that companion snapshot.
            let root = self
                .path
                .parent()
                .ok_or_else(|| std::io::Error::other("Missing ancestor"))?;
            if preferred_root_filelist_write_target(root)? == self.path {
                return Err(std::io::Error::other("Parent FileList selection changed"));
            }
        }
        Ok(())
    }
}

impl FileListWritePlan {
    pub(super) fn companion_source(
        &self,
        target: &FileListWriteTarget,
    ) -> Option<&FileListWriteTarget> {
        if target.kind == FileListWriteTargetKind::Ancestor && target.cache_part.is_some() {
            return self.targets.iter().find(|source| {
                source.has_parent_pair()
                    && !is_cache_list(&source.path)
                    && source.path.parent() == target.path.parent()
            });
        }
        self.mirror_source()
    }

    pub(super) fn stage_ancestors(
        &self,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<(usize, Box<TextMirror>)>> {
        let mut pairs = Vec::new();
        for (index, source) in self.targets.iter().enumerate() {
            let Some(append) = &source.ancestor else {
                continue;
            };
            let Some(pair) = &append.pair else {
                continue;
            };
            anyhow::ensure!(!cancel(), "Canceled");
            revalidate_filelist_target(source)?;
            let mut pair = pair.clone();
            pair.stage(source, &source.content, &source.kinds, cancel)?;
            for part in [&mut pair.heatmap, &mut pair.cache] {
                part.kind = FileListWriteTargetKind::Ancestor;
                part.preserve_mtime_on_success = true;
            }
            pairs.push((index, pair));
        }
        Ok(pairs)
    }
}

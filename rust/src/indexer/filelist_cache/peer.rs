//! First contact verifies the original and the complete decoded listing.
//! A checksum supplied by another computer is not an authorization to
//! inject paths or suppress matches. Remember only a locally validated hash.
use super::*;

impl Cache {
    fn read_all_rows(&mut self, cancel: &impl Fn() -> bool) -> Option<(Hit, Vec<Frame>)> {
        let mode = ReadMode::Rows(None);
        let (mut hit, blocks, payload) = self.parse(self.logical_size, mode, cancel)?;
        read_frames(&mut self.file, &blocks, payload, &mut hit, mode, cancel)?;
        Some((hit, blocks))
    }

    // Only an explicitly standalone directory is bound to FileList.cache
    // itself. A detached accelerator is bound to its original text filename.
    fn with_standalone<T>(
        list: &Path,
        cancel: &impl Fn() -> bool,
        read: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        use crate::indexer::filelist_writer::file_metadata_fingerprint;
        if !crate::indexer::is_cache_list(list) || cancel() {
            return None;
        }
        let file = shared::open_paths(list, None)?;
        let before = file_metadata_fingerprint(list, &file.metadata().ok()?).ok()?;
        let mut cache = Self::read_directory(
            file,
            shared::key(list)?,
            None,
            Some(list.with_file_name(shared::HEATMAP)),
            cancel,
        )?;
        let prefix = std::str::from_utf8(&cache.bytes[cache.prefix.clone()]).ok()?;
        if !prefix.is_empty() {
            let settings = prefix.strip_prefix('\u{feff}').unwrap_or(prefix);
            if !settings.ends_with('\n')
                || settings.contains('\0')
                || !settings.lines().all(crate::indexer::auto::is_directive)
            {
                return None;
            }
        }
        let result = read(&mut cache)?;
        let after = list.symlink_metadata().ok()?;
        (!cancel() && after.is_file() && file_metadata_fingerprint(list, &after).ok()? == before)
            .then_some(result)
    }

    pub(in crate::indexer::filelist_cache) fn standalone_header(
        list: &Path,
        cancel: &impl Fn() -> bool,
    ) -> Option<Vec<u8>> {
        Self::with_standalone(list, cancel, |cache| {
            Some(cache.bytes[cache.prefix.clone()].to_vec())
        })
    }

    pub(in crate::indexer::filelist_cache) fn lookup_standalone(
        list: &Path,
        cancel: &impl Fn() -> bool,
        text: Option<&mut Vec<u8>>,
    ) -> Option<Hit> {
        Self::with_standalone(list, cancel, |cache| {
            let Stamp::Content(expected) = cache.stamp else {
                return None;
            };
            // No text fallback. Verify every row and the embedded settings before
            // offering the snapshot, even for a one-shot filtered query.
            let (hit, blocks) = cache.read_all_rows(cancel)?;
            cache.check_rows(list, &hit, &blocks, expected, cancel, text)?;
            Some(hit)
        })
    }

    pub(in crate::indexer::filelist_cache) fn lookup_shared(
        mut self,
        list: &Path,
        size: usize,
        q: Option<&str>,
        local: Option<Self>,
        cancel: &impl Fn() -> bool,
    ) -> Option<Lookup> {
        let Stamp::Content(expected) = self.stamp else {
            return None;
        };
        let (mut source, before) = version::open(list, size)?;
        let proof = match before {
            version::Observation::Generation(generation) => {
                shared::proof(list, generation, &self.bytes[self.bytes.len() - 32..])
            }
            version::Observation::Identity(_) => None,
        };
        if proof
            .as_ref()
            .is_some_and(|(p, key)| shared::trusted(p, key))
        {
            let hit = self.decode(size, q, cancel)?;
            return (version::open(list, size)?.1 == before).then_some(Lookup::Cached(hit));
        }

        // Reuse a single bounded read for fallback instead of fetching
        // an edited list again for validation and then for text parsing.
        let mut text = Vec::with_capacity(size);
        scan(&mut source, size, cancel, |chunk| {
            text.extend_from_slice(chunk);
            Some(())
        })?;
        if version::open(list, size)?.1 != before {
            return None;
        }
        if checksum(&text, cancel)? != expected {
            return Some(Lookup::Text(text));
        }
        // Without a generation, validate the text and every decoded row on
        // each read. If the peer has no kinds, prefer a local content slot
        // verified by the same read; generation-only slots remain unusable.
        let identity_only = matches!(before, version::Observation::Identity(_));
        let fallback = identity_only.then_some(text);
        let (hit, blocks) = self.read_all_rows(cancel)?;
        if let Some(text) = fallback {
            if hit.kinds.iter().all(|&kind| kind == 0) {
                if let Some(cache) =
                    local.filter(|c| c.needs_digest() && c.matches_source(list, size, expected))
                {
                    let hit = cache.decode(size, q, cancel)?;
                    return (version::open(list, size)?.1 == before).then_some(Lookup::Cached(hit));
                }
                return Some(Lookup::Text(text));
            }
        }
        self.check_rows(list, &hit, &blocks, expected, cancel, None)?;
        if cancel() || version::open(list, size)?.1 != before {
            return None;
        }
        if let Some((path, key)) = proof {
            if prepare_store(&path).is_some() {
                let _ = store_image(&path, &key, cancel);
            }
        }
        (version::open(list, size)?.1 == before).then_some(Lookup::Cached(hit))
    }

    fn check_rows(
        &self,
        list: &Path,
        hit: &Hit,
        blocks: &[Frame],
        expected: [u8; 32],
        cancel: &impl Fn() -> bool,
        mut text: Option<&mut Vec<u8>>,
    ) -> Option<()> {
        let prefix = &self.bytes[self.prefix.clone()];
        if !prefix.is_empty() {
            let header = std::str::from_utf8(prefix).ok()?;
            let header = header.strip_prefix('\u{feff}').unwrap_or(header);
            if header.contains('\0')
                || !header.ends_with('\n')
                || !header.lines().all(|s| s.starts_with('#'))
            {
                return None;
            }
        }
        let mut hash = Sha256::new();
        hash.update(prefix);
        let mut remaining = self.logical_size.checked_sub(prefix.len())?;
        if let Some(text) = &mut text {
            text.try_reserve_exact(self.logical_size).ok()?;
            text.extend_from_slice(prefix);
        }
        let mut ascii = Sha256::new();
        let mut japanese = Sha256::new();
        let mut line = String::new();
        let mut rows = hit.raw_rows_from(0);
        let mut seen = std::collections::HashSet::new();
        for frame in blocks {
            if cancel() {
                return None;
            }
            let paths: Vec<_> = rows.by_ref().take(frame.block.count).collect();
            for &path in &paths {
                if !seen.insert(shared::local_spelling(path)) {
                    return None;
                }
                if matches!(
                    path.rsplit(['/', '\\']).next(),
                    Some("FileList.txt" | "filelist.txt")
                ) && list.file_name()? != path
                    && self.bytes[self.prefix.end] & NESTED == 0
                {
                    return None;
                }
                line.clear();
                crate::indexer::filelist_writer::append_path(&mut line, "", path);
                line.push('\n');
                remaining = remaining.checked_sub(line.len())?;
                hash.update(line.as_bytes());
                if let Some(text) = &mut text {
                    text.extend_from_slice(line.as_bytes());
                }
            }
            // Reproduce the expected map hashes without fetching the maps.
            let (a, j) = encoder::heatmaps(&paths);
            if a.len() != frame.ascii_range.len() || j.len() != frame.japanese_range.len() {
                return None;
            }
            ascii.update(a);
            japanese.update(j);
        }
        let sections = self.sections.as_ref()?;
        (remaining == 0
            && <[u8; 32]>::from(hash.finalize()) == expected
            && <[u8; 32]>::from(ascii.finalize()) == sections.ascii.digest
            && <[u8; 32]>::from(japanese.finalize()) == sections.japanese.digest)
            .then_some(())
    }
}

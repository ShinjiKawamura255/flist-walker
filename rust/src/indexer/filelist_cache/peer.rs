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

    // The same portable directory can serve as a list or accelerate text.
    // Only the latter may use the text generation as a verification proof.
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
            shared::key(),
            None,
            Some(list.with_file_name(shared::HEATMAP)),
            cancel,
        )?;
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

    pub(in crate::indexer::filelist_cache) fn standalone_inspection(
        list: &Path,
        cancel: &impl Fn() -> bool,
        verify: impl FnOnce(&[u8]) -> bool,
    ) -> Option<StandaloneInspection> {
        Self::with_standalone(list, cancel, |cache| {
            let Stamp::Content(text) = cache.stamp else {
                return None;
            };
            let header = cache.bytes[cache.prefix.clone()].to_vec();
            let body = if verify(&header) {
                Some(
                    cache
                        .verified_read(list, text, None, FramePolicy::Checksums, cancel)?
                        .1,
                )
            } else {
                None
            };
            let tag = cache.bytes[cache.bytes.len() - 32..].try_into().ok()?;
            Some(StandaloneInspection {
                header,
                text,
                body,
                tag,
            })
        })
    }

    pub(in crate::indexer::filelist_cache) fn lookup_standalone(
        list: &Path,
        query: Option<&str>,
        cancel: &impl Fn() -> bool,
        text: Option<&mut Vec<u8>>,
    ) -> Option<Hit> {
        Self::with_standalone(list, cancel, |cache| {
            let Stamp::Content(expected) = cache.stamp else {
                return None;
            };
            // Maintenance always reconstructs the canonical text from scratch.
            if let Some(text) = text {
                let (hit, blocks) = cache.read_all_rows(cancel)?;
                cache.check_rows(&hit, &blocks, expected, cancel, Some(text), None)?;
                return Some(hit);
            }
            Some(
                cache
                    .verified_read(list, expected, query, FramePolicy::VerifyAll, cancel)?
                    .0,
            )
        })
    }

    fn verified_read(
        &mut self,
        list: &Path,
        expected: [u8; 32],
        query: Option<&str>,
        policy: FramePolicy,
        cancel: &impl Fn() -> bool,
    ) -> Option<(Hit, [u8; 32])> {
        let proof = shared::StandaloneProof::new(
            list,
            self.logical_size,
            &self.bytes[self.bytes.len() - 32..],
        );
        if let Some(body) = proof
            .as_ref()
            .and_then(shared::StandaloneProof::verified_body)
        {
            let mode = ReadMode::Rows(query);
            let (mut hit, frames, payload) =
                self.parse_frames(self.logical_size, mode, policy, cancel)?;
            read_frames(&mut self.file, &frames, payload, &mut hit, mode, cancel)?;
            return Some((hit, body));
        }

        // First contact checks every decoded row, independently of the query.
        // With no header the verified full digest is also the body digest.
        let (hit, blocks) = self.read_all_rows(cancel)?;
        let mut body = (!self.prefix.is_empty()).then(Sha256::new);
        self.check_rows(&hit, &blocks, expected, cancel, None, body.as_mut())?;
        let body = body.map_or(expected, |hash| hash.finalize().into());
        if let Some(proof) = proof {
            if !cancel() {
                proof.remember(body, cancel);
            }
        }
        Some((hit, body))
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
            .is_some_and(|(slots, key)| slots.trusted(key))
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
        self.check_rows(&hit, &blocks, expected, cancel, None, None)?;
        if cancel() || version::open(list, size)?.1 != before {
            return None;
        }
        if let Some((slots, key)) = proof {
            let path = slots.destination();
            if prepare_store(path).is_some() {
                let _ = store_image(path, &key, cancel);
            }
        }
        (version::open(list, size)?.1 == before).then_some(Lookup::Cached(hit))
    }

    fn check_rows(
        &self,
        hit: &Hit,
        blocks: &[Frame],
        expected: [u8; 32],
        cancel: &impl Fn() -> bool,
        mut text: Option<&mut Vec<u8>>,
        mut body: Option<&mut Sha256>,
    ) -> Option<()> {
        #[cfg(test)]
        ROW_CHECKS.set(ROW_CHECKS.get() + 1);
        let prefix = &self.bytes[self.prefix.clone()];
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
                if Block::child_candidate(path) && self.bytes[self.prefix.end] & NESTED == 0 {
                    return None;
                }
                line.clear();
                crate::indexer::filelist_writer::append_path(&mut line, "", path);
                line.push('\n');
                remaining = remaining.checked_sub(line.len())?;
                hash.update(line.as_bytes());
                if let Some(body) = &mut body {
                    body.update(line.as_bytes());
                }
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

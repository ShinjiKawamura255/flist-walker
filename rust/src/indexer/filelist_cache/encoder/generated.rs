use super::*;

// Writer input is already unique, canonical and quoted. Retain only one
// unfinished block after the cache threshold is crossed.
#[derive(Debug)]
pub(in crate::indexer) struct Generated {
    pub(in crate::indexer::filelist_cache) image: Image,
    pub(in crate::indexer) size: usize,
    pub(in crate::indexer) digest: [u8; 32],
    pub(in crate::indexer) needs_filter: bool,
}
#[derive(Default)]
pub(in crate::indexer) struct Generator {
    image: Image,
    size: usize,
    rows: usize,
    hash: Sha256,
    omitted: usize,
    disabled: bool,
    needs_filter: bool,
}

const FLAGS: usize = 80 + SECTION_HEADER + 4;
const RECORD: usize = 4 + 4 + 1 + 4 + 4 + 4 + 32;
impl Generator {
    pub(in crate::indexer) fn flush(
        &mut self,
        list: &Path,
        text: &mut String,
        kinds: &[u8],
        last: bool,
        cancel: &impl Fn() -> bool,
    ) -> anyhow::Result<()> {
        if self.disabled
            || (self.size == 0 && text.len() < crate::indexer::filelist_cache::MIN)
            || (!last && text.len() < BLOCK_BYTES * 2)
        {
            return Ok(());
        }
        if self.image.bytes.is_empty() {
            #[cfg(test)]
            BUILDS.set(BUILDS.get() + 1);
            self.image.stamp = 48;
            self.image.bytes.resize(FLAGS + 1, 0);
        }
        let mut consumed = 0;
        let mut rows = Vec::with_capacity(BLOCK);
        while consumed < text.len() && (last || text.len() - consumed >= BLOCK_BYTES) {
            anyhow::ensure!(!cancel(), "filelist creation canceled");
            rows.clear();
            let mut len = 0;
            let mut logical = 0;
            for row in text[consumed..].split_inclusive('\n').take(BLOCK) {
                if len + row.len() > BLOCK_BYTES {
                    break;
                }
                let raw = &row[..row.len() - 1];
                let path = crate::indexer::filelist_reader::strip_wrapping_quotes(raw);
                if raw.len() > 4096 || !paths::safe_relative(path) {
                    self.disabled = true;
                    break;
                }
                if matches!(
                    path.rsplit(['/', '\\']).next(),
                    Some("FileList.txt" | "filelist.txt")
                ) && list.file_name().is_some_and(|n| n != path)
                {
                    self.image.bytes[FLAGS] |= NESTED;
                }
                self.needs_filter |= crate::indexer::auto::excluded(list, raw);
                rows.push(path);
                logical += path.len() + 1;
                len += row.len();
            }
            let image = &mut self.image;
            let head = image.bytes.len();
            if self.disabled
                || rows.is_empty()
                || self.size + len > crate::indexer::filelist_cache::MAX
                || self.rows + rows.len() > MAX_ROWS
                || head + RECORD + 68 > MAX_DIRECTORY
                || encode_block(
                    &mut image.bytes,
                    &mut image.frames,
                    &mut image.ascii,
                    &mut image.japanese,
                    &rows,
                    logical,
                    &kinds[self.rows..self.rows + rows.len()],
                )
                .is_err()
                || image.frames.len() > MAX_PATHS
                || image.ascii.len() > MAX_ASCII
                || image.japanese.len() > MAX_JAPANESE
            {
                // A cache limit or a failed scratch write must not lose rows.
                image.bytes.truncate(head);
                let mut plain = Vec::with_capacity(self.size + text.len() - consumed);
                let written = image.replay(
                    |chunk| plain.write_all(chunk.as_bytes()),
                    || {
                        if cancel() {
                            Err(io::Error::other("Canceled"))
                        } else {
                            Ok(())
                        }
                    },
                )?;
                anyhow::ensure!(
                    written == <[u8; 32]>::from(self.hash.clone().finalize()),
                    "FileList scratch mismatch"
                );
                plain.extend_from_slice(&text.as_bytes()[consumed..]);
                *text = String::from_utf8(plain)?;
                *self = Self {
                    disabled: true,
                    ..Default::default()
                };
                return Ok(());
            }
            self.rows += rows.len();
            self.size += len;
            self.omitted += len - logical;
            self.hash.update(&text.as_bytes()[consumed..consumed + len]);
            consumed += len;
        }
        text.drain(..consumed);
        Ok(())
    }

    pub(in crate::indexer) fn finish(mut self, kinds: &[u8]) -> Option<Generated> {
        if self.size == 0 {
            return None;
        }
        self.image.bytes[12..16].copy_from_slice(&(self.size as u32).to_le_bytes());
        if self.omitted != 0 {
            self.image.bytes[FLAGS] |= LOGICAL_ROWS;
            put(&mut self.image.bytes, self.omitted);
        }
        self.image.bytes[FLAGS] |= KINDS;
        self.image.bytes.extend(Sha256::digest(kinds));
        Some(Generated {
            image: self.image,
            needs_filter: self.needs_filter,
            size: self.size,
            digest: self.hash.finalize().into(),
        })
    }
}
impl Image {
    // Only called on locally generated canonical rows. This is
    // never a decoder for external caches or for handwritten FileLists.
    fn replay(
        &self,
        mut emit: impl FnMut(&str) -> io::Result<()>,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<[u8; 32]> {
        self.frames.read(|file| {
            let mut hash = Sha256::new();
            let mut frame = Vec::new();
            let mut text = String::with_capacity(BLOCK_BYTES);
            let prefix =
                u32::from_le_bytes(self.bytes[FLAGS - 4..FLAGS].try_into().unwrap()) as usize;
            let header = &self.bytes[FLAGS..FLAGS + prefix];
            if prefix > 0 {
                hash.update(header);
                emit(std::str::from_utf8(header).map_err(io::Error::other)?)?;
            }
            for record in self.bytes[FLAGS + prefix + 1..].chunks_exact(RECORD) {
                check()?;
                let field =
                    |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap()) as usize;
                frame.resize(field(17), 0);
                file.read_exact(&mut frame)?;
                let invalid = || io::Error::other("Invalid FileList scratch frame");
                if Sha256::digest(&frame)[..] != record[21..] {
                    return Err(invalid());
                }
                let raw = crate::indexer::filelist_cache::codec::unpack(&mut frame.as_slice())
                    .ok_or_else(invalid)?;
                text.clear();
                paths::decode(&raw, field(0), record[8] & 1 != 0, |_, path| {
                    crate::indexer::filelist_writer::append_path(
                        &mut text,
                        "",
                        std::str::from_utf8(path).ok()?,
                    );
                    text.push('\n');
                    Some(())
                })
                .ok_or_else(invalid)?;
                hash.update(text.as_bytes());
                emit(&text)?;
            }
            Ok(hash.finalize().into())
        })
    }
}
impl Generated {
    pub(in crate::indexer) fn filter_managed(
        &self,
        list: &Path,
        kinds: &mut Vec<u8>,
        text: &mut String,
        cancel: &impl Fn() -> bool,
    ) -> anyhow::Result<Option<Self>> {
        let mut builder = Generator::default();
        let mut source = 0;
        let mut kept = 0;
        let digest = self.image.replay(
            |chunk| {
                for line in chunk.lines() {
                    if !crate::indexer::auto::excluded(list, line) {
                        kinds[kept] = kinds[source];
                        kept += 1;
                        text.push_str(line);
                        text.push('\n');
                    }
                    source += 1;
                }
                builder
                    .flush(list, text, &kinds[..kept], false, cancel)
                    .map_err(io::Error::other)
            },
            || {
                if cancel() {
                    Err(io::Error::other("Canceled"))
                } else {
                    Ok(())
                }
            },
        )?;
        anyhow::ensure!(digest == self.digest, "FileList scratch mismatch");
        kinds.truncate(kept);
        builder.flush(list, text, kinds, true, cancel)?;
        Ok(builder.finish(kinds))
    }

    pub(in crate::indexer) fn prepend(
        &mut self,
        header: &[u8],
        cancel: &impl Fn() -> bool,
    ) -> io::Result<()> {
        self.size += header.len();
        self.image.bytes[12..16].copy_from_slice(&(self.size as u32).to_le_bytes());
        self.image.bytes[FLAGS - 4..FLAGS].copy_from_slice(&(header.len() as u32).to_le_bytes());
        self.image
            .bytes
            .splice(FLAGS..FLAGS, header.iter().copied());
        self.digest = self.image.replay(
            |_| Ok(()),
            || {
                if cancel() {
                    Err(io::Error::other("Canceled"))
                } else {
                    Ok(())
                }
            },
        )?;
        Ok(())
    }

    pub(in crate::indexer) fn write_text(
        &self,
        out: &mut dyn Write,
        check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        if self
            .image
            .replay(|chunk| out.write_all(chunk.as_bytes()), check)?
            != self.digest
        {
            return Err(io::Error::other("FileList scratch mismatch"));
        }
        Ok(())
    }

    pub(in crate::indexer) fn matches(&self, path: &Path) -> io::Result<bool> {
        let mut file = std::fs::File::open(path)?;
        let mut hash = Sha256::new();
        Ok(
            crate::indexer::filelist_cache::scan(&mut file, self.size, &|| false, |b| {
                hash.update(b);
                Some(())
            })
            .is_some()
                && <[u8; 32]>::from(hash.finalize()) == self.digest,
        )
    }
}

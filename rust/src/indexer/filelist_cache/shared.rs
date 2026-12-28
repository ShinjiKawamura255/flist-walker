//! Portable FWPAIR01 directory and path frames, with the two optional
//! heatmap sections in FWMAPS01. Only a committed writer publishes these.
use super::*;
use crate::fs_atomic::{write_stream_atomic, AtomicWriteMetadata};
use crate::indexer::filelist_writer::{
    file_metadata_fingerprint, filelist_directory_identity, inspect_filelist_target,
    FileMetadataFingerprint,
};

pub(super) const PATHS: &[u8; 8] = b"FWPAIR01";
pub(super) const MAPS: &[u8; 8] = b"FWMAPS01";
pub(super) const CACHE: &str = "FileList.cache";
pub(super) const HEATMAP: &str = "FileList.heatmap";

pub(in crate::indexer) fn artifact_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(CACHE) || name.eq_ignore_ascii_case(HEATMAP)
}

fn regular(path: &Path) -> Option<fs::File> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let file = options.open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

pub(super) fn open(path: &Path, magic: &[u8; 8]) -> Option<fs::File> {
    open_with_header(path, magic).map(|(file, _)| file)
}

fn open_with_header(path: &Path, magic: &[u8; 8]) -> Option<(fs::File, usize)> {
    let mut file = regular(path)?;
    let mut buf = [0; 8];
    file.read_exact(&mut buf).ok()?;
    if buf != *magic {
        return None;
    }
    let len = file.metadata().ok()?.len();
    if magic == MAPS {
        let mut size = [0; 4];
        file.read_exact(&mut size).ok()?;
        let payload = u32::from_le_bytes(size) as usize;
        (payload <= MAX_ASCII + MAX_JAPANESE && payload as u64 + 12 == len).then_some((file, 12))
    } else {
        // A matching name or a text file starting with the magic is not enough.
        let mut start = [0; 76];
        file.read_exact(&mut start).ok()?;
        let header = u32::from_le_bytes(start[..4].try_into().ok()?) as usize + 32;
        let frames = u32::from_le_bytes(start[72..].try_into().ok()?) as usize;
        ((8 + 4 + 4 + 64 + SECTION_HEADER + 5 + 32..=MAX_DIRECTORY).contains(&header)
            && frames <= MAX_PATHS
            && (header + frames) as u64 == len)
            .then_some((file, header))
    }
}

// A matching trailer only lets us keep the local reader. Never accept a
// shared frame or a hint until the normal peer verification has succeeded.
pub(super) fn open_paths(list: &Path, local_digest: Option<&[u8]>) -> Option<fs::File> {
    use std::io::{Seek, SeekFrom};
    let (mut file, header) = open_with_header(&list.with_file_name(CACHE), PATHS)?;
    if let Some(local) = local_digest {
        let mut digest = [0; 32];
        file.seek(SeekFrom::Start((header - 64) as u64)).ok()?;
        file.read_exact(&mut digest).ok()?;
        if digest == local {
            return None;
        }
    }
    file.rewind().ok()?;
    Some(file)
}

// Only a cache with its own key is usable after removing the text. Older
// text-bound accelerators are never promoted by changing file names.
pub(in crate::indexer) fn standalone(path: &Path) -> bool {
    use std::io::{Seek, SeekFrom};
    if path.file_name().is_none_or(|name| name != CACHE) {
        return false;
    }
    open(path, PATHS).is_some_and(|mut file| {
        let mut source = [0; 32];
        file.seek(SeekFrom::Start(16)).is_ok()
            && file.read_exact(&mut source).is_ok()
            && source == key()
    })
}

pub(in crate::indexer) fn generated(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    artifact_name(name)
        && open(
            path,
            if name.eq_ignore_ascii_case(CACHE) {
                PATHS
            } else {
                MAPS
            },
        )
        .is_some()
}

fn existing(path: &Path, magic: &[u8; 8]) -> Option<Option<FileMetadataFingerprint>> {
    let Some(meta) = inspect_filelist_target(path).ok()? else {
        return Some(None);
    };
    open(path, magic)?;
    Some(Some(file_metadata_fingerprint(path, &meta).ok()?))
}

pub(super) fn key() -> [u8; 32] {
    Sha256::digest(CACHE.as_bytes()).into()
}

// The header is part of the logical text. Accept the same spelling when
// publishing, inspecting settings and verifying the complete listing.
pub(super) fn valid_prefix(prefix: &[u8]) -> bool {
    if prefix.is_empty() {
        return true;
    }
    let Ok(header) = std::str::from_utf8(prefix) else {
        return false;
    };
    let header = header.strip_prefix('\u{feff}').unwrap_or(header);
    prefix.len() <= 4096
        && header.ends_with('\n')
        && !header.contains('\0')
        && header
            .lines()
            .all(|s| s.starts_with('#') && crate::indexer::auto::is_directive(s))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn save(
    list: &Path,
    parent: &FileSystemObjectIdentity,
    before: version::Observation,
    size: usize,
    digest: [u8; 32],
    image: &Image,
    bytes: &mut [u8],
    cancel: &impl Fn() -> bool,
) -> Option<()> {
    if image.requires_source || size > MAX || bytes.len() > MAX_DIRECTORY {
        return None;
    }
    let root = list.parent()?;
    let current = || {
        !cancel()
            && filelist_directory_identity(root).as_ref().ok() == Some(parent)
            && version::open(list, size).is_some_and(|(_, now)| now == before)
    };
    if !current() {
        return None;
    }
    let cache = root.join(CACHE);
    let maps = root.join(HEATMAP);
    let prev_cache = existing(&cache, PATHS)?;
    if prev_cache.is_some() && standalone(&cache) {
        // Publishing a disposable accelerator grants no overwrite consent.
        return None;
    }
    let prev_maps = existing(&maps, MAPS)?;
    let put = |path: &Path,
               magic: &[u8; 8],
               previous: Option<FileMetadataFingerprint>,
               data: &[u8],
               parts: &[&spool::Spool]| {
        if !current() {
            return None;
        }
        write_stream_atomic(
            path,
            |file| {
                use std::io::Write;
                file.write_all(data)?;
                for part in parts {
                    part.copy(file, cancel)?;
                }
                Ok(())
            },
            AtomicWriteMetadata {
                permissions: Some(list.metadata().ok()?.permissions()),
                ..Default::default()
            },
            |_| {
                if current() && existing(path, magic) == Some(previous.clone()) {
                    Ok(())
                } else {
                    Err(std::io::Error::other(
                        "FileList or cache destination changed",
                    ))
                }
            },
        )
        .ok()
    };
    let header = portable_headers(digest, image, bytes, cancel)?;
    put(
        &maps,
        MAPS,
        prev_maps,
        &header,
        &[&image.ascii, &image.japanese],
    )?;
    put(&cache, PATHS, prev_cache, bytes, &[&image.frames])
}

fn portable_headers(
    digest: [u8; 32],
    image: &Image,
    bytes: &mut [u8],
    cancel: &impl Fn() -> bool,
) -> Option<Vec<u8>> {
    let head = bytes.len() - 32;
    bytes[..8].copy_from_slice(PATHS);
    bytes[16..48].copy_from_slice(&key());
    bytes[48..80].copy_from_slice(&digest);
    let tag = checksum(&bytes[..head], cancel)?;
    bytes[head..].copy_from_slice(&tag);
    let mut header = MAPS.to_vec();
    codec::put(&mut header, image.ascii.len() + image.japanese.len());
    Some(header)
}

// The two destinations share staged frames. The normal write transaction
// owns replacement, cancellation, and restoration of both prior files.
#[derive(Clone, Debug)]
pub(in crate::indexer) struct StandalonePart {
    pub(in crate::indexer) name: &'static str,
    header: Vec<u8>,
    pub(in crate::indexer) data: std::sync::Arc<Generated>,
}

impl StandalonePart {
    fn sections(&self) -> impl Iterator<Item = &Spool> {
        let image = &self.data.image;
        if self.name == CACHE {
            [Some(&image.frames), None]
        } else {
            [Some(&image.ascii), Some(&image.japanese)]
        }
        .into_iter()
        .flatten()
    }

    pub(in crate::indexer) fn write(
        &self,
        file: &mut fs::File,
        cancel: &impl Fn() -> bool,
    ) -> std::io::Result<()> {
        use std::io::Write;
        file.write_all(&self.header)?;
        for part in self.sections() {
            part.copy(file, cancel)?;
        }
        Ok(())
    }

    pub(in crate::indexer) fn matches(&self, path: &Path) -> std::io::Result<bool> {
        let mut file = fs::File::open(path)?;
        let size = self.header.len() + self.sections().map(Spool::len).sum::<usize>();
        if file.metadata()?.len() != size as u64 {
            return Ok(false);
        }
        let mut header = vec![0; self.header.len()];
        file.read_exact(&mut header)?;
        if header != self.header {
            return Ok(false);
        }
        for part in self.sections() {
            if !part.matches_prefix(&mut file)? {
                return Ok(false);
            }
        }
        Ok(file.read(&mut [0])? == 0)
    }
}

pub(in crate::indexer) fn standalone_parts(
    path: &Path,
    generated: Option<&std::sync::Arc<Generated>>,
    text: &[u8],
    kinds: &[u8],
    cancel: &impl Fn() -> bool,
) -> anyhow::Result<[StandalonePart; 2]> {
    standalone_parts_with_reuse(path, generated, text, kinds, cancel, None)
}

pub(in crate::indexer) fn standalone_parts_with_reuse(
    path: &Path,
    generated: Option<&std::sync::Arc<Generated>>,
    text: &[u8],
    kinds: &[u8],
    cancel: &impl Fn() -> bool,
    reuse: Option<Reuse>,
) -> anyhow::Result<[StandalonePart; 2]> {
    use anyhow::ensure;
    // A staged image can gain a settings prefix after its frames were built.
    ensure!(
        generated.map_or(text.len(), |g| g.size) <= MAX,
        CacheSkip::TooLarge
    );
    ensure!(kinds.len() <= MAX_ROWS, CacheSkip::TooManyRows);
    let data = if let Some(generated) = generated {
        generated.clone()
    } else {
        let image = encoder::build_with_kinds(path, [0; 32], text, cancel, reuse, kinds)?;
        std::sync::Arc::new(Generated {
            image,
            size: text.len(),
            digest: checksum(text, cancel).ok_or(CacheSkip::Canceled)?,
            needs_filter: false,
        })
    };
    ensure!(!data.image.requires_source, CacheSkip::UnsupportedRows);
    let mut header = data
        .image
        .header([0; 32], Stamp::Content(data.digest), cancel)
        .ok_or(CacheSkip::Canceled)?;
    ensure!(header.len() <= MAX_DIRECTORY, CacheSkip::CacheLimit);
    let maps = portable_headers(data.digest, &data.image, &mut header, cancel)
        .ok_or(CacheSkip::Canceled)?;
    Ok([
        StandalonePart {
            name: HEATMAP,
            header: maps,
            data: data.clone(),
        },
        StandalonePart {
            name: CACHE,
            header,
            data,
        },
    ])
}

// Keep small verification records separate from the eight large .bin slots.
// A second deterministic location avoids evicting a frequently read peer on
// the first collision. Neither placement nor an existing record grants trust.
pub(super) struct ProofSlots([PathBuf; 2]);

impl ProofSlots {
    fn new(path: &Path, key: &[u8; 32]) -> Self {
        let second = if key[1] == key[0] { !key[0] } else { key[1] };
        Self([key[0], second].map(|i| path.with_file_name(format!("{i:02x}.verified"))))
    }

    fn read<const N: usize>(&self, valid: impl Fn(&[u8; N]) -> bool) -> Option<[u8; N]> {
        if !private(self.0[0].parent()?) {
            return None;
        }
        self.0.iter().find_map(|path| {
            let mut file = regular(path)?;
            let mut bytes = [0; N];
            if file.metadata().ok()?.len() != N as u64 {
                return None;
            }
            file.read_exact(&mut bytes).ok()?;
            valid(&bytes).then_some(bytes)
        })
    }

    pub(super) fn trusted(&self, key: &[u8; 32]) -> bool {
        self.read::<32>(|bytes| bytes == key).is_some()
    }

    pub(super) fn destination(&self) -> &Path {
        let [first, second] = &self.0;
        if first
            .symlink_metadata()
            .is_ok_and(|m| matches!(m.len(), 32 | 64))
        {
            second
        } else {
            first
        }
    }
}

// A peer has a different path, device ID and possibly a different change
// indicator. Bind *its* observation to the verified portable directory hash.
pub(super) fn proof(
    list: &Path,
    generation: [u8; 32],
    tag: &[u8],
) -> Option<(ProofSlots, [u8; 32])> {
    let (path, key) = slot(list)?;
    let mut hash = Sha256::new();
    hash.update(b"FWPAIR01");
    hash.update(key);
    hash.update(generation);
    hash.update(tag);
    Some((ProofSlots::new(&path, &key), hash.finalize().into()))
}

// The checked directory covers the settings and the digest of every frame.
// The standalone reader always authenticates all of those frames again.
// Keep this proof separate from the one that can skip reading a text file.
pub(super) enum StandaloneProof {
    Memory([u8; 32]),
    Disk(ProofSlots, [u8; 32]),
}

#[derive(Clone, Copy)]
struct VerifiedBody {
    key: [u8; 32],
    digest: [u8; 32],
}

thread_local! {
    static LAST_SMALL: std::cell::Cell<Option<VerifiedBody>> = const { std::cell::Cell::new(None) };
}

// Bind the independently calculated body digest to this path and directory.
// Damage to either half of the local record forces another full validation.
fn body_tag(key: &[u8; 32], digest: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(key)
        .chain_update(digest)
        .finalize()
        .into()
}

impl StandaloneProof {
    pub(super) fn new(list: &Path, size: usize, tag: &[u8]) -> Option<Self> {
        // Opening a local record can cost more than rechecking a small list.
        if size < 16 * 1024 {
            let mut hash = Sha256::new();
            hash.update(list.as_os_str().as_encoded_bytes());
            hash.update(tag);
            return Some(Self::Memory(hash.finalize().into()));
        }
        let (path, key) = slot(list)?;
        let mut hash = Sha256::new();
        hash.update(b"FWPAIR01-standalone-v2");
        hash.update(key);
        hash.update(tag);
        Some(Self::Disk(
            ProofSlots::new(&path, &key),
            hash.finalize().into(),
        ))
    }

    pub(super) fn verified_body(&self) -> Option<[u8; 32]> {
        match self {
            Self::Memory(key) => LAST_SMALL
                .get()
                .filter(|record| record.key == *key)
                .map(|record| record.digest),
            Self::Disk(slots, key) => {
                let bytes = slots.read::<64>(|bytes| bytes[..32] == body_tag(key, &bytes[32..]))?;
                bytes[32..].try_into().ok()
            }
        }
    }

    pub(super) fn remember(self, digest: [u8; 32], cancel: &impl Fn() -> bool) {
        match self {
            Self::Memory(key) => LAST_SMALL.set(Some(VerifiedBody { key, digest })),
            Self::Disk(slots, key) => {
                let path = slots.destination();
                if prepare_store(path).is_some() && !cancel() {
                    let mut record = [0u8; 64];
                    record[..32].copy_from_slice(&body_tag(&key, &digest));
                    record[32..].copy_from_slice(&digest);
                    let _ = crate::fs_atomic::write_disposable_bytes_atomic(path, &record);
                }
            }
        }
    }
}

pub(super) fn local_spelling(line: &str) -> std::borrow::Cow<'_, str> {
    let other = if cfg!(windows) { '/' } else { '\\' };
    if line.contains(other) {
        std::borrow::Cow::Owned(line.replace(other, std::path::MAIN_SEPARATOR_STR))
    } else {
        std::borrow::Cow::Borrowed(line)
    }
}

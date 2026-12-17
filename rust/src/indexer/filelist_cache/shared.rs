//! Portable FWPAIR01 directory and path frames, with the two optional
//! heatmap sections in FWMAPS01. Only a committed writer publishes these.
use super::*;
use crate::fs_atomic::{write_bytes_atomic_with_metadata_observed, AtomicWriteMetadata};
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
        (payload <= MAX_ASCII + MAX_JAPANESE && payload as u64 + 12 == len).then_some(file)
    } else {
        // A matching name or a text file starting with the magic is not enough.
        let mut start = [0; 76];
        file.read_exact(&mut start).ok()?;
        let header = u32::from_le_bytes(start[..4].try_into().ok()?) as usize + 32;
        let frames = u32::from_le_bytes(start[72..].try_into().ok()?) as usize;
        ((8 + 4 + 4 + 64 + SECTION_HEADER + 5 + 32..=MAX_DIRECTORY).contains(&header)
            && frames <= MAX_PATHS
            && (header + frames) as u64 == len)
            .then_some(file)
    }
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

pub(super) fn key(list: &Path) -> Option<[u8; 32]> {
    Some(Sha256::digest(list.file_name()?.as_encoded_bytes()).into())
}

pub(super) fn save(
    list: &Path,
    parent: &FileSystemObjectIdentity,
    before: version::Observation,
    text: &[u8],
    bytes: &mut [u8],
    cancel: &impl Fn() -> bool,
) -> Option<()> {
    let root = list.parent()?;
    let current = || {
        !cancel()
            && filelist_directory_identity(root).as_ref().ok() == Some(parent)
            && version::open(list, text.len()).is_some_and(|(_, now)| now == before)
    };
    if !current() {
        return None;
    }
    let cache = root.join(CACHE);
    let maps = root.join(HEATMAP);
    let prev_cache = existing(&cache, PATHS)?;
    let prev_maps = existing(&maps, MAPS)?;
    let put =
        |path: &Path, magic: &[u8; 8], previous: Option<FileMetadataFingerprint>, data: &[u8]| {
            if !current() {
                return None;
            }
            write_bytes_atomic_with_metadata_observed(
                path,
                data,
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
    // Reuse the sealed image in place after private publication. The last
    // twelve frame bytes are borrowed temporarily to prefix the map file.
    let field = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    let head = field(8);
    let cut = head + 32 + field(80);
    bytes[..8].copy_from_slice(PATHS);
    bytes[16..48].copy_from_slice(&key(list)?);
    bytes[48..80].copy_from_slice(&checksum(text, cancel)?);
    let tag = checksum(&bytes[..head], cancel)?;
    bytes[head..head + 32].copy_from_slice(&tag);
    let last: [u8; 12] = bytes[cut - 12..cut].try_into().ok()?;
    let map_len = (bytes.len() - cut) as u32;
    bytes[cut - 12..cut - 4].copy_from_slice(MAPS);
    bytes[cut - 4..cut].copy_from_slice(&map_len.to_le_bytes());
    put(&maps, MAPS, prev_maps, &bytes[cut - 12..])?;
    bytes[cut - 12..cut].copy_from_slice(&last);
    put(&cache, PATHS, prev_cache, &bytes[..cut])
}

// A peer has a different path, device ID and possibly a different change
// indicator. Bind *its* observation to the verified portable directory hash.
pub(super) fn proof(list: &Path, generation: [u8; 32], tag: &[u8]) -> Option<(PathBuf, [u8; 32])> {
    let (path, key) = slot(list)?;
    let mut hash = Sha256::new();
    hash.update(b"FWPAIR01");
    hash.update(key);
    hash.update(generation);
    hash.update(tag);
    Some((path.with_extension("verified"), hash.finalize().into()))
}

pub(super) fn trusted(path: &Path, expected: &[u8; 32]) -> bool {
    private(path.parent().unwrap())
        && regular(path).is_some_and(|mut file| {
            let mut bytes = [0; 32];
            file.read_exact(&mut bytes).is_ok() && bytes == *expected
        })
}

pub(super) fn local_spelling(line: &str) -> std::borrow::Cow<'_, str> {
    let other = if cfg!(windows) { '/' } else { '\\' };
    if line.contains(other) {
        std::borrow::Cow::Owned(line.replace(other, std::path::MAIN_SEPARATOR_STR))
    } else {
        std::borrow::Cow::Borrowed(line)
    }
}

//! File identity + a change indicator, sampled on a readable handle.
//! Identity can reject a race but never establish content equality.
use sha2::{Digest, Sha256};
#[cfg(not(windows))]
use std::fs::Metadata;
use std::{fs::File, path::Path, time::UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Observation {
    Generation([u8; 32]),
    Identity([u8; 32]),
}

pub(super) fn observe(path: &Path, len: usize) -> Option<[u8; 32]> {
    match open(path, len)?.1 {
        Observation::Generation(stamp) => Some(stamp),
        Observation::Identity(_) => None,
    }
}

pub(super) fn open(path: &Path, len: usize) -> Option<(File, Observation)> {
    let mut options = File::options();
    options.read(true);
    // Do not observe a coalesced USN while another writer has the file open.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1 | 4);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NONBLOCK | libc::O_NOFOLLOW,
    );
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() != len as u64 {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(meta.len().to_le_bytes());
    hash.update(
        meta.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .to_le_bytes(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.ino() == 0 {
            return None;
        }
        hash.update(meta.dev().to_le_bytes());
        hash.update(meta.ino().to_le_bytes());
    }
    #[cfg(windows)]
    let id = {
        let (volume, id) = crate::ui_model::windows_file_identity(&file)?;
        if id == 0 {
            return None;
        }
        hash.update(volume.to_le_bytes());
        hash.update(id.to_le_bytes());
        id
    };
    #[cfg(not(any(unix, windows)))]
    return None;

    // Some platform probes can fail after appending data to the hasher.
    let identity = Observation::Identity(hash.clone().finalize().into());
    #[cfg(test)]
    if super::NO_VERSION.get() {
        return Some((file, identity));
    }
    #[cfg(windows)]
    let generation = platform(&file, id, &mut hash);
    #[cfg(not(windows))]
    let generation = platform(&file, &meta, &mut hash);
    let observation = match generation {
        Some(()) => Observation::Generation(hash.finalize().into()),
        None => identity,
    };
    Some((file, observation))
}

#[cfg(target_os = "macos")]
fn platform(file: &File, meta: &Metadata, hash: &mut Sha256) -> Option<()> {
    use std::os::fd::AsRawFd;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_GEN_COUNT,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // getattrlist(2): length, five returned attribute masks, u32 generation.
    let mut response = [0u32; 7];
    // SAFETY: live descriptor and aligned, writable buffers of the supplied sizes.
    let result = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            std::ptr::from_mut(&mut attrs).cast(),
            response.as_mut_ptr().cast(),
            size_of_val(&response),
            libc::FSOPT_ATTR_CMN_EXTENDED,
        )
    };
    if result != 0
        || response[0] as usize != size_of_val(&response)
        || response[1] & libc::ATTR_CMN_GEN_COUNT == 0
        || response[6] == 0
    {
        return None;
    }
    hash.update(
        meta.created()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .to_le_bytes(),
    );
    hash.update(response[6].to_le_bytes());
    Some(())
}

#[cfg(target_os = "linux")]
fn platform(file: &File, meta: &Metadata, hash: &mut Sha256) -> Option<()> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let mut fs = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the kernel initializes fs on success.
    let fs = unsafe {
        if libc::fstatfs(file.as_raw_fd(), fs.as_mut_ptr()) != 0 {
            return None;
        }
        fs.assume_init()
    };
    // Avoid coarse timestamp filesystems and the current timestamp tick:
    // another same-size edit could otherwise retain even ctime.
    if !matches!(
        fs.f_type,
        libc::EXT4_SUPER_MAGIC
            | libc::XFS_SUPER_MAGIC
            | libc::BTRFS_SUPER_MAGIC
            | libc::TMPFS_MAGIC
            | libc::OVERLAYFS_SUPER_MAGIC
    ) || meta.ctime_nsec() == 0
        || current_tick(meta)?
    {
        return None;
    }
    hash.update(meta.ctime().to_le_bytes());
    hash.update(meta.ctime_nsec().to_le_bytes());
    Some(())
}

#[cfg(windows)]
fn platform(file: &File, id: u64, hash: &mut Sha256) -> Option<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            handle: *mut c_void,
            code: u32,
            input: *mut c_void,
            in_size: u32,
            output: *mut c_void,
            out_size: u32,
            returned: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
    }
    const FSCTL_READ_FILE_USN_DATA: u32 = 0x900eb;
    let mut data = [0u8; 1024];
    let mut len = 0;
    // SAFETY: synchronous call on a live handle, no input, bounded output.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_READ_FILE_USN_DATA,
            null_mut(),
            0,
            data.as_mut_ptr().cast(),
            data.len() as u32,
            &mut len,
            null_mut(),
        )
    };
    // USN_RECORD_V2: length, major/minor, file ID, parent ID, last USN.
    if ok == 0
        || len < 60
        || len as usize > data.len()
        || u32::from_le_bytes(data[..4].try_into().ok()?) != len
        || data[4..6] != 2u16.to_le_bytes()
        || data[8..16] != id.to_le_bytes()
        || i64::from_le_bytes(data[24..32].try_into().ok()?) <= 0
    {
        return None;
    }
    hash.update(&data[24..32]);
    Some(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn platform(_: &File, _: &Metadata, _: &mut Sha256) -> Option<()> {
    None
}

#[cfg(target_os = "linux")]
fn current_tick(meta: &Metadata) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let mut now = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes now on success.
    let now = unsafe {
        if libc::clock_gettime(libc::CLOCK_REALTIME_COARSE, now.as_mut_ptr()) != 0 {
            return None;
        }
        now.assume_init()
    };
    Some((meta.ctime(), meta.ctime_nsec()) >= (now.tv_sec, now.tv_nsec))
}

// After replacement a Linux version can be temporarily ineligible. Wait
// only for that clock tick, then require all normal checks on a new handle.
#[cfg(target_os = "linux")]
pub(super) fn wait_after_replace(path: &Path, cancel: &impl Fn() -> bool) {
    use std::time::{Duration, Instant};
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    let start = Instant::now();
    while !cancel()
        && start.elapsed() < Duration::from_millis(20)
        && current_tick(&meta) == Some(true)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
}

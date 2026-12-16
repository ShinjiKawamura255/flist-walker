//! Only a positively identified local volume gets the shorter interval.
//! All probes run on an indexing or FileList worker.
use std::path::Path;

pub(super) fn hours(root: &Path) -> u64 {
    default_for(local(root))
}

fn default_for(local: Option<bool>) -> u64 {
    if local == Some(true) {
        1
    } else {
        24
    }
}

#[cfg(target_os = "macos")]
fn local(root: &Path) -> Option<bool> {
    use std::os::fd::AsRawFd;
    let handle = std::fs::File::open(root).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes info on success and handle remains open.
    unsafe {
        if libc::fstatfs(handle.as_raw_fd(), info.as_mut_ptr()) != 0 {
            return None;
        }
        Some(info.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0)
    }
}

#[cfg(target_os = "linux")]
fn local(root: &Path) -> Option<bool> {
    use std::os::fd::AsRawFd;
    let handle = std::fs::File::open(root).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fstatfs initializes info on success and handle remains open.
    let kind = unsafe {
        if libc::fstatfs(handle.as_raw_fd(), info.as_mut_ptr()) != 0 {
            return None;
        }
        info.assume_init().f_type
    };
    match kind {
        libc::EXT4_SUPER_MAGIC
        | libc::XFS_SUPER_MAGIC
        | libc::BTRFS_SUPER_MAGIC
        | libc::TMPFS_MAGIC
        | libc::MSDOS_SUPER_MAGIC
        | libc::F2FS_SUPER_MAGIC
        | libc::OVERLAYFS_SUPER_MAGIC => Some(true),
        libc::NFS_SUPER_MAGIC | libc::SMB_SUPER_MAGIC => Some(false),
        _ => None,
    }
}

#[cfg(windows)]
fn local(root: &Path) -> Option<bool> {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Component, Prefix},
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn GetVolumePathNameW(path: *const u16, volume: *mut u16, len: u32) -> i32;
        fn GetDriveTypeW(path: *const u16) -> u32;
    }
    let root = root.canonicalize().ok()?;
    if let Some(Component::Prefix(p)) = root.components().next() {
        if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)) {
            return Some(false);
        }
    }
    let path: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut volume = vec![0u16; 32768];
    // SAFETY: path is terminated and volume is writable for the supplied count.
    unsafe {
        if GetVolumePathNameW(path.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) == 0 {
            return None;
        }
        match GetDriveTypeW(volume.as_ptr()) {
            2 | 3 | 5 | 6 => Some(true), // removable, fixed, optical, RAM
            4 => Some(false),            // mapped network drive
            _ => None,
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn local(_: &Path) -> Option<bool> {
    None
}

#[test]
fn tc_239_only_known_local_storage_gets_one_hour() {
    assert_eq!(default_for(Some(true)), 1);
    assert_eq!(default_for(Some(false)), 24);
    assert_eq!(default_for(None), 24);
}

//! Windows display attributes only. Validate and update the same open object.
//! A share can allow updates but deny attribute changes.
use super::{inspection, CHECK};
use std::{
    ffi::c_void,
    fs::File,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};

pub(super) const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const HIDDEN: u32 = 0x02;
const NORMAL: u32 = 0x80;
const REPARSE_POINT: u32 = 0x400;

#[repr(C)]
struct FileBasicInfo {
    times: [i64; 4],
    attributes: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn SetFileInformationByHandle(
        file: *mut c_void,
        class: i32,
        data: *const FileBasicInfo,
        len: u32,
    ) -> i32;
}

fn mark(file: &File, expected_len: u32) {
    let handle = file.as_raw_handle();
    let Ok(info) = super::super::windows_handle_info(handle) else {
        return;
    };
    if info.file_attributes & (HIDDEN | REPARSE_POINT) != 0
        || info.number_of_links != 1
        || info.file_size_high != 0
        || info.file_size_low != expected_len
    {
        return;
    }
    let data = FileBasicInfo {
        times: [0; 4], // Leave all timestamps alone, including the shared check time.
        attributes: (info.file_attributes & !NORMAL) | HIDDEN,
    };
    // SAFETY: FileBasicInfo (0) uses the C-layout buffer synchronously on a live handle.
    if unsafe { SetFileInformationByHandle(handle, 0, &data, size_of::<FileBasicInfo>() as u32) }
        == 0
    {
        tracing::debug!(error = %io::Error::last_os_error(), "Could not hide FileList marker");
    }
}

pub(super) fn empty_marker(file: &File) {
    mark(file, 0);
}

fn open(path: &Path) -> io::Result<File> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    File::options()
        .access_mode(GENERIC_READ | FILE_WRITE_ATTRIBUTES)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
}

pub(super) fn existing_check(root: &Path) {
    use std::os::windows::fs::MetadataExt;
    let path = root.join(CHECK);
    let Ok(meta) = path.symlink_metadata() else {
        return;
    };
    if !meta.is_file() || meta.file_attributes() & (HIDDEN | REPARSE_POINT) != 0 {
        return;
    }
    let Ok(mut file) = open(&path) else { return };
    if inspection::read_check_record(&mut file, "").is_ok() {
        mark(&file, 72);
    }
}

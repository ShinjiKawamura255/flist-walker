use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use encoding_rs::{DecoderResult, EUC_JP, SHIFT_JIS, WINDOWS_1252};
use sha2::{Digest, Sha256};

use super::preview_time::format_local_system_time;
use super::{
    format_file_size, metadata_attributes, normalize_path_for_display, should_skip_preview,
};
use super::{SyntaxHighlight, SyntaxLanguage, SyntaxSpan};

const INITIAL_LINE_LIMIT: usize = 100;
const INITIAL_BYTE_LIMIT: usize = 64 * 1024;
const MORE_LINE_LIMIT: usize = 500;
const MORE_BYTE_LIMIT: usize = 256 * 1024;
const TOTAL_LINE_LIMIT: usize = 5_000;
const TOTAL_BYTE_LIMIT: usize = 1024 * 1024;
const DECODED_BYTE_LIMIT: usize = 4 * 1024 * 1024;
const READ_BLOCK: usize = 4 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewPageError {
    Empty,
    Binary,
    DecodeFailed,
    PermissionDenied,
    NotFound,
    OnDemandSkipped,
    ReadFailed,
    Changed,
    LimitReached,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewPageState {
    More,
    Eof,
    LimitReached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewEncoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    ShiftJis,
    EucJp,
    Windows1252,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewHeader {
    pub path: PathBuf,
    pub size: Option<u64>,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    created_display: Option<String>,
    modified_display: Option<String>,
    pub is_symlink: bool,
    pub target: Option<String>,
    pub attributes: Vec<&'static str>,
}

impl PreviewHeader {
    fn from_metadata(path: &Path, metadata: Option<&Metadata>, link: Option<&Metadata>) -> Self {
        let is_symlink = link.is_some_and(|meta| meta.file_type().is_symlink());
        let created = metadata.and_then(|meta| meta.created().ok());
        let modified = metadata.and_then(|meta| meta.modified().ok());
        Self {
            path: path.to_path_buf(),
            size: metadata.filter(|meta| meta.is_file()).map(Metadata::len),
            created,
            modified,
            created_display: created.and_then(format_local_system_time),
            modified_display: modified.and_then(format_local_system_time),
            is_symlink,
            target: is_symlink.then(|| {
                std::fs::read_link(path)
                    .map(|target| normalize_path_for_display(&target))
                    .unwrap_or_else(|_| "<unavailable>".to_string())
            }),
            attributes: link
                .or(metadata)
                .map(metadata_attributes)
                .unwrap_or_default(),
        }
    }

    /// Worker-only fallback: query metadata without opening or reading the body,
    /// including on-demand placeholders. Link metadata never substitutes for target metadata.
    pub(crate) fn read(path: &Path, canceled: &dyn Fn() -> bool) -> Option<Self> {
        if canceled() {
            return None;
        }
        let link = std::fs::symlink_metadata(path).ok();
        if canceled() {
            return None;
        }
        let target_metadata = if link
            .as_ref()
            .is_some_and(|meta| meta.file_type().is_symlink())
        {
            std::fs::metadata(path).ok()
        } else {
            None
        };
        if canceled() {
            return None;
        }
        let metadata = if link
            .as_ref()
            .is_some_and(|meta| meta.file_type().is_symlink())
        {
            target_metadata.as_ref()
        } else {
            link.as_ref()
        };
        let header = Self::from_metadata(path, metadata, link.as_ref());
        (!canceled()).then_some(header)
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let prefix = if self.is_symlink { "Target " } else { "" };
        let unavailable = || "<unavailable>".to_string();
        let mut lines = vec![
            format!("File: {}", normalize_path_for_display(&self.path)),
            format!(
                "{prefix}Size: {}",
                self.size.map(format_file_size).unwrap_or_else(unavailable)
            ),
            format!(
                "{prefix}Created: {}",
                self.created_display.as_deref().unwrap_or("<unavailable>")
            ),
            format!(
                "{prefix}Updated: {}",
                self.modified_display.as_deref().unwrap_or("<unavailable>")
            ),
        ];
        if !self.attributes.is_empty() {
            lines.push(format!("Attributes: {}", self.attributes.join(", ")));
        }
        if let Some(target) = &self.target {
            lines.push(format!("Target: {target}"));
        }
        lines
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileIdentity {
    size: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    volume: Option<u32>,
    #[cfg(windows)]
    file_index: Option<u64>,
}

impl FileIdentity {
    fn from_file(file: &File, metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        let windows_identity = windows_file_identity(file);
        #[cfg(not(windows))]
        let _ = file;
        Self {
            size: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(windows)]
            volume: windows_identity.map(|(volume, _)| volume),
            #[cfg(windows)]
            file_index: windows_identity.map(|(_, file_index)| file_index),
        }
    }
}

#[cfg(windows)]
pub(crate) fn windows_file_identity(file: &File) -> Option<(u32, u64)> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation: FileTime,
        access: FileTime,
        write: FileTime,
        volume: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            handle: *mut c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::uninit();
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some((
        info.volume,
        (u64::from(info.index_high) << 32) | u64::from(info.index_low),
    ))
}

#[derive(Clone, Debug)]
struct PageCursor {
    identity: FileIdentity,
    encoding: PreviewEncoding,
    read_offset: u64,
    prefix: Sha256,
    verified_len: usize,
    pending_raw: Vec<u8>,
    pending_index: usize,
    line_open: bool,
}

#[derive(Clone, Debug)]
pub struct PagedTextPreview {
    pub header: PreviewHeader,
    body: String,
    lines: Vec<Range<u32>>,
    cursor: PageCursor,
    state: PreviewPageState,
    syntax: Option<SyntaxHighlight>,
}

impl PagedTextPreview {
    pub fn initial(path: &Path, canceled: &dyn Fn() -> bool) -> Result<Self, PreviewPageError> {
        Self::head_with_policy(path, INITIAL_LINE_LIMIT, true, canceled)
    }

    pub fn tui_head(path: &Path, canceled: &dyn Fn() -> bool) -> Result<Self, PreviewPageError> {
        Self::head_with_policy(path, 20, false, canceled)
    }

    fn head_with_policy(
        path: &Path,
        max_lines: usize,
        with_syntax: bool,
        canceled: &dyn Fn() -> bool,
    ) -> Result<Self, PreviewPageError> {
        if canceled() {
            return Err(PreviewPageError::Canceled);
        }
        if should_skip_preview(path, false) {
            return Err(PreviewPageError::OnDemandSkipped);
        }
        // An unresolved link can point at a FIFO/device. Never open a known
        // non-regular target for body preview: open itself may block indefinitely.
        let path_metadata = std::fs::metadata(path).map_err(classify_io_error)?;
        if canceled() {
            return Err(PreviewPageError::Canceled);
        }
        if !path_metadata.is_file() {
            return Err(PreviewPageError::ReadFailed);
        }
        let (mut file, metadata) = open_preview_file(path)?;
        if metadata.len() == 0 {
            return Err(PreviewPageError::Empty);
        }
        let identity = FileIdentity::from_file(&file, &metadata);
        let symlink_metadata = std::fs::symlink_metadata(path).ok();
        if canceled() {
            return Err(PreviewPageError::Canceled);
        }
        let header = PreviewHeader::from_metadata(path, Some(&metadata), symlink_metadata.as_ref());
        let sample_cap = metadata.len().min(INITIAL_BYTE_LIMIT as u64) as usize;
        let mut sample = vec![0u8; metadata.len().min((sample_cap + 3) as u64) as usize];
        file.read_exact(&mut sample).map_err(classify_io_error)?;
        let (sample_window, mut lookahead) = sample.split_at(sample_cap);
        let sample_boundary = sample_window
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'\n')
            .nth(max_lines.saturating_sub(1))
            .map_or(sample_cap, |(index, _)| index + 1);
        let (mut encoding, bom_len) =
            detect_encoding(&sample_window[..sample_boundary], &mut lookahead)?;
        let ascii_head = encoding == PreviewEncoding::Utf8
            && sample_window[..sample_boundary].iter().all(u8::is_ascii);
        // Early EUC-JP lines may also be legal Shift-JIS. Use the remaining
        // bounded sample to disambiguate before committing a legacy decoder.
        // A valid UTF-8 prefix with non-ASCII text and an unfinished final
        // scalar is evidence of a truncated write, even if all bytes also
        // decode as Shift-JIS. Keep UTF-8 and fail only the affected page.
        let truncated_utf8 = ascii_head
            && sample_boundary < sample_cap
            && metadata.len() == sample_cap as u64
            && std::str::from_utf8(&sample_window[sample_boundary..]).is_err_and(|e| {
                e.error_len().is_none()
                    && !sample_window[sample_boundary..sample_boundary + e.valid_up_to()].is_ascii()
            });
        if (ascii_head || encoding == PreviewEncoding::ShiftJis)
            && sample_boundary < sample_cap
            && !truncated_utf8
        {
            // ASCII is shared by UTF-8 and the legacy codecs. A bounded probe may
            // identify text on the next page without accepting late NULs or
            // treating an isolated invalid byte as Windows-1252.
            if let Ok((candidate, _)) = detect_encoding(sample_window, &mut lookahead) {
                if matches!(
                    candidate,
                    PreviewEncoding::ShiftJis | PreviewEncoding::EucJp
                ) || (ascii_head
                    && candidate == PreviewEncoding::Windows1252
                    && starts_with_latin_word(&sample_window[sample_boundary..]))
                {
                    encoding = candidate;
                }
            }
        }
        let mut document = Self {
            header,
            body: String::new(),
            lines: Vec::new(),
            cursor: PageCursor {
                identity,
                encoding,
                read_offset: bom_len as u64,
                prefix: Sha256::new_with_prefix(&sample),
                verified_len: sample.len(),
                pending_raw: Vec::new(),
                pending_index: 0,
                line_open: false,
            },
            state: PreviewPageState::More,
            syntax: with_syntax
                .then(|| SyntaxLanguage::for_path(path))
                .flatten()
                .map(SyntaxHighlight::new),
        };
        // Decode the same bytes we sampled and hashed. Lookahead belongs to
        // encoding detection only; the next page verifies it before continuing.
        let mut body = &sample_window[bom_len..];
        document.read_page(&mut body, max_lines, INITIAL_BYTE_LIMIT - bom_len, canceled)?;
        document.verify_identity(path, &file)?;
        document.update_syntax(canceled);
        Ok(document)
    }

    /// Worker-only validation. Keep loaded pages when identity and displayed metadata agree.
    pub(crate) fn unchanged(&self, path: &Path, canceled: &dyn Fn() -> bool) -> bool {
        if canceled() || path != self.header.path || should_skip_preview(path, false) {
            return false;
        }
        if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) || canceled() {
            return false;
        }
        let Ok((mut file, metadata)) = open_preview_file(path) else {
            return false;
        };
        FileIdentity::from_file(&file, &metadata) == self.cursor.identity
            && PreviewHeader::read(path, canceled).as_ref() == Some(&self.header)
            && self.verify_prefix(&mut file, canceled).is_ok()
            && self.verify_identity(path, &file).is_ok()
            && !canceled()
    }

    pub fn read_more(
        &self,
        path: &Path,
        canceled: &dyn Fn() -> bool,
    ) -> Result<Self, PreviewPageError> {
        if self.state != PreviewPageState::More {
            return Err(PreviewPageError::LimitReached);
        }
        if path != self.header.path || should_skip_preview(path, false) {
            return Err(PreviewPageError::OnDemandSkipped);
        }
        if canceled() {
            return Err(PreviewPageError::Canceled);
        }
        let (mut file, metadata) = reopen_preview_file(path)?;
        let identity = FileIdentity::from_file(&file, &metadata);
        if identity != self.cursor.identity {
            return Err(PreviewPageError::Changed);
        }
        self.verify_prefix(&mut file, canceled)?;
        let mut next = self.clone();
        next.read_page(&mut file, MORE_LINE_LIMIT, MORE_BYTE_LIMIT, canceled)?;
        next.verify_identity(path, &file)?;
        next.update_syntax(canceled);
        Ok(next)
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn line(&self, index: usize) -> Option<&str> {
        let range = self.lines.get(index)?;
        self.body.get(range.start as usize..range.end as usize)
    }

    pub fn state(&self) -> PreviewPageState {
        self.state
    }

    pub fn encoding(&self) -> PreviewEncoding {
        self.cursor.encoding
    }

    pub fn raw_bytes_read(&self) -> u64 {
        self.cursor.read_offset
    }

    #[cfg(test)]
    pub(crate) fn reserve_body_capacity_for_test(&mut self, minimum: usize) {
        if self.body.capacity() < minimum {
            self.body
                .reserve_exact(minimum.saturating_sub(self.body.len()));
        }
    }

    pub fn capacity_bytes(&self) -> usize {
        self.body
            .capacity()
            .saturating_add(self.lines.capacity() * std::mem::size_of::<Range<u32>>())
            .saturating_add(self.cursor.pending_raw.capacity())
            .saturating_add(
                self.syntax
                    .as_ref()
                    .map_or(0, SyntaxHighlight::capacity_bytes),
            )
            .saturating_add(self.header.path.as_os_str().len())
            .saturating_add(self.header.target.as_ref().map_or(0, String::capacity))
            .saturating_add(
                self.header
                    .created_display
                    .as_ref()
                    .map_or(0, String::capacity),
            )
            .saturating_add(
                self.header
                    .modified_display
                    .as_ref()
                    .map_or(0, String::capacity),
            )
            .saturating_add(self.header.attributes.capacity() * std::mem::size_of::<&'static str>())
            .saturating_add(std::mem::size_of::<Self>())
    }

    pub fn syntax(&self) -> Option<&SyntaxHighlight> {
        self.syntax.as_ref()
    }

    pub fn syntax_spans(&self) -> &[SyntaxSpan] {
        self.syntax.as_ref().map_or(&[], SyntaxHighlight::spans)
    }

    pub fn line_range(&self, index: usize) -> Option<Range<u32>> {
        self.lines.get(index).cloned()
    }

    fn update_syntax(&mut self, canceled: &dyn Fn() -> bool) {
        if let Some(syntax) = &mut self.syntax {
            if self.state == PreviewPageState::More {
                // A following LF can still replace the trailing CR in append_char.
                syntax.append(self.body.strip_suffix('\r').unwrap_or(&self.body), canceled);
            } else {
                syntax.append(&self.body, canceled);
                syntax.finish(&self.body);
            }
        }
    }

    // Re-read exactly the bytes fetched by previous pages (including
    // lookahead). This positions the new handle at read_offset, at most 1 MiB.
    fn verify_prefix(
        &self,
        file: &mut File,
        canceled: &dyn Fn() -> bool,
    ) -> Result<(), PreviewPageError> {
        let mut remaining = self.cursor.verified_len;
        let mut hash = Sha256::new();
        let mut buffer = [0; READ_BLOCK];
        while remaining > 0 {
            if canceled() {
                return Err(PreviewPageError::Canceled);
            }
            let n = remaining.min(READ_BLOCK);
            file.read_exact(&mut buffer[..n])
                .map_err(classify_io_error)?;
            hash.update(&buffer[..n]);
            remaining -= n;
        }
        if hash.finalize() != self.cursor.prefix.clone().finalize() {
            return Err(PreviewPageError::Changed);
        }
        if self.cursor.read_offset < self.cursor.verified_len as u64 {
            file.seek(SeekFrom::Start(self.cursor.read_offset))
                .map_err(classify_io_error)?;
        }
        Ok(())
    }

    fn verify_identity(&self, path: &Path, file: &File) -> Result<(), PreviewPageError> {
        let handle = FileIdentity::from_file(file, &file.metadata().map_err(classify_io_error)?);
        let (current_file, metadata) = reopen_preview_file(path)?;
        let current = FileIdentity::from_file(&current_file, &metadata);
        if handle != self.cursor.identity || current != self.cursor.identity {
            return Err(PreviewPageError::Changed);
        }
        Ok(())
    }

    fn read_page(
        &mut self,
        reader: &mut impl Read,
        max_new_lines: usize,
        max_new_bytes: usize,
        canceled: &dyn Fn() -> bool,
    ) -> Result<(), PreviewPageError> {
        // Bytes prefetched past the preceding line limit are part of
        // this page, even though they no longer require a read.
        let mut page_read = self.cursor.pending_raw.len() - self.cursor.pending_index;
        let mut added_lines = 0usize;
        let mut decoded_count = 0usize;
        let mut suspicious_count = 0usize;
        loop {
            if canceled() {
                return Err(PreviewPageError::Canceled);
            }
            if self.lines.len() >= TOTAL_LINE_LIMIT && !self.cursor.line_open {
                self.state = if self.has_unread_data() {
                    PreviewPageState::LimitReached
                } else {
                    PreviewPageState::Eof
                };
                break;
            }
            let scalar = self.next_scalar(reader, &mut page_read, max_new_bytes)?;
            let ch = match scalar {
                NextScalar::Char(ch) => ch,
                NextScalar::Eof => {
                    self.state = PreviewPageState::Eof;
                    break;
                }
                NextScalar::PageBudget => {
                    self.state = PreviewPageState::More;
                    break;
                }
                NextScalar::TotalBudget => {
                    self.state = PreviewPageState::LimitReached;
                    break;
                }
            };
            if ch == '\0' {
                return Err(PreviewPageError::Binary);
            }
            decoded_count += 1;
            if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
                suspicious_count += 1;
            }
            if self.body.len().saturating_add(ch.len_utf8()) > DECODED_BYTE_LIMIT {
                self.state = PreviewPageState::LimitReached;
                break;
            }
            let was_open = self.cursor.line_open;
            self.append_char(ch)?;
            if !was_open {
                added_lines += 1;
            }
            if ch == '\n' && added_lines >= max_new_lines {
                self.state = if self.has_unread_data() {
                    PreviewPageState::More
                } else {
                    PreviewPageState::Eof
                };
                break;
            }
        }
        if decoded_count > 0 && suspicious_count.saturating_mul(20) > decoded_count {
            return Err(PreviewPageError::Binary);
        }
        if self.state == PreviewPageState::More && !self.has_unread_data() {
            self.state = PreviewPageState::Eof;
        }
        Ok(())
    }

    fn append_char(&mut self, ch: char) -> Result<(), PreviewPageError> {
        if !self.cursor.line_open {
            let position =
                u32::try_from(self.body.len()).map_err(|_| PreviewPageError::LimitReached)?;
            self.lines.push(position..position);
            self.cursor.line_open = true;
        }
        if ch == '\n' {
            if self.body.ends_with('\r') {
                self.body.pop();
                if let Some(line) = self.lines.last_mut() {
                    line.end -= 1;
                }
            }
            self.body.push('\n');
            self.cursor.line_open = false;
        } else {
            self.body.push(ch);
            if let Some(line) = self.lines.last_mut() {
                line.end =
                    u32::try_from(self.body.len()).map_err(|_| PreviewPageError::LimitReached)?;
            }
        }
        Ok(())
    }

    fn has_unread_data(&self) -> bool {
        self.cursor.pending_index < self.cursor.pending_raw.len()
            || self.cursor.read_offset < self.cursor.identity.size
    }

    fn next_scalar(
        &mut self,
        reader: &mut impl Read,
        page_read: &mut usize,
        page_limit: usize,
    ) -> Result<NextScalar, PreviewPageError> {
        let first = match self.ensure_raw(reader, 1, page_read, page_limit)? {
            RawAvailability::Available => self.cursor.pending_raw[self.cursor.pending_index],
            RawAvailability::Eof => return Ok(NextScalar::Eof),
            RawAvailability::PageBudget => return Ok(NextScalar::PageBudget),
            RawAvailability::TotalBudget => return Ok(NextScalar::TotalBudget),
        };
        let mut width = scalar_width(self.cursor.encoding, first)?;
        match self.ensure_raw(reader, width, page_read, page_limit)? {
            RawAvailability::Available => {}
            RawAvailability::Eof => return Err(PreviewPageError::DecodeFailed),
            RawAvailability::PageBudget => return Ok(NextScalar::PageBudget),
            RawAvailability::TotalBudget => return Ok(NextScalar::TotalBudget),
        }
        if matches!(
            self.cursor.encoding,
            PreviewEncoding::Utf16Le | PreviewEncoding::Utf16Be
        ) {
            let start = self.cursor.pending_index;
            let pair = [
                self.cursor.pending_raw[start],
                self.cursor.pending_raw[start + 1],
            ];
            let unit = if self.cursor.encoding == PreviewEncoding::Utf16Le {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            };
            if (0xD800..=0xDBFF).contains(&unit) {
                width = 4;
                match self.ensure_raw(reader, width, page_read, page_limit)? {
                    RawAvailability::Available => {}
                    RawAvailability::Eof => return Err(PreviewPageError::DecodeFailed),
                    RawAvailability::PageBudget => return Ok(NextScalar::PageBudget),
                    RawAvailability::TotalBudget => return Ok(NextScalar::TotalBudget),
                }
            }
        }
        let start = self.cursor.pending_index;
        let bytes = &self.cursor.pending_raw[start..start + width];
        let ch = decode_scalar(self.cursor.encoding, bytes)?;
        self.cursor.pending_index += width;
        Ok(NextScalar::Char(ch))
    }

    fn ensure_raw(
        &mut self,
        reader: &mut impl Read,
        needed: usize,
        page_read: &mut usize,
        page_limit: usize,
    ) -> Result<RawAvailability, PreviewPageError> {
        while self.cursor.pending_raw.len() - self.cursor.pending_index < needed {
            if self.cursor.read_offset >= self.cursor.identity.size {
                return Ok(RawAvailability::Eof);
            }
            if self.cursor.read_offset >= TOTAL_BYTE_LIMIT as u64 {
                return Ok(RawAvailability::TotalBudget);
            }
            if *page_read >= page_limit {
                return Ok(RawAvailability::PageBudget);
            }
            if self.cursor.pending_index > 0 {
                self.cursor.pending_raw.drain(..self.cursor.pending_index);
                self.cursor.pending_index = 0;
            }
            let available_total = TOTAL_BYTE_LIMIT - self.cursor.read_offset as usize;
            let amount = READ_BLOCK
                .min(page_limit - *page_read)
                .min(available_total)
                .min((self.cursor.identity.size - self.cursor.read_offset) as usize);
            let old_len = self.cursor.pending_raw.len();
            self.cursor.pending_raw.resize(old_len + amount, 0);
            let read = reader
                .read(&mut self.cursor.pending_raw[old_len..])
                .map_err(classify_io_error)?;
            self.cursor.pending_raw.truncate(old_len + read);
            if read == 0 {
                return Ok(RawAvailability::Eof);
            }
            // The decoder sample can extend beyond the first 100 lines.
            // Hash only bytes that were not already covered by the sample.
            self.cursor.read_offset += read as u64;
            let end = self.cursor.read_offset as usize;
            if end > self.cursor.verified_len {
                let newly_read = end - self.cursor.verified_len;
                self.cursor
                    .prefix
                    .update(&self.cursor.pending_raw[old_len + read - newly_read..]);
                self.cursor.verified_len = end;
            }
            *page_read += read;
        }
        Ok(RawAvailability::Available)
    }
}

enum NextScalar {
    Char(char),
    Eof,
    PageBudget,
    TotalBudget,
}

enum RawAvailability {
    Available,
    Eof,
    PageBudget,
    TotalBudget,
}

// Skip known special files before opening. The handle check below remains
// necessary for replacements between metadata and open.
fn reopen_preview_file(path: &Path) -> Result<(File, Metadata), PreviewPageError> {
    if !std::fs::metadata(path)
        .map_err(classify_io_error)?
        .is_file()
    {
        return Err(PreviewPageError::Changed);
    }
    open_preview_file(path)
}

fn open_preview_file(path: &Path) -> Result<(File, Metadata), PreviewPageError> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        // A FIFO may replace a regular file between any path check and open.
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(classify_io_error)?;
    let metadata = file.metadata().map_err(classify_io_error)?;
    if !metadata.is_file() {
        return Err(PreviewPageError::Changed);
    }
    Ok((file, metadata))
}

fn classify_io_error(error: std::io::Error) -> PreviewPageError {
    match error.kind() {
        std::io::ErrorKind::NotFound => PreviewPageError::NotFound,
        std::io::ErrorKind::PermissionDenied => PreviewPageError::PermissionDenied,
        _ => PreviewPageError::ReadFailed,
    }
}

// ASCII gives no indication of the encoding. Only accept a late Latin
// letter next to an ASCII letter when it is the first non-ASCII byte and
// breaks UTF-8 itself. A valid UTF-8 word followed by damage is not evidence.
fn starts_with_latin_word(sample: &[u8]) -> bool {
    let Err(error) = std::str::from_utf8(sample) else {
        return false;
    };
    let i = error.valid_up_to();
    sample[..i].is_ascii()
        && matches!(sample[i], 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0xff)
        && (sample[..i].last().is_some_and(u8::is_ascii_alphabetic)
            || sample.get(i + 1).is_some_and(u8::is_ascii_alphabetic))
}

fn detect_encoding(
    bytes: &[u8],
    lookahead: &mut impl Read,
) -> Result<(PreviewEncoding, usize), PreviewPageError> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok((PreviewEncoding::Utf8, 3));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Ok((PreviewEncoding::Utf16Le, 2));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Ok((PreviewEncoding::Utf16Be, 2));
    }
    if bytes.contains(&0) {
        return Err(PreviewPageError::Binary);
    }
    // EOF and complete lines must decode in full. Only a scalar cut by the
    // byte budget may use more input. Share that prefix across codec probes.
    let mut extra = [0u8; 3];
    let mut filled = 0;
    let mut completes = |encoding, partial: &[u8]| -> Result<bool, PreviewPageError> {
        if bytes.len() != INITIAL_BYTE_LIMIT || partial.is_empty() {
            return Ok(false);
        }
        if encoding == PreviewEncoding::EucJp
            && matches!(partial, [0x8f, second] if !(0xa1..=0xfe).contains(second))
        {
            return Ok(false);
        }
        let width = scalar_width(encoding, partial[0])?;
        if width <= partial.len() {
            return Ok(false);
        }
        let missing = width - partial.len();
        while filled < missing {
            let n = lookahead
                .read(&mut extra[filled..missing])
                .map_err(classify_io_error)?;
            if n == 0 {
                return Ok(false);
            }
            filled += n;
        }
        let mut scalar = [0u8; 4];
        scalar[..partial.len()].copy_from_slice(partial);
        scalar[partial.len()..width].copy_from_slice(&extra[..missing]);
        Ok(decode_scalar(encoding, &scalar[..width]).is_ok())
    };
    match std::str::from_utf8(bytes) {
        Ok(_) => return Ok((PreviewEncoding::Utf8, 0)),
        Err(error)
            if error.error_len().is_none()
                && completes(PreviewEncoding::Utf8, &bytes[error.valid_up_to()..])? =>
        {
            return Ok((PreviewEncoding::Utf8, 0));
        }
        Err(_) => {}
    }
    for (encoding, codec) in [
        (PreviewEncoding::ShiftJis, SHIFT_JIS),
        (PreviewEncoding::EucJp, EUC_JP),
        (PreviewEncoding::Windows1252, WINDOWS_1252),
    ] {
        let mut decoder = codec.new_decoder_without_bom_handling();
        let mut output = [0u8; 4096];
        let mut input = bytes;
        loop {
            let (result, read, _) =
                decoder.decode_to_utf8_without_replacement(input, &mut output, true);
            input = &input[read..];
            match result {
                DecoderResult::OutputFull => continue,
                DecoderResult::InputEmpty => return Ok((encoding, 0)),
                DecoderResult::Malformed(count, 0)
                    if input.is_empty()
                        && completes(encoding, &bytes[bytes.len() - usize::from(count)..])? =>
                {
                    return Ok((encoding, 0));
                }
                DecoderResult::Malformed(..) => break,
            }
        }
    }
    Err(PreviewPageError::DecodeFailed)
}

fn scalar_width(encoding: PreviewEncoding, first: u8) -> Result<usize, PreviewPageError> {
    let width = match encoding {
        PreviewEncoding::Utf8 => match first {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return Err(PreviewPageError::DecodeFailed),
        },
        PreviewEncoding::Utf16Le | PreviewEncoding::Utf16Be => 2,
        PreviewEncoding::ShiftJis => match first {
            0x81..=0x9F | 0xE0..=0xFC => 2,
            _ => 1,
        },
        PreviewEncoding::EucJp => match first {
            0x8F => 3,
            0x8E | 0xA1..=0xFE => 2,
            _ => 1,
        },
        PreviewEncoding::Windows1252 => 1,
    };
    Ok(width)
}

fn decode_scalar(encoding: PreviewEncoding, bytes: &[u8]) -> Result<char, PreviewPageError> {
    match encoding {
        PreviewEncoding::Utf8 => std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.chars().next())
            .ok_or(PreviewPageError::DecodeFailed),
        PreviewEncoding::Utf16Le | PreviewEncoding::Utf16Be => {
            let code = if encoding == PreviewEncoding::Utf16Le {
                u16::from_le_bytes([bytes[0], bytes[1]])
            } else {
                u16::from_be_bytes([bytes[0], bytes[1]])
            };
            if bytes.len() == 4 {
                let low = if encoding == PreviewEncoding::Utf16Le {
                    u16::from_le_bytes([bytes[2], bytes[3]])
                } else {
                    u16::from_be_bytes([bytes[2], bytes[3]])
                };
                if !(0xD800..=0xDBFF).contains(&code) || !(0xDC00..=0xDFFF).contains(&low) {
                    return Err(PreviewPageError::DecodeFailed);
                }
                let scalar = 0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                char::from_u32(scalar).ok_or(PreviewPageError::DecodeFailed)
            } else {
                char::from_u32(code as u32).ok_or(PreviewPageError::DecodeFailed)
            }
        }
        PreviewEncoding::ShiftJis | PreviewEncoding::EucJp | PreviewEncoding::Windows1252 => {
            let codec = match encoding {
                PreviewEncoding::ShiftJis => SHIFT_JIS,
                PreviewEncoding::EucJp => EUC_JP,
                _ => WINDOWS_1252,
            };
            codec
                .decode_without_bom_handling_and_without_replacement(bytes)
                .and_then(|text| text.chars().next())
                .ok_or(PreviewPageError::DecodeFailed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn file_information_marks_missing_birth_time_without_using_modified_time() {
        let header = PreviewHeader {
            path: PathBuf::from("sample"),
            size: Some(0),
            created: None,
            modified: Some(UNIX_EPOCH),
            created_display: None,
            modified_display: Some("1970-01-01 09:00 UTC+09:00".to_string()),
            is_symlink: false,
            target: None,
            attributes: vec![],
        };
        assert_eq!(
            header.lines(),
            vec![
                "File: sample",
                "Size: 0 B",
                "Created: <unavailable>",
                "Updated: 1970-01-01 09:00 UTC+09:00",
            ]
        );
        assert!(PreviewHeader::read(Path::new("unused"), &|| true).is_none());
    }

    #[test]
    fn preview_capacity_accounts_for_prepared_timestamp_buffers() {
        let path = fixture("timestamp-capacity", b"body\n");
        let mut preview = PagedTextPreview::initial(&path, &|| false).unwrap();
        let before = preview.capacity_bytes();
        let display_capacity = preview
            .header
            .created_display
            .as_ref()
            .map_or(0, String::capacity)
            + preview
                .header
                .modified_display
                .as_ref()
                .map_or(0, String::capacity);
        assert!(display_capacity > 0);
        preview.header.created_display = None;
        preview.header.modified_display = None;
        assert_eq!(before, preview.capacity_bytes() + display_capacity);
        fs::remove_file(path).unwrap();
    }

    fn fixture(name: &str, bytes: &[u8]) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        fixture_at(name, bytes, nonce)
    }

    #[test]
    fn tc_219_preview_fixtures_stay_distinct_in_the_same_clock_tick() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let a = fixture_at("same-tick", b"first", nonce);
        let b = fixture_at("same-tick", b"second", nonce);
        let first = fs::read(&a).unwrap();
        let second = fs::read(&b).unwrap();
        fs::remove_file(&a).unwrap();
        if b != a {
            fs::remove_file(&b).unwrap();
        }
        assert_ne!(a.with_extension("c"), b.with_extension("c"));
        assert_eq!(first, b"first");
        assert_eq!(second, b"second");
    }

    fn fixture_at(name: &str, bytes: &[u8], nonce: u128) -> PathBuf {
        use std::io::Write;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        // Parallel cases can share a clock tick. Keep the unique part in the
        // stem so syntax tests that change extensions never share a file.
        let pid = std::process::id();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("flistwalker-paged-{name}-{pid}-{nonce}-{id}.txt"));
        File::create_new(&path)
            .expect("create preview fixture")
            .write_all(bytes)
            .expect("write preview fixture");
        path
    }

    #[cfg(unix)]
    #[test]
    fn fifo_replacement_does_not_wait_for_a_writer_on_any_reopen() {
        use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
        use std::{sync::mpsc, time::Duration};

        let path = fixture("fifo-swap", &b"line\n".repeat(101));
        let original = File::open(&path).unwrap();
        let first = PagedTextPreview::initial(&path, &|| false).unwrap();
        assert_eq!(first.state(), PreviewPageState::More);
        let (tx, rx) = mpsc::channel();
        let target = path.clone();
        let worker = std::thread::spawn(move || {
            // Swap after the path metadata check, before opening the handle.
            let checks = std::cell::Cell::new(0);
            let head = PagedTextPreview::initial(&target, &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    fs::remove_file(&target).unwrap();
                    let fifo = std::ffi::CString::new(target.as_os_str().as_bytes()).unwrap();
                    // SAFETY: fifo is a live, NUL-terminated path.
                    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
                }
                false
            });
            let more = first.read_more(&target, &|| false);
            let verify = first.verify_identity(&target, &original);
            let unchanged = first.unchanged(&target, &|| false);
            let _ = tx.send((head.map(|_| ()), more.map(|_| ()), verify, unchanged));
        });
        let result = rx.recv_timeout(Duration::from_secs(2));
        if result.is_err() {
            // Release a regressed blocking open without blocking the test itself.
            let _writer = File::options()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path);
            let _ = rx.recv_timeout(Duration::from_secs(1));
        }
        fs::remove_file(path).unwrap();
        let (head, more, verify, unchanged) = result.expect("FIFO open waited for a writer");
        worker.join().unwrap();
        assert_eq!(head, Err(PreviewPageError::Changed));
        assert_eq!(more, Err(PreviewPageError::Changed));
        assert_eq!(verify, Err(PreviewPageError::Changed));
        assert!(!unchanged);
    }

    #[test]
    fn legacy_detection_keeps_the_entire_sample_at_eof_and_line_limits() {
        for (raw, text, encoding) in [
            (&b"1: \xce\xe3"[..], "1: 例", PreviewEncoding::EucJp),
            (&b"caf\xe9"[..], "café", PreviewEncoding::Windows1252),
        ] {
            for (head, lines) in [
                (
                    PagedTextPreview::initial as fn(&Path, &dyn Fn() -> bool) -> _,
                    INITIAL_LINE_LIMIT,
                ),
                (PagedTextPreview::tui_head, 20),
            ] {
                for (prefix, suffix) in [(0, ""), (0, "\n"), (0, "\r\n"), (lines - 1, "\nnext\n")] {
                    let bytes = [b"x\n".repeat(prefix).as_slice(), raw, suffix.as_bytes()].concat();
                    let path = fixture("legacy-tail", &bytes);
                    let result = head(&path, &|| false);
                    fs::remove_file(path).unwrap();
                    let page = result.expect("legacy preview");
                    assert_eq!(page.encoding(), encoding);
                    assert_eq!(page.line(prefix), Some(text));
                    assert_eq!(page.line_count(), prefix + 1);
                }
            }
        }
    }

    #[test]
    fn legacy_sample_boundary_validates_only_the_split_character() {
        // A malformed EUC-JP prefix cannot be completed by any third byte.
        let mut invalid = vec![b'a'; INITIAL_BYTE_LIMIT - 2];
        invalid.extend_from_slice(&[0x8f, 0xff]);
        let mut rest = b"next".as_slice();
        assert_eq!(
            detect_encoding(&invalid, &mut rest),
            Ok((PreviewEncoding::Windows1252, 0))
        );
        assert_eq!(rest, b"next");

        for (start, tail, split, encoding, first_end, end) in [
            (
                &b""[..],
                &b"\xe9\n"[..],
                1,
                PreviewEncoding::Windows1252,
                "é",
                "é\n",
            ),
            (
                b"",
                b"\x93\xfa\n",
                1,
                PreviewEncoding::ShiftJis,
                "a",
                "日\n",
            ),
            (
                b"\xce\xe3\n",
                b"\x8f\xa2\xaf\n",
                1,
                PreviewEncoding::EucJp,
                "a",
                "˘\n",
            ),
            (
                b"\xce\xe3\n",
                b"\x8f\xa2\xaf\n",
                2,
                PreviewEncoding::EucJp,
                "a",
                "˘\n",
            ),
        ] {
            let mut bytes = start.to_vec();
            bytes.resize(INITIAL_BYTE_LIMIT - split, b'a');
            bytes.extend_from_slice(tail);
            let (sample, mut rest) = bytes.split_at(INITIAL_BYTE_LIMIT);
            assert_eq!(detect_encoding(sample, &mut rest), Ok((encoding, 0)));
            if encoding != PreviewEncoding::Windows1252 {
                assert_eq!(rest, b"\n", "read past the split character");
            }
            let path = fixture("legacy-split", &bytes);
            for first in [
                PagedTextPreview::initial(&path, &|| false),
                PagedTextPreview::tui_head(&path, &|| false),
            ] {
                let first = first.unwrap();
                assert_eq!(first.encoding(), encoding);
                assert!(first.body().ends_with(first_end));
                let next = first.read_more(&path, &|| false).unwrap();
                assert!(next.body().ends_with(end));
            }
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn initial_and_more_pages_preserve_each_line_exactly_once() {
        let input = (1..=601)
            .map(|index| format!("line {index}\n"))
            .collect::<String>();
        let path = fixture("lines", input.as_bytes());
        let first = PagedTextPreview::initial(&path, &|| false).expect("initial page");
        assert_eq!(first.line_count(), 100);
        assert_eq!(first.line(0), Some("line 1"));
        assert_eq!(first.line(99), Some("line 100"));
        assert_eq!(first.state(), PreviewPageState::More);
        let second = first.read_more(&path, &|| false).expect("second page");
        assert_eq!(second.line_count(), 600);
        assert_eq!(second.line(100), Some("line 101"));
        assert_eq!(second.line(599), Some("line 600"));
        let third = second.read_more(&path, &|| false).expect("third page");
        assert_eq!(third.line_count(), 601);
        assert_eq!(third.line(600), Some("line 601"));
        assert_eq!(third.state(), PreviewPageState::Eof);
        assert_eq!(third.body(), input);
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn byte_boundary_keeps_utf8_scalar_and_partial_line_for_next_page() {
        let input = format!("{}é-suffix\nnext\n", "a".repeat(65_535));
        let path = fixture("utf8-boundary", input.as_bytes());
        let first = PagedTextPreview::initial(&path, &|| false).expect("initial page");
        assert_eq!(first.line_count(), 1);
        assert_eq!(first.state(), PreviewPageState::More);
        let next = first.read_more(&path, &|| false).expect("next page");
        assert_eq!(next.body(), input);
        assert_eq!(next.line_count(), 2);
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn invalid_utf8_continuation_after_sample_uses_legacy_encoding_for_gui_and_tui() {
        let mut input = vec![b'a'; INITIAL_BYTE_LIMIT - 1];
        input.extend_from_slice(&[0xC2, b'A', b'\n']);
        let path = fixture("invalid-utf8-sample-boundary", &input);

        let gui = PagedTextPreview::initial(&path, &|| false).expect("GUI legacy preview");
        let tui = PagedTextPreview::tui_head(&path, &|| false).expect("TUI legacy preview");
        assert_eq!(gui.encoding(), PreviewEncoding::ShiftJis);
        assert_eq!(tui.encoding(), PreviewEncoding::ShiftJis);
        assert!(
            gui.body().ends_with('ﾂ'),
            "boundary byte must not be discarded"
        );
        assert!(
            tui.body().ends_with('ﾂ'),
            "boundary byte must not be discarded"
        );
        let complete = gui
            .read_more(&path, &|| false)
            .expect("legacy continuation");
        assert!(complete.body().ends_with("ﾂA\n"));

        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn valid_utf8_scalar_across_sample_boundary_keeps_utf8_for_gui_and_tui() {
        for scalar in ["¢", "日", "😀"] {
            let input = format!("{}{}-suffix\n", "a".repeat(INITIAL_BYTE_LIMIT - 1), scalar);
            let path = fixture("valid-utf8-sample-boundary", input.as_bytes());
            let gui = PagedTextPreview::initial(&path, &|| false).expect("GUI UTF-8 preview");
            let tui = PagedTextPreview::tui_head(&path, &|| false).expect("TUI UTF-8 preview");
            assert_eq!(gui.encoding(), PreviewEncoding::Utf8);
            assert_eq!(tui.encoding(), PreviewEncoding::Utf8);
            assert_eq!(
                gui.read_more(&path, &|| false).expect("GUI more").body(),
                input
            );
            assert_eq!(
                tui.read_more(&path, &|| false).expect("TUI more").body(),
                input
            );
            fs::remove_file(path).expect("cleanup fixture");
        }
    }

    #[test]
    fn late_binary_page_never_changes_committed_text() {
        let input = format!("{}\0bad\n", "safe\n".repeat(100));
        let path = fixture("late-binary", input.as_bytes());
        let first = PagedTextPreview::initial(&path, &|| false).expect("initial page");
        let before = first.body().to_owned();
        let error = first.read_more(&path, &|| false).expect_err("late NUL");
        assert_eq!(error, PreviewPageError::Binary);
        assert_eq!(first.body(), before);
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn utf16_bom_accepts_ascii_nul_bytes_and_surrogate_pair() {
        let text = format!("{}😀\nnext\n", "x\n".repeat(99));
        let mut bytes = vec![0xFF, 0xFE];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let path = fixture("utf16", &bytes);
        let first = PagedTextPreview::initial(&path, &|| false).expect("UTF-16 initial");
        assert_eq!(first.encoding(), PreviewEncoding::Utf16Le);
        assert_eq!(first.line_count(), 100);
        assert_eq!(first.line(99), Some("😀"));
        let next = first.read_more(&path, &|| false).expect("UTF-16 more");
        assert_eq!(next.body(), text);
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn legacy_encodings_and_crlf_decode_without_replacement() {
        for (name, codec, expected_encoding) in [
            (
                "shift-jis",
                encoding_rs::SHIFT_JIS,
                PreviewEncoding::ShiftJis,
            ),
            ("euc-jp", encoding_rs::EUC_JP, PreviewEncoding::EucJp),
        ] {
            let (encoded, _, had_errors) = codec.encode("日本語\r\n二行目\r\n");
            assert!(!had_errors);
            let path = fixture(name, &encoded);
            let preview = PagedTextPreview::initial(&path, &|| false).expect("legacy preview");
            assert_eq!(preview.encoding(), expected_encoding);
            assert_eq!(preview.body(), "日本語\n二行目\n");
            fs::remove_file(path).expect("cleanup fixture");
        }
    }

    #[test]
    fn legacy_encoding_after_ascii_prefix_is_detected_for_gui_and_tui() {
        for (name, codec, expected_encoding) in [
            (
                "shift-jis-late",
                encoding_rs::SHIFT_JIS,
                PreviewEncoding::ShiftJis,
            ),
            ("euc-jp-late", encoding_rs::EUC_JP, PreviewEncoding::EucJp),
        ] {
            let text = format!("{}日本語\n", "ascii-only-longline\n".repeat(15));
            let (encoded, _, had_errors) = codec.encode(&text);
            assert!(!had_errors);
            let path = fixture(name, &encoded);
            let gui = PagedTextPreview::initial(&path, &|| false).expect("GUI legacy preview");
            let tui = PagedTextPreview::tui_head(&path, &|| false).expect("TUI legacy preview");
            assert_eq!(gui.encoding(), expected_encoding);
            assert_eq!(tui.encoding(), expected_encoding);
            assert!(gui.body().contains("日本語"));
            assert!(tui.body().contains("日本語"));
            fs::remove_file(path).expect("cleanup fixture");
        }
    }

    #[test]
    fn legacy_encoding_after_first_page_ascii_is_selected_from_bounded_sample() {
        for (name, codec, expected_encoding) in [
            (
                "shift-jis-next-page",
                encoding_rs::SHIFT_JIS,
                PreviewEncoding::ShiftJis,
            ),
            (
                "euc-jp-next-page",
                encoding_rs::EUC_JP,
                PreviewEncoding::EucJp,
            ),
        ] {
            let text = format!("{}日本語\n", "ascii\n".repeat(100));
            let (encoded, _, had_errors) = codec.encode(&text);
            assert!(!had_errors);
            let path = fixture(name, &encoded);
            let gui = PagedTextPreview::initial(&path, &|| false).expect("GUI first page");
            assert_eq!(gui.encoding(), expected_encoding);
            assert_eq!(gui.line_count(), 100);
            assert_eq!(
                gui.read_more(&path, &|| false)
                    .expect("legacy continuation")
                    .body(),
                text
            );
            let tui = PagedTextPreview::tui_head(&path, &|| false).expect("TUI head");
            assert_eq!(tui.encoding(), expected_encoding);
            fs::remove_file(path).expect("cleanup fixture");
        }
    }

    #[test]
    fn tc_219_delimited_crlf_crosses_byte_boundary() {
        for (extension, delimiter) in [("csv", ","), ("tsv", "\t")] {
            for len in [732, 733, 734] {
                let input = format!(
                    "{}a{delimiter}{}\r\n新{delimiter}return\r\n後{delimiter}正常\r\n",
                    format!("a{delimiter}{}\r\n", "x".repeat(806)).repeat(80),
                    "x".repeat(len)
                );
                check_page_color(
                    extension,
                    &input,
                    crate::ui_model::SyntaxTokenKind::Column(1),
                );
            }
        }
    }

    fn check_page_color(extension: &str, input: &str, expected: crate::ui_model::SyntaxTokenKind) {
        let tmp = fixture("page-syntax", input.as_bytes());
        let path = tmp.with_extension(extension);
        fs::rename(tmp, &path).unwrap();
        let first = PagedTextPreview::initial(&path, &|| false).unwrap();
        let full = first.read_more(&path, &|| false).unwrap();
        assert_eq!(full.body(), input.replace("\r\n", "\n"));
        let offset = full.body().find("return").unwrap() as u32;
        let token = full
            .syntax_spans()
            .iter()
            .find(|s| s.range.contains(&offset))
            .unwrap();
        assert_eq!(token.kind, expected, "{extension} {} bytes", input.len());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tc_219_comment_start_crosses_byte_boundary() {
        for n in [65534, 65535, 65536] {
            let prefix = " ".repeat(n);
            check_page_color(
                "c",
                &format!("{prefix}/* return */\n"),
                crate::ui_model::SyntaxTokenKind::Comment,
            );
        }
    }

    #[test]
    fn tc_219_escape_crosses_byte_boundary() {
        for n in [65534, 65535, 65536] {
            let input = format!("\"{}\\\"return\";\n", "a".repeat(n - 1));
            check_page_color("c", &input, crate::ui_model::SyntaxTokenKind::String);
        }
    }

    #[test]
    fn tc_219_comment_end_crosses_byte_boundary() {
        for len in [732, 733, 734] {
            let input = format!(
                "/*{}{}*/\nint f(void){{return 42;}}\n",
                format!("{}\n", "x".repeat(809)).repeat(80),
                "x".repeat(len)
            );
            check_page_color("c", &input, crate::ui_model::SyntaxTokenKind::Keyword);
        }
    }

    #[test]
    fn tc_219_euc_jp_at_initial_line_boundary() {
        for lines in [99, 98, 100] {
            let text = format!("{}テスト\n日本語\n", "heading\n".repeat(lines));
            let path = fixture("euc-boundary", &EUC_JP.encode(&text).0);
            let mut page = PagedTextPreview::initial(&path, &|| false).unwrap();
            assert_eq!(page.encoding(), PreviewEncoding::EucJp);
            if page.state() == PreviewPageState::More {
                page = page.read_more(&path, &|| false).unwrap();
            }
            assert_eq!(page.body(), text);
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn tc_219_revalidate_encoding_evidence_beyond_first_page() {
        let text = format!(
            "{}テスト\n{}日本語\n",
            "heading\n".repeat(99),
            " ".repeat(5000)
        );
        let mut bytes = EUC_JP.encode(&text).0.into_owned();
        let path = fixture("encoding-evidence", &bytes);
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let first = PagedTextPreview::initial(&path, &|| false).unwrap();
        assert_eq!(first.encoding(), PreviewEncoding::EucJp);
        let start = bytes.len() - 7;
        bytes[start..start + 6].copy_from_slice(&[0x82, 0xa0].repeat(3));
        fs::write(&path, bytes).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(
            PagedTextPreview::initial(&path, &|| false)
                .unwrap()
                .encoding(),
            PreviewEncoding::ShiftJis
        );
        assert!(!first.unchanged(&path, &|| false));
        assert_eq!(
            first.read_more(&path, &|| false).unwrap_err(),
            PreviewPageError::Changed
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tc_219_first_page_uses_the_same_bytes_as_encoding_detection() {
        use std::cell::Cell;
        use std::io::Write;

        let original = "a".repeat(2 * READ_BLOCK);
        let path = fixture("sample-reuse", original.as_bytes());
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let checks = Cell::new(0);
        let page = PagedTextPreview::initial(&path, &|| {
            // While decoding the first block, replace the second block in place.
            checks.set(checks.get() + 1);
            if checks.get() == 100 {
                let mut writer = File::options().write(true).open(&path).unwrap();
                writer.seek(SeekFrom::Start(READ_BLOCK as u64)).unwrap();
                writer.write_all(&[b'b'; READ_BLOCK]).unwrap();
                writer.set_modified(stamp).unwrap();
            }
            false
        })
        .unwrap();
        assert!(!page.unchanged(&path, &|| false));
        fs::remove_file(path).unwrap();
        assert_eq!(page.body().bytes().position(|byte| byte != b'a'), None);
        assert_eq!(page.body().len(), original.len());
    }

    #[test]
    fn tc_219_preserved_mtime_cannot_mix_pages() {
        let path = fixture("rewrite", "旧版\n".repeat(1500).as_bytes());
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let first = PagedTextPreview::initial(&path, &|| false).unwrap();
        assert!(first.unchanged(&path, &|| false));
        fs::write(&path, "新版\n".repeat(1500)).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(
            first.read_more(&path, &|| false).unwrap_err(),
            PreviewPageError::Changed
        );
        assert!(!first.unchanged(&path, &|| false));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn windows_1252_after_ascii_page_uses_bounded_sample() {
        for lines in [100, 500] {
            let prefix = "ascii\n".repeat(lines);
            let path = fixture(
                "latin-next-page",
                &[prefix.as_bytes(), b"caf\xe9\n"].concat(),
            );
            let first = PagedTextPreview::initial(&path, &|| false).unwrap();
            assert_eq!(first.line_count(), 100);
            let more = first.read_more(&path, &|| false).unwrap();
            assert_eq!(more.body(), format!("{prefix}café\n"));
            assert_eq!(first.encoding(), PreviewEncoding::Windows1252);
            assert_eq!(more.encoding(), first.encoding());
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn incomplete_utf8_after_ascii_page_does_not_switch_to_legacy() {
        for lines in [99, 100] {
            let input = [
                "ok\n".repeat(lines).as_bytes(),
                "東京\n".as_bytes(),
                b"\xe3\x81",
            ]
            .concat();
            let path = fixture("incomplete-after-page", &input);
            let first = PagedTextPreview::initial(&path, &|| false).unwrap();
            assert_eq!(first.encoding(), PreviewEncoding::Utf8);
            assert!(matches!(
                first.read_more(&path, &|| false),
                Err(PreviewPageError::DecodeFailed)
            ));
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn valid_utf8_word_does_not_authorize_late_invalid_bytes() {
        let input = [
            "ascii\n".repeat(100).as_bytes(),
            "café\n".as_bytes(),
            b"\xff\n",
        ]
        .concat();
        let path = fixture("late-mixed", &input);
        let first = PagedTextPreview::initial(&path, &|| false).unwrap();
        assert_eq!(first.encoding(), PreviewEncoding::Utf8);
        assert!(matches!(
            first.read_more(&path, &|| false),
            Err(PreviewPageError::DecodeFailed)
        ));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn late_invalid_utf8_is_a_failed_page_and_source_change_is_detected() {
        let mut input = "ok\n".repeat(100).into_bytes();
        input.extend_from_slice(&[0xFF, b'\n']);
        let path = fixture("late-invalid", &input);
        let first = PagedTextPreview::initial(&path, &|| false).expect("initial preview");
        assert!(matches!(
            first.read_more(&path, &|| false),
            Err(PreviewPageError::DecodeFailed)
        ));
        assert_eq!(first.body(), "ok\n".repeat(100));
        fs::write(&path, "changed length").expect("replace source");
        assert!(matches!(
            first.read_more(&path, &|| false),
            Err(PreviewPageError::Changed)
        ));
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn page_budget_includes_unconsumed_read_ahead() {
        for first in [
            "a\n".repeat(100),
            format!("{}{}\n", "a\n".repeat(99), "a".repeat(3897)),
        ] {
            let chunk = format!("{}\n", "a".repeat(1023)).repeat(256);
            let path = fixture("carry", format!("{first}{chunk}\0").as_bytes());
            let initial = PagedTextPreview::initial(&path, &|| false).unwrap();
            let more = initial.read_more(&path, &|| false).unwrap();
            assert_eq!(more.body().len() - initial.body().len(), 256 * 1024);
            assert_eq!(more.state(), PreviewPageState::More);
            assert!(matches!(
                more.read_more(&path, &|| false),
                Err(PreviewPageError::Binary)
            ));
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn no_newline_file_is_bounded_by_bytes_and_reports_limit() {
        let path = fixture("no-newline", &vec![b'x'; 2 * 1024 * 1024]);
        let mut preview = PagedTextPreview::initial(&path, &|| false).expect("initial page");
        assert_eq!(preview.raw_bytes_read(), 64 * 1024);
        while preview.state() == PreviewPageState::More {
            preview = preview
                .read_more(&path, &|| false)
                .expect("bounded more page");
        }
        assert_eq!(preview.state(), PreviewPageState::LimitReached);
        assert_eq!(preview.raw_bytes_read(), 1024 * 1024);
        assert_eq!(preview.line_count(), 1);
        assert!(preview.capacity_bytes() <= 8 * 1024 * 1024);
        fs::remove_file(path).expect("cleanup fixture");
    }

    #[test]
    fn exact_line_boundaries_and_total_line_limit_are_stable() {
        for count in [99, 100, 101, 599, 600, 601, 5_000, 5_001] {
            let input = (0..count).map(|n| format!("row {n}\n")).collect::<String>();
            let path = fixture("line-boundaries", input.as_bytes());
            let mut preview = PagedTextPreview::initial(&path, &|| false).expect("first page");
            assert_eq!(preview.line_count(), count.min(100));
            while preview.state() == PreviewPageState::More {
                preview = preview.read_more(&path, &|| false).expect("more page");
            }
            assert_eq!(preview.line_count(), count.min(TOTAL_LINE_LIMIT));
            if count <= TOTAL_LINE_LIMIT {
                assert_eq!(preview.body(), input);
                assert_eq!(preview.state(), PreviewPageState::Eof);
            } else {
                assert_eq!(preview.state(), PreviewPageState::LimitReached);
            }
            fs::remove_file(path).expect("cleanup fixture");
        }
    }

    #[test]
    fn change_and_cancellation_leave_committed_page_untouched() {
        let path = fixture("cancel-more", "first\n".repeat(101).as_bytes());
        let first = PagedTextPreview::initial(&path, &|| false).expect("first page");
        let old_body = first.body().to_string();
        assert_eq!(
            first.read_more(&path, &|| true).expect_err("canceled"),
            PreviewPageError::Canceled
        );
        assert_eq!(first.body(), old_body);
        fs::write(&path, "replaced\n").expect("replace file");
        assert_eq!(
            first.read_more(&path, &|| false).expect_err("changed"),
            PreviewPageError::Changed
        );
        assert_eq!(first.body(), old_body);
        fs::remove_file(path).expect("cleanup fixture");
    }
}

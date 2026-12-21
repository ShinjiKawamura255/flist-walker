//! A local byte pipe with one overlapped read. The child inherits only a
//! synchronous writer, so its existing stdout protocol needs no changes.
use super::READ_SIZE;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{self, null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        ReadFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_INBOUND,
        SECURITY_ANONYMOUS,
    },
    System::{
        Pipes::{CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{CreateEventW, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

// Observe exit without taking the status away from the supervisor. In
// particular, a short Sleep can still consume an entire Windows timer tick.
pub(super) fn wait_after_eof(child: &std::process::Child, _first: bool, timeout: Duration) {
    let ms = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
    // SAFETY: the Child owns its process handle throughout this bounded wait.
    let result = unsafe { WaitForSingleObject(child.as_raw_handle(), ms) };
    if !matches!(result, WAIT_OBJECT_0 | WAIT_TIMEOUT) {
        std::thread::sleep(timeout);
    }
}

struct ReadOp {
    state: OVERLAPPED,
    bytes: [u8; READ_SIZE],
}

pub(super) struct PollableOutput {
    pipe: OwnedHandle,
    event: OwnedHandle,
    // Stable allocation owned until completion, even if moved to the reaper.
    op: *mut ReadOp,
    pending: bool,
}

// SAFETY: single owner, no thread-affine handles. Only the kernel accesses
// the pending operation until its manual-reset event signals completion.
unsafe impl Send for PollableOutput {}

impl PollableOutput {
    pub(super) fn pair() -> io::Result<(Self, File)> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            r"\\.\pipe\flistwalker-index-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: terminated name, default non-inheritable handle. One local
        // instance only: a name collision or occupied endpoint fails closed.
        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                READ_SIZE as u32,
                0,
                null(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful creation transfers a fresh handle.
        let pipe = unsafe { OwnedHandle::from_raw_handle(raw) };
        let writer = OpenOptions::new()
            .write(true)
            .security_qos_flags(SECURITY_ANONYMOUS)
            .open(name)?;
        // SAFETY: private unnamed manual-reset event, initially nonsignaled.
        let raw = unsafe { CreateEventW(null(), 1, 0, null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the checked event handle has no other owner.
        let event = unsafe { OwnedHandle::from_raw_handle(raw) };
        let op = Box::into_raw(Box::new(ReadOp {
            state: OVERLAPPED::default(),
            bytes: [0; READ_SIZE],
        }));
        Ok((
            Self {
                pipe,
                event,
                op,
                pending: false,
            },
            writer,
        ))
    }

    pub(super) fn read_for(&mut self, timeout: Duration) -> io::Result<Option<&[u8]>> {
        let pipe = self.pipe.as_raw_handle();
        // SAFETY: form raw field pointers without borrowing a buffer in use.
        let state = unsafe { ptr::addr_of_mut!((*self.op).state) };
        if !self.pending {
            // SAFETY: no outstanding operation. ReadFile resets the event on
            // submission and retains the stable state and buffer until done.
            let ok = unsafe {
                *state = OVERLAPPED {
                    hEvent: self.event.as_raw_handle(),
                    ..Default::default()
                };
                ReadFile(
                    pipe,
                    ptr::addr_of_mut!((*self.op).bytes).cast(),
                    READ_SIZE as u32,
                    null_mut(),
                    state,
                )
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(code) if code == ERROR_IO_PENDING as i32 => self.pending = true,
                    _ => return Self::failure_or_eof(error),
                }
            }
        }
        if self.pending {
            // SAFETY: event stays live. A timeout leaves this same read armed.
            match unsafe {
                WaitForSingleObject(self.event.as_raw_handle(), timeout.as_millis() as u32)
            } {
                WAIT_TIMEOUT => return Ok(None),
                WAIT_OBJECT_0 => self.pending = false,
                _ => return Err(io::Error::last_os_error()),
            }
        }
        let mut n = 0;
        // SAFETY: immediate completion or a signaled event, never a blocking wait.
        if unsafe { GetOverlappedResult(pipe, state, &mut n, 0) } == 0 {
            return Self::failure_or_eof(io::Error::last_os_error());
        }
        // SAFETY: the read has completed, and borrowing self prevents reuse.
        let bytes = unsafe { &(*self.op).bytes };
        Ok(Some(&bytes[..n as usize]))
    }

    fn failure_or_eof(error: io::Error) -> io::Result<Option<&'static [u8]>> {
        if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
            Ok(Some(&[]))
        } else {
            Err(error)
        }
    }

    pub(super) fn cancel_and_poll(&mut self) -> bool {
        if self.pending {
            // SAFETY: one read on this private handle. Cancellation can race
            // with completion; only the event authorizes freeing the buffer.
            unsafe {
                CancelIoEx(self.pipe.as_raw_handle(), ptr::addr_of!((*self.op).state));
                self.pending = WaitForSingleObject(self.event.as_raw_handle(), 0) != WAIT_OBJECT_0;
            }
        }
        !self.pending
    }
}

impl Drop for PollableOutput {
    fn drop(&mut self) {
        // ReapItem retains pending reads with their lease. Even an unexpected
        // drop must never free memory still owned by the kernel.
        if self.cancel_and_poll() {
            // SAFETY: unique allocation from pair(), no pending access.
            unsafe { drop(Box::from_raw(self.op)) };
        }
    }
}

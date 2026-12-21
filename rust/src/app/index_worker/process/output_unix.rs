//! Read stdout without parking the supervisor past its cancellation check.
use super::READ_SIZE;
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::AsRawFd;
use std::time::Duration;

// The child normally exits just after closing stdout. Give it one short
// grace period, then resume the usual bounded checks if it stays alive.
pub(super) fn wait_after_eof(_child: &std::process::Child, first: bool, timeout: Duration) {
    std::thread::sleep(if first {
        timeout.min(Duration::from_micros(100))
    } else {
        timeout
    });
}

pub(super) struct PollableOutput {
    pipe: PipeReader,
    bytes: Box<[u8; READ_SIZE]>,
}

impl PollableOutput {
    pub(super) fn pair() -> io::Result<(Self, PipeWriter)> {
        let (pipe, writer) = io::pipe()?;
        let fd = pipe.as_raw_fd();
        // SAFETY: pipe owns this descriptor. Only the read end is nonblocking.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            Self {
                pipe,
                bytes: Box::new([0; READ_SIZE]),
            },
            writer,
        ))
    }

    pub(super) fn read_for(&mut self, timeout: Duration) -> io::Result<Option<&[u8]>> {
        let mut fd = libc::pollfd {
            fd: self.pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one initialized pollfd, with the pipe alive throughout.
        let ready = unsafe { libc::poll(&mut fd, 1, timeout.as_millis() as i32) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if ready <= 0 {
            return Ok(None);
        }
        // POLLHUP can coincide with unread data. Only a zero read means EOF.
        match self.pipe.read(&mut *self.bytes) {
            Ok(n) => Ok(Some(&self.bytes[..n])),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn cancel_and_poll(&mut self) -> bool {
        true // No outstanding read across calls.
    }
}

//! Private, seekable staging for the three final cache sections. Keep small
//! sections in memory. Larger ones live only as long as the owning plan.
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::sync::Mutex;

const MEMORY: usize = 1024 * 1024;

#[derive(Debug, Default)]
pub(in crate::indexer) struct Spool {
    memory: Vec<u8>,
    disk: Option<Mutex<File>>,
    len: usize,
    hash: Sha256,
}

fn scratch() -> io::Result<File> {
    let mut nonce = [0u8; 16];
    OsRng
        .try_fill_bytes(&mut nonce)
        .map_err(|_| io::Error::other("No random file name"))?;
    let path = std::env::temp_dir().join(format!(".fw-{:032x}.tmp", u128::from_le_bytes(nonce)));
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_DELETE_ON_CLOSE. No other handle may open the scratch.
        opts.share_mode(0).custom_flags(0x04000000);
    }
    let file = opts.open(&path)?;
    #[cfg(unix)]
    std::fs::remove_file(&path)?;
    Ok(file)
}

impl Spool {
    pub(super) fn digest(&self) -> [u8; 32] {
        self.hash.clone().finalize().into()
    }
    pub(in crate::indexer) fn matches(&self, path: &std::path::Path) -> io::Result<bool> {
        let mut file = File::open(path)?;
        Ok(self.matches_prefix(&mut file)? && file.read(&mut [0])? == 0)
    }

    pub(super) fn matches_prefix(&self, file: &mut impl Read) -> io::Result<bool> {
        self.read(|saved| {
            let mut a = [0; super::CHUNK];
            let mut b = [0; super::CHUNK];
            let mut left = self.len;
            while left != 0 {
                let n = left.min(a.len());
                saved.read_exact(&mut a[..n])?;
                file.read_exact(&mut b[..n])?;
                if a[..n] != b[..n] {
                    return Ok(false);
                }
                left -= n;
            }
            Ok(true)
        })
    }
    pub(in crate::indexer) fn len(&self) -> usize {
        self.len
    }
    pub(in crate::indexer) fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.disk.is_none() && self.len + bytes.len() > MEMORY {
            let mut file = scratch()?;
            file.write_all(&self.memory)?;
            self.disk = Some(Mutex::new(file));
            self.memory = Vec::new();
        }
        if let Some(file) = self.disk.as_mut() {
            file.get_mut()
                .map_err(|_| io::Error::other("Scratch unavailable"))?
                .write_all(bytes)?;
        } else {
            self.memory.extend_from_slice(bytes);
        }
        self.hash.update(bytes);
        self.len += bytes.len();
        Ok(())
    }
    pub(in crate::indexer) fn read<T>(
        &self,
        f: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> io::Result<T> {
        if let Some(file) = &self.disk {
            let mut file = file
                .lock()
                .map_err(|_| io::Error::other("Scratch unavailable"))?;
            file.rewind()?;
            f(&mut *file)
        } else {
            f(&mut self.memory.as_slice())
        }
    }
    pub(in crate::indexer) fn copy(
        &self,
        out: &mut dyn Write,
        cancel: &impl Fn() -> bool,
    ) -> io::Result<()> {
        self.read(|input| {
            let mut hash = Sha256::new();
            let mut buf = [0; super::CHUNK];
            let mut left = self.len;
            while left != 0 {
                if cancel() {
                    return Err(io::Error::other("Canceled"));
                }
                let len = left.min(buf.len());
                input.read_exact(&mut buf[..len])?;
                hash.update(&buf[..len]);
                out.write_all(&buf[..len])?;
                left -= len;
            }
            if <[u8; 32]>::from(hash.finalize()) != self.digest() {
                return Err(io::Error::other("FileList scratch mismatch"));
            }
            Ok(())
        })
    }
}

//! The server lock serializes changes to the lease and the final transaction.
//! It is deliberately released during traversal so a stalled scan can expire.
use super::*;
use rand_core::{OsRng, RngCore};
use std::{cell::Cell, fs::File, time::Instant};

pub(super) const GUARD: &str = ".filelist-auto.guard";
const MAGIC: &[u8; 8] = b"FWLEASE1";
type Token = [u8; 24];
const TTL: Duration = Duration::from_secs(15 * 60);
const RENEW: Duration = Duration::from_secs(60);

// Never unlink this file: simultaneous clients must lock the same object.
// A non-cooperating filesystem is not a reason to bypass the lock.
struct GuardLock(File);

impl Drop for GuardLock {
    fn drop(&mut self) {
        // A concurrent fork can keep the open file description alive even
        // after close. End ownership at the transaction boundary explicitly.
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "Could not unlock FileList guard");
        }
    }
}

fn lock_guard(path: &Path, create: bool) -> Result<Option<GuardLock>> {
    if create {
        if let Some(m) = regular(path)? {
            ensure!(m.len() == 0, "Unexpected FileList guard");
        }
    }
    let mut options = File::options();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    #[cfg(windows)]
    if create {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(hidden::OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => {
            #[cfg(windows)]
            if create {
                hidden::empty_marker(&file);
            }
            Ok(Some(GuardLock(file)))
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Acquire guards in one order. Never create or remove legacy files. If an
// older installation has used this folder, fence its commits as well.
struct Gate {
    _primary: GuardLock,
    legacy: Option<GuardLock>,
}

fn gate(root: &Path) -> Result<Option<Gate>> {
    let path = root.join(LEGACY_GUARD);
    let legacy = if let Some(meta) = regular(&path)? {
        ensure!(meta.len() == 0, "Unexpected legacy FileList guard");
        let Some(file) = lock_guard(&path, false)? else {
            return Ok(None);
        };
        Some(file)
    } else {
        None
    };
    if !available(&root.join(LEGACY_LOCK))? {
        return Ok(None);
    }
    let Some(primary) = lock_guard(&root.join(GUARD), true)? else {
        return Ok(None);
    };
    Ok(Some(Gate {
        _primary: primary,
        legacy,
    }))
}

// Read time and token from the same handle. Refuse unknown objects including
// old empty lock directories: older writers never heartbeat.
fn read_lease(path: &Path) -> Result<Option<(Token, bool)>> {
    let Some(meta) = regular(path)? else {
        return Ok(None);
    };
    ensure!(meta.len() == 24, "Unrecognized FileList lease");
    let mut file = File::open(path)?;
    let mut token = [0; 24];
    file.read_exact(&mut token)?;
    let meta = file.metadata()?;
    ensure!(
        meta.len() == 24 && token.starts_with(MAGIC),
        "Unrecognized FileList lease"
    );
    let expired = meta.modified()?.elapsed().is_ok_and(|age| age >= TTL);
    Ok(Some((token, expired)))
}

fn available(path: &Path) -> Result<bool> {
    Ok(read_lease(path)?.is_none_or(|(_, expired)| expired))
}

pub(in crate::indexer::filelist_writer) struct Claim {
    root: PathBuf,
    token: Token,
    identity: FileSystemObjectIdentity,
    last: Cell<Instant>,
    lost: Cell<bool>,
    sealed: Option<Gate>,
}

impl Claim {
    pub(super) fn take(root: &Path) -> Result<Option<Self>> {
        let path = root.join(LOCK);
        // An optimistic metadata probe keeps ordinary contenders away from
        // the commit and renewal gate. Only the locked read permits takeover.
        if regular(&path)?.is_some_and(|m| {
            m.modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < TTL)
        }) {
            return Ok(None);
        }
        let Some(_guard) = gate(root)? else {
            return Ok(None);
        };
        if !available(&path)? {
            return Ok(None);
        }
        let identity = filelist_directory_identity(root)?;
        let mut token = [0; 24];
        token[..8].copy_from_slice(MAGIC);
        OsRng
            .try_fill_bytes(&mut token[8..])
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        write_marker(&path, &token, || Ok(()))?;
        Ok(Some(Self {
            root: root.to_owned(),
            token,
            identity,
            last: Cell::new(Instant::now()),
            lost: Cell::new(false),
            sealed: None,
        }))
    }

    fn owned(&self, allow_expired: bool) -> Result<bool> {
        if filelist_directory_identity(&self.root)? != self.identity {
            return Ok(false);
        }
        Ok(read_lease(&self.root.join(LOCK))?
            .is_some_and(|(token, expired)| token == self.token && (allow_expired || !expired)))
    }

    pub(in crate::indexer::filelist_writer) fn current(&self) -> bool {
        !self.lost.get()
            && self.owned(false).unwrap_or(false)
            && available(&self.root.join(LEGACY_LOCK)).unwrap_or(false)
            // A first legacy writer may have created its guard since seal.
            && self.sealed.as_ref().is_none_or(|gate| {
                gate.legacy.is_some() || matches!(regular(&self.root.join(LEGACY_GUARD)), Ok(None))
            })
    }

    fn renew(&self) -> Result<()> {
        let _guard = gate(&self.root)?.context("FileList lease busy")?;
        ensure!(self.current(), "FileList lease expired");
        write_marker(&self.root.join(LOCK), &self.token, || Ok(()))?;
        self.last.set(Instant::now());
        Ok(())
    }

    // Called by the walker's existing stop probe. A stalled worker must not
    // keep an independent timer alive that would renew the lease forever.
    pub(super) fn stopped(&self) -> bool {
        if !self.lost.get() && self.last.get().elapsed() >= RENEW {
            if let Err(error) = self.renew() {
                self.lost.set(true);
                tracing::warn!(%error,"FileList lease renewal failed");
            }
        }
        self.lost.get()
    }

    // Keep the OS lock through replacement, sync, rollback and release.
    pub(super) fn seal(&mut self) -> Result<()> {
        self.sealed = Some(gate(&self.root)?.context("FileList lease busy")?);
        ensure!(self.current(), "FileList lease expired or replaced");
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        // Releasing our own lease needs only the primary guard, even if
        // another client has started using the legacy protocol.
        let _primary = if self.sealed.is_none() {
            Some(lock_guard(&self.root.join(GUARD), true)?.context("FileList lease busy")?)
        } else {
            None
        };
        if self.owned(true)? {
            fs::remove_file(self.root.join(LOCK))?;
        }
        Ok(())
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Err(error) = self.release() {
            tracing::warn!(%error,"Could not release shared FileList lease");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::age_lease;
    use super::*;
    use crate::indexer::tests::TempDir;

    // A fork can retain the open file description until the child execs.
    #[cfg(unix)]
    #[test]
    fn tc_238_completed_transaction_releases_guard_despite_inherited_descriptor() {
        let tmp = TempDir::new("guard-inherited");
        let root = tmp.path();
        let mut owner = Claim::take(root).unwrap().unwrap();
        owner.seal().unwrap();
        let inherited = owner
            .sealed
            .as_ref()
            .unwrap()
            ._primary
            .0
            .try_clone()
            .unwrap();
        assert!(gate(root).unwrap().is_none());
        drop(owner);
        assert!(!root.join(LOCK).exists());
        let next = Claim::take(root).unwrap().expect("subsequent manual write");
        drop(inherited);
        assert!(next.current());
    }

    #[cfg(windows)]
    #[test]
    fn tc_238_renewal_keeps_lock_hidden_and_does_not_hide_guard_aliases() {
        use std::os::windows::fs::MetadataExt;
        let tmp = TempDir::new("hidden-renew");
        let root = tmp.path();
        let ordinary = root.join("ordinary");
        fs::write(&ordinary, []).unwrap();
        fs::hard_link(&ordinary, root.join(GUARD)).unwrap();
        let owner = Claim::take(root).unwrap().unwrap();
        owner.renew().unwrap();
        assert_ne!(root.join(LOCK).metadata().unwrap().file_attributes() & 2, 0);
        assert_eq!(ordinary.metadata().unwrap().file_attributes() & 2, 0);
        assert!(owner.current());
        drop(owner);
        assert!(!root.join(LOCK).exists());
    }

    #[test]
    fn tc_238_progress_renews_but_expired_leases_cannot_revive() {
        let tmp = TempDir::new("lease-heartbeat");
        let root = tmp.path();
        let mut owner = Claim::take(root).unwrap().unwrap();
        age_lease(root, 800);
        let modified = || fs::metadata(root.join(LOCK)).unwrap().modified().unwrap();
        let before = modified();
        assert!(!owner.stopped());
        assert_eq!(modified(), before);
        owner.last.set(Instant::now() - RENEW);
        assert!(!owner.stopped());
        assert!(modified() > before);
        assert!(Claim::take(root).unwrap().is_none());
        age_lease(root, 901);
        owner.last.set(Instant::now() - RENEW);
        assert!(owner.stopped());
        assert!(!owner.current());
        assert!(owner.seal().is_err());
        drop(owner);
        assert!(!root.join(LOCK).exists());
    }

    #[test]
    fn tc_238_commit_fences_takeover_and_unknown_locks_are_untouched() {
        let tmp = TempDir::new("lease-fence");
        let root = tmp.path();
        let mut owner = Claim::take(root).unwrap().unwrap();
        owner.seal().unwrap();
        age_lease(root, 901);
        assert!(Claim::take(root).unwrap().is_none());
        drop(owner);
        let path = root.join(LOCK);
        fs::write(&path, b"not a FileList lease").unwrap();
        age_lease(root, 901);
        assert!(Claim::take(root).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"not a FileList lease");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(Claim::take(root).is_err());
        assert!(path.is_dir());
    }
}

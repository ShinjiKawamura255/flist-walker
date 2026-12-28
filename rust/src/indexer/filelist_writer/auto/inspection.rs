//! Read the shared settings. A verified snapshot may seed a local cache,
//! but the writer rechecks the authoritative text before scanning.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    pub resolved_root: PathBuf,
    pub enabled: bool,
    pub partial: bool,
    pub partial_at: Option<SystemTime>,
    pub(crate) saved_report: Option<Box<SavedReport>>,
    pub warnings: Warnings,
    pub full_scan: bool,
    pub paused: bool,
    pub hours: u64,
    pub checked: Option<SystemTime>,
    pub check_error: Option<&'static str>,
    pub modified: Option<SystemTime>,
    pub digest: Option<String>,
    pub(crate) ignore_rules: Option<String>,
    pub problems: Vec<Problem>,
    // Actual bytes inspected for opt-in, independent of the declared digest.
    pub reviewed: Option<[u8; 32]>,
}

// Preserve the actual receipt for under-lock comparison while a newer
// report is only available in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SavedReport {
    at: Option<SystemTime>,
    warnings: Warnings,
    full: bool,
}

pub(super) fn last_check(root: &Path, digest: &str) -> Result<Option<SystemTime>, &'static str> {
    // Both records describe a successful scan of the exact same body.
    let current = read_check(&root.join(CHECK), digest)
        .map_err(|_| "Cannot verify .filelist-auto.checked.")?;
    let legacy = read_check(&root.join(LEGACY_CHECK), digest)
        .map_err(|_| "Cannot verify .flistwalker-auto.checked.")?;
    Ok(current.max(legacy))
}

fn read_check(marker: &Path, digest: &str) -> Result<Option<SystemTime>> {
    let Some(meta) = regular(marker)? else {
        return Ok(None);
    };
    ensure!(
        meta.len() == 72,
        "Unexpected check marker. Automatic update paused"
    );
    // Another PC can replace this file between a path stat and open.
    // Always pair the digest with the timestamp from the same handle.
    read_check_record(&mut fs::File::open(marker)?, digest)
}

pub(super) fn read_check_record(file: &mut fs::File, digest: &str) -> Result<Option<SystemTime>> {
    let mut record = [0; 72];
    file.read_exact(&mut record)?;
    let meta = file.metadata()?;
    ensure!(
        meta.len() == 72,
        "Unexpected check marker. Automatic update paused"
    );
    let recorded = std::str::from_utf8(&record)?
        .strip_prefix("FWCHECK1")
        .context("Unknown check marker")?;
    ensure!(
        recorded.len() == 64 && recorded.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid check marker"
    );
    Ok((recorded == digest).then_some(meta.modified()?))
}

struct Inspection {
    policy: Policy,
    verified: bool,
    reviewed: Option<[u8; 32]>,
}

fn read_policy(
    path: &Path,
    len: usize,
    review: bool,
    cancel: &impl Fn() -> bool,
) -> Result<Inspection> {
    use filelist_cache::PolicyHint;
    if is_cache_list(path) {
        // An inactive list only needs its header to offer Review. Never
        // enable or schedule from a header without verifying the body.
        if !review {
            let policy = Policy::parse(&filelist_cache::standalone_header(path, cancel)?);
            if !policy.enabled {
                return Ok(Inspection {
                    policy,
                    verified: false,
                    reviewed: None,
                });
            }
        }
        let (data, _) = filelist_cache::standalone_snapshot(path, cancel)?;
        let policy = Policy::parse(&data);
        let verified = policy.matches(&data);
        let reviewed = (!verified).then(|| Sha256::digest(&data).into());
        return Ok(Inspection {
            policy,
            verified,
            reviewed,
        });
    }
    let cached_digest = match filelist_cache::policy_hint(path, len, cancel) {
        Some(PolicyHint::VerifiedHeader(header)) if !review => {
            return Ok(Inspection {
                policy: Policy::parse(&header),
                verified: true,
                reviewed: None,
            });
        }
        Some(PolicyHint::ContentDigest(digest)) => Some(digest),
        _ => None,
    };
    let mut file = fs::File::open(path)?;
    #[cfg(test)]
    filelist_cache::SOURCE_READS.set(filelist_cache::SOURCE_READS.get() + 1);
    let mut data = Vec::new();
    file.by_ref().take(4100).read_to_end(&mut data)?;
    ensure!(data.len() <= len, "FileList grew during verification");
    let p = Policy::parse(&data);
    if len > LIMIT || (!review && !p.enabled && len > data.len()) {
        return Ok(Inspection {
            policy: p,
            verified: false,
            reviewed: None,
        });
    }
    let mut buf = [0; 65536];
    loop {
        ensure!(!cancel(), "Canceled");
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ensure!(data.len() + n <= len, "FileList grew during verification");
        data.extend_from_slice(&buf[..n]);
    }
    let valid = p.matches(&data);
    if valid
        && data.len() == len
        && !cancel()
        && !cached_digest
            .is_some_and(|digest| filelist_cache::matches_content(&data, digest, cancel))
    {
        filelist_cache::publish(path, &data, cancel);
    }
    let reviewed = (!valid).then(|| Sha256::digest(&data).into());
    Ok(Inspection {
        policy: p,
        verified: valid,
        reviewed,
    })
}

pub(super) fn inspect(
    root: &Path,
    path: &Path,
    receipt: Option<&Path>,
    review: bool,
    cancel: &impl Fn() -> bool,
) -> Result<Info> {
    if is_cache_list(path) {
        check_cache_root_selection(path, cancel)?;
    }
    let fingerprint = || {
        let meta = regular(path)?.context("FileList was removed")?;
        file_metadata_fingerprint(path, &meta)
    };
    // A peer can replace the list while we read it, including immediately
    // after releasing our lease. Never combine two different versions.
    let mut before = fingerprint()?;
    let mut retry = true;
    loop {
        let result = inspect_version(root, path, receipt, review, cancel, &before);
        let after = fingerprint()?;
        if after == before {
            return result;
        }
        ensure!(!cancel(), "Canceled");
        ensure!(
            retry,
            "FileList changed repeatedly. Check the settings again."
        );
        before = after;
        retry = false;
    }
}

fn inspect_version(
    root: &Path,
    path: &Path,
    receipt: Option<&Path>,
    review: bool,
    cancel: &impl Fn() -> bool,
    meta: &FileMetadataFingerprint,
) -> Result<Info> {
    let Inspection {
        policy: p,
        verified,
        reviewed,
    } = read_policy(path, usize::try_from(meta.len)?, review, cancel)?;
    let check = if p.enabled {
        last_check(root, p.digest.as_deref().unwrap_or_default())
    } else {
        Ok(None)
    };
    let mut problems = p.problems.clone();
    if let Err(reason) = check {
        problems.push(Problem {
            line: None,
            text: String::new(),
            reason,
            fix: "Restore access or have the folder owner repair the check record, then choose Check FileList settings. You can still turn off auto-update for this FileList.",
            error: true,
        });
    }
    if p.enabled && !verified {
        let (reason, fix) = if meta.len > LIMIT as u64 {
            (
                "FileList exceeds 512 MiB.",
                "Use manual updates for this list.",
            )
        } else if p.digest.is_none() {
            (
                "BodySHA256 is missing.",
                "Review the list, then choose Accept edits and resume.",
            )
        } else {
            (
                "The FileList body was edited.",
                "Review the changes, then choose Accept edits and resume.",
            )
        };
        problems.push(Problem {
            line: None,
            text: String::new(),
            reason,
            fix,
            error: true,
        });
    }
    let mut info = Info {
        resolved_root: root.to_owned(),
        problems,
        enabled: p.enabled,
        paused: check.is_err() || p.invalid || (p.enabled && !verified),
        hours: p.hours(root),
        partial: p.partial,
        partial_at: None,
        saved_report: None,
        warnings: Warnings::default(),
        full_scan: false,
        checked: check.ok().flatten(),
        check_error: check.err(),
        modified: Some(meta.modified),
        digest: p.digest,
        ignore_rules: p.ignore_rules,
        reviewed,
    };
    info.restore_warnings(receipt);
    Ok(info)
}

impl Info {
    pub(super) fn restore_warnings(&mut self, receipt: Option<&Path>) {
        // This private receipt never authorizes a scan or a deletion.
        if receipt.is_some_and(|path| local::restore(path, self).is_err()) {
            self.problems.push(Problem {
                line: None,
                text: String::new(),
                reason: "Previous scan warnings could not be read.",
                fix: "Check access to this PC's settings folder. Updates can continue.",
                error: false,
            });
        }
    }

    pub(super) fn retain_unsaved(&mut self, warnings: Warnings, full: bool, at: SystemTime) {
        self.saved_report = Some(Box::new(SavedReport {
            at: self.partial_at,
            warnings: std::mem::replace(&mut self.warnings, warnings),
            full: self.full_scan,
        }));
        self.partial_at = Some(at);
        self.full_scan = full;
    }

    // Called after a fresh inspection of the same tab and path. Only carry
    // display data and the retry timestamp across the index reload.
    pub(crate) fn restore_unsaved(&mut self, previous: &Self) {
        let Some(at) = previous.partial_at else {
            return;
        };
        if previous.saved_report.is_some()
            && !self.paused
            && self.resolved_root == previous.resolved_root
            && self.modified == previous.modified
            && self.digest.is_some()
            && self.digest == previous.digest
            && self.ignore_rules == previous.ignore_rules
            && self.checked == previous.checked
            && self.partial_at < previous.partial_at
        {
            self.retain_unsaved(previous.warnings.clone(), previous.full_scan, at);
        }
    }

    pub(super) fn without_unsaved(mut self) -> Self {
        if let Some(saved) = self.saved_report.take() {
            self.partial_at = saved.at;
            self.full_scan = saved.full;
            self.warnings = saved.warnings;
        }
        self
    }

    pub(crate) fn next_update_at(&self) -> Option<SystemTime> {
        if !self.enabled || self.paused {
            return None;
        }
        let interval = Duration::from_secs(self.hours.checked_mul(3600)?);
        if self.partial && self.checked < self.modified && self.partial_at.is_none() {
            return Some(SystemTime::UNIX_EPOCH);
        }
        self.modified
            .max(self.checked)
            .max(self.partial_at)?
            .checked_add(interval)
    }

    pub(crate) fn due(&self) -> bool {
        self.next_update_at()
            .is_some_and(|t| t <= SystemTime::now())
    }
}

//! Shared, opt-in FileList maintenance. The header describes the shared
//! policy. Authority to participate is stored only in the local profile.
use super::*;
use crate::indexer::filelist_cache;
use anyhow::{bail, ensure};
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read};
use std::time::Duration;

mod lease;
use lease::{Claim, GUARD};
#[cfg(test)]
mod tests;

const PREFIX: &str = "#@FlistWalker ";
const DEFAULT_HOURS: u64 = 24;
const LOCK: &str = ".flistwalker-auto.lock";
const CHECK: &str = ".flistwalker-auto.checked";
const LIMIT: usize = 64 * 1024 * 1024;
const BOM: &[u8] = b"\xef\xbb\xbf";

fn hash(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in Sha256::digest(data) {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

#[derive(Debug)]
struct Policy {
    enabled: bool,
    interval: Duration,
    digest: Option<String>,
    offset: usize,
    extra: String,
    invalid: bool,
}

impl Policy {
    fn parse(bytes: &[u8]) -> Self {
        let mut p = Self {
            enabled: false,
            interval: Duration::from_secs(DEFAULT_HOURS * 3600),
            digest: None,
            offset: 0,
            extra: String::new(),
            invalid: false,
        };
        let mut flag = None;
        let mut hours = None;
        let data = bytes.strip_prefix(BOM).unwrap_or(bytes);
        for raw in data.split_inclusive(|&b| b == b'\n') {
            if !raw.starts_with(PREFIX.as_bytes()) {
                break;
            }
            p.offset += raw.len();
            if p.offset > 4096 {
                p.invalid = true;
                break;
            }
            let Ok(line) = std::str::from_utf8(raw) else {
                p.invalid = true;
                break;
            };
            let line = line.trim_end_matches(['\r', '\n']);
            let (key, value) = line[PREFIX.len()..]
                .split_once('=')
                .unwrap_or((&line[PREFIX.len()..], ""));
            match key {
                "AutoUpdate" => {
                    if flag.is_some() || !matches!(value, "true" | "false") {
                        p.invalid = true;
                    }
                    flag = Some(value == "true");
                }
                "UpdateInterval" => {
                    let n = value
                        .strip_suffix('h')
                        .and_then(|s| s.parse::<u64>().ok())
                        .filter(|n| (1..=8760).contains(n));
                    if hours.is_some() || n.is_none() {
                        p.invalid = true;
                    }
                    hours = n;
                }
                "BodySHA256" => {
                    if p.digest.is_some()
                        || value.len() != 64
                        || !value.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        p.invalid = true;
                    }
                    p.digest = Some(value.to_owned());
                }
                _ => {
                    p.extra.push_str(line);
                    p.extra.push('\n');
                }
            }
        }
        if p.offset > 0 {
            p.offset += bytes.len() - data.len();
        }
        if let Some(n) = hours {
            p.interval = Duration::from_secs(n * 3600);
        }
        p.enabled = flag == Some(true) && !p.invalid;
        p
    }

    fn matches(&self, data: &[u8]) -> bool {
        self.enabled
            && self
                .digest
                .as_ref()
                .is_some_and(|d| *d == hash(&data[self.offset..]))
    }

    fn render(&self, enabled: bool, original: &[u8], body: &[u8]) -> Result<Vec<u8>> {
        let mut data = if original.starts_with(BOM) {
            BOM.to_vec()
        } else {
            Vec::new()
        };
        data.extend(
            format!(
                "{PREFIX}AutoUpdate={enabled}\n{PREFIX}UpdateInterval={}h\n",
                self.interval.as_secs() / 3600
            )
            .bytes(),
        );
        if enabled {
            data.extend(format!("{PREFIX}BodySHA256={}\n", hash(body)).bytes());
        }
        data.extend(self.extra.as_bytes());
        ensure!(
            data.len() <= 4096,
            "Generated FileList header exceeds 4096 bytes"
        );
        ensure!(
            data.len() + body.len() <= LIMIT,
            "Managed FileList exceeds 64 MiB"
        );
        data.extend(body);
        Ok(data)
    }
}

pub(crate) fn cacheable(bytes: &[u8]) -> bool {
    let p = Policy::parse(bytes);
    !p.invalid && (!p.enabled || p.matches(bytes))
}

pub(crate) fn metadata_len(bytes: &[u8]) -> usize {
    Policy::parse(bytes).offset
}

pub(crate) fn managed_plan(mut plan: FileListWritePlan) -> Result<FileListWritePlan> {
    ensure!(
        plan.targets.len() == 1,
        "Shared updates cannot propagate to ancestors"
    );
    let target = &mut plan.targets[0];
    if !Policy::parse(target.prior.bytes.as_deref().unwrap_or_default()).enabled {
        enable_target(target)?;
    }
    Ok(plan)
}

pub(super) fn preserve_policy(target: &mut FileListWriteTarget) -> Result<()> {
    if Policy::parse(target.prior.bytes.as_deref().unwrap_or_default()).enabled {
        enable_target(target)?;
    }
    Ok(())
}

// Match the PID, timestamp and sequence from fs_atomic::build_temp_path.
// Only exclude abandoned management files at the managed root.
fn management_entry(name: &str) -> bool {
    if matches!(name, LOCK | GUARD | CHECK) {
        return true;
    }
    let Some(rest) = name
        .strip_prefix("..flistwalker-auto.")
        .and_then(|s| s.strip_suffix(".tmp"))
    else {
        return false;
    };
    let mut fields = rest.split('.');
    matches!(fields.next(), Some("lock" | "checked"))
        && (0..3).all(|_| {
            fields
                .next()
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        && fields.next().is_none()
}

fn enable_target(target: &mut FileListWriteTarget) -> Result<()> {
    let prior = target.prior.bytes.as_deref().unwrap_or_default();
    let policy = Policy::parse(prior);
    ensure!(
        !policy.invalid,
        "Fix malformed FileList directives before enabling updates"
    );
    let mut body = Vec::with_capacity(target.content.len());
    for line in std::str::from_utf8(&target.content)?.lines() {
        if line.eq_ignore_ascii_case("filelist.txt") || management_entry(line) {
            continue;
        }
        ensure!(!line.starts_with(PREFIX), "Reserved directive in path");
        body.extend_from_slice(line.as_bytes());
        body.push(b'\n');
    }
    target.content = policy.render(true, prior, &body)?;
    Ok(())
}

pub(super) fn reserve_write(plan: &FileListWritePlan) -> Result<Option<Claim>> {
    let mut claim = None;
    for target in &plan.targets {
        if Policy::parse(&target.content).enabled
            || Policy::parse(target.prior.bytes.as_deref().unwrap_or_default()).enabled
        {
            ensure!(
                target.kind == FileListWriteTargetKind::Root,
                "Cannot append to an automatically maintained ancestor. Choose current root only"
            );
            claim = Some(
                Claim::take(&plan.root)?.context("Another update owns the lock. Retry later")?,
            );
        }
    }
    if let Some(lock) = &mut claim {
        lock.seal()?;
    }
    Ok(claim)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    pub enabled: bool,
    pub approved: bool,
    pub paused: bool,
    pub hours: u64,
    pub checked: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub digest: Option<String>,
    // Actual bytes inspected for opt-in, independent of the declared digest.
    pub reviewed: Option<[u8; 32]>,
}
#[derive(Clone, Debug)]
pub(crate) enum Action {
    Inspect,
    Permit(bool),
    Review,
    Configure {
        enable: bool,
        reviewed: Option<[u8; 32]>,
    },
    Update {
        now: bool,
        expected: Info,
    },
}
#[derive(Debug)]
pub(crate) struct Outcome {
    pub info: Info,
    pub refresh: bool,
    pub message: String,
}

fn permit_path(profile: &Path, root: &Path) -> PathBuf {
    profile
        .join("filelist-writers")
        .join(hash(root.as_os_str().as_encoded_bytes()))
}

fn regular(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                meta.is_file() && !meta.is_symlink(),
                "Not a regular file: {}",
                path.display()
            );
            Ok(Some(meta))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn permitted(path: &Path) -> bool {
    regular(path).ok().flatten().is_some_and(|m| m.len() == 5)
        && fs::read(path).is_ok_and(|v| v == b"allow")
}

fn last_check(root: &Path, digest: &str) -> Result<Option<SystemTime>> {
    let marker = root.join(CHECK);
    let Some(meta) = regular(&marker)? else {
        return Ok(None);
    };
    ensure!(
        meta.len() == 72,
        "Unexpected check marker. Automatic update paused"
    );
    let text = fs::read_to_string(&marker)?;
    let recorded = text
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
    if !review {
        if let Some(header) = filelist_cache::header(path, len, cancel) {
            return Ok(Inspection {
                policy: Policy::parse(&header),
                verified: true,
                reviewed: None,
            });
        }
    }
    let mut file = fs::File::open(path)?;
    #[cfg(test)]
    filelist_cache::SOURCE_READS.set(filelist_cache::SOURCE_READS.get() + 1);
    let mut data = Vec::new();
    file.by_ref().take(4100).read_to_end(&mut data)?;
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
        ensure!(data.len() + n <= LIMIT, "FileList grew during verification");
        data.extend_from_slice(&buf[..n]);
    }
    let valid = p.matches(&data);
    if valid && !cancel() && filelist_cache::can_publish(path, len) {
        filelist_cache::publish(path, &data, cancel);
    }
    let reviewed = (!valid).then(|| Sha256::digest(&data).into());
    Ok(Inspection {
        policy: p,
        verified: valid,
        reviewed,
    })
}

fn inspect(
    root: &Path,
    path: &Path,
    permit: &Path,
    review: bool,
    cancel: &impl Fn() -> bool,
) -> Result<Info> {
    let meta = regular(path)?.context("FileList was removed")?;
    let Inspection {
        policy: p,
        verified,
        reviewed,
    } = read_policy(path, usize::try_from(meta.len())?, review, cancel)?;
    let approved = permitted(permit);
    let checked = if approved && p.enabled {
        last_check(root, p.digest.as_deref().unwrap_or_default())?
    } else {
        None
    };
    Ok(Info {
        enabled: p.enabled,
        approved,
        paused: p.invalid || (p.enabled && !verified),
        hours: p.interval.as_secs() / 3600,
        checked,
        modified: Some(meta.modified()?),
        digest: p.digest,
        reviewed,
    })
}

impl Info {
    pub(crate) fn due(&self) -> bool {
        self.enabled
            && self.approved
            && !self.paused
            && self
                .modified
                .max(self.checked)
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|d| d.as_secs() >= self.hours * 3600)
    }
}

pub(crate) fn run(
    path: &Path,
    profile: &Path,
    action: Action,
    cancel: &impl Fn() -> bool,
) -> Result<Outcome> {
    run_with(path, profile, action, cancel, scan)
}

fn run_with(
    path: &Path,
    profile: &Path,
    action: Action,
    cancel: &impl Fn() -> bool,
    walker: impl FnOnce(&Path, &dyn Fn() -> bool) -> Result<Vec<String>>,
) -> Result<Outcome> {
    ensure!(
        profile.is_absolute() && !cancel(),
        "Unavailable local profile or canceled"
    );
    let root = path.parent().context("Missing root")?.canonicalize()?;
    let list = root.join(path.file_name().context("Missing FileList name")?);
    ensure!(
        list.file_name()
            .unwrap()
            .eq_ignore_ascii_case("FileList.txt"),
        "Unexpected FileList name"
    );
    let permit = permit_path(profile, &root);
    let status = || inspect(&root, &list, &permit, false, cancel);
    let finish = |info, refresh, message: &str| {
        Ok(Outcome {
            info,
            refresh,
            message: message.to_owned(),
        })
    };
    match action {
        Action::Inspect => return finish(status()?, false, ""),
        Action::Review => {
            let info = inspect(&root, &list, &permit, true, cancel)?;
            ensure!(
                info.enabled || info.reviewed.is_some(),
                "FileList exceeds the update limit"
            );
            return finish(
                info,
                false,
                "FileList checked. Review settings in Auto-update…",
            );
        }
        Action::Permit(enable) => {
            ensure!(!cancel(), "Canceled");
            if enable {
                fs::create_dir_all(permit.parent().unwrap())?;
                crate::fs_atomic::write_bytes_atomic(&permit, b"allow")?;
            } else if permitted(&permit) {
                fs::remove_file(&permit)?;
            }
            return finish(status()?, false, "Local participation saved");
        }
        _ => {}
    }
    if let Action::Update { now, ref expected } = action {
        ensure!(
            permitted(&permit),
            "This PC is not authorized to update this folder"
        );
        if !now && !expected.due() {
            return finish(status()?, false, "");
        }
    }
    validate_filelist_directory(&root)?;
    ensure!(!cancel(), "Canceled");
    let Some(mut claim) = Claim::take(&root)? else {
        let info = match action {
            Action::Update { expected, .. } => expected,
            _ => status()?,
        };
        return finish(info, false, "Another update owns the lock. Retry later.");
    };
    // Discovery probes FileList.txt first, which also opens filelist.txt
    // on case-insensitive volumes. Preserve the actual directory spelling.
    let requested = list;
    let list = preferred_root_filelist_write_target(&root)?;
    if list != requested {
        let id = |path: &Path| {
            file_system_object_identity(path, &regular(path)?.context("FileList removed")?)
        };
        ensure!(id(&list)? == id(&requested)?, "FileList selection changed");
    }
    let status = || inspect(&root, &list, &permit, false, cancel);
    ensure!(
        regular(&list)?.is_some_and(|m| m.len() <= LIMIT as u64),
        "Missing or oversized FileList"
    );
    let mut target = prepare_filelist_target(
        list.clone(),
        FileListWriteTargetKind::Root,
        Vec::new(),
        false,
    )?;
    let original = target.prior.bytes.as_deref().context("FileList removed")?;
    let p = Policy::parse(original);
    let body = if p.offset == 0 {
        original.strip_prefix(BOM).unwrap_or(original)
    } else {
        &original[p.offset..]
    };
    let body_text = std::str::from_utf8(body)?;
    ensure!(
        !body_text.contains('\0')
            && !body_text
                .lines()
                .any(|s| s.trim_start().starts_with(PREFIX)),
        "Invalid or misplaced FileList directive"
    );
    let updating = matches!(action, Action::Update { .. });
    let message: String;
    if let Action::Configure { enable, reviewed } = action {
        if enable {
            ensure!(
                reviewed == Some(Sha256::digest(original).into()),
                "FileList changed. Check shared settings and review the text again"
            );
        }
        ensure!(
            !p.invalid,
            "Fix duplicate or malformed directives in the FileList"
        );
        target.content = p.render(enable, original, body)?;
        message = if enable {
            "Shared automatic updates enabled".into()
        } else {
            "Shared automatic updates disabled".into()
        };
    } else {
        // Read the authoritative text exactly once for the under-lock decision
        // and the transaction snapshot. Cached settings cannot authorize a scan.
        let Action::Update { now, expected } = action else {
            unreachable!()
        };
        let current = Info {
            enabled: p.enabled,
            approved: permitted(&permit),
            paused: p.invalid || !p.matches(original),
            hours: p.interval.as_secs() / 3600,
            checked: last_check(&root, p.digest.as_deref().unwrap_or_default())?,
            modified: target.prior.modified,
            digest: p.digest.clone(),
            reviewed: None,
        };
        if current != expected || (!now && !current.due()) {
            let info = if current.paused || !current.enabled {
                status()?
            } else {
                current
            };
            return finish(info, false, "Shared FileList already checked or changed");
        }
        ensure!(
            current.enabled && current.approved && !current.paused,
            "Automatic update paused"
        );
        ensure!(
            !has_ancestor_filelists(&root),
            "Ancestor FileList detected. Use manual creation"
        );
        ensure!(
            claim.current() && !cancel(),
            "FileList lease lost or canceled"
        );
        let entries = walker(&root, &|| cancel() || claim.stopped())?;
        ensure!(
            !cancel() && claim.current() && permitted(&permit),
            "Update canceled or ownership changed"
        );
        let mut pending: HashSet<_> = entries.iter().map(String::as_str).collect();
        ensure!(pending.len() == entries.len(), "Ambiguous paths");
        let mut ordered = Vec::new();
        let mut removed = 0;
        let mut previous = 0;
        for line in body_text.lines() {
            ensure!(
                !cancel() && !claim.stopped(),
                "Canceled or FileList lease lost"
            );
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                ordered.push(line);
                continue;
            }
            previous += 1;
            let found = if line.contains('\\') {
                pending.remove(line.replace('\\', "/").as_str())
            } else {
                pending.remove(line)
            };
            if found {
                ordered.push(line);
            } else {
                removed += 1;
            }
        }
        let added = pending.len();
        ensure!(
            removed < 10000 && (previous < 100 || removed * 2 < previous),
            "Large deletion detected. Review and use Create File List"
        );
        if added == 0 && removed == 0 {
            claim.seal()?;
            revalidate_filelist_target(&target)?;
            ensure!(!cancel() && claim.current(), "Canceled");
            let digest = p.digest.unwrap();
            write_bytes_atomic_with_metadata_observed(
                &root.join(CHECK),
                format!("FWCHECK1{digest}").as_bytes(),
                AtomicWriteMetadata::default(),
                |_| {
                    if cancel()
                        || !claim.current()
                        || !permitted(&permit)
                        || last_check(&root, &digest).ok() != Some(current.checked)
                    {
                        return Err(std::io::Error::other("Shared check canceled or changed"));
                    }
                    revalidate_filelist_target(&target)
                },
            )?;
            let info = Info {
                checked: last_check(&root, &digest)?,
                ..current
            };
            return finish(info, false, "Checked — no changes");
        }
        ordered.extend(
            entries
                .iter()
                .map(String::as_str)
                .filter(|s| pending.contains(s)),
        );
        let mut new_body = ordered.join("\n");
        #[cfg(windows)]
        if !body_text.contains('/') && !body_text.contains('#') {
            new_body = new_body.replace('/', "\\");
        }
        if !new_body.is_empty() {
            new_body.push('\n');
        }
        ensure!(
            new_body.len() + 4096 <= LIMIT,
            "FileList exceeds automatic update limit"
        );
        target.content = p.render(true, original, new_body.as_bytes())?;
        message = format!("Shared FileList updated (+{added}, −{removed})");
    }
    let plan = FileListWritePlan {
        root: root.clone(),
        root_target: list.clone(),
        targets: vec![target],
    };
    claim.seal()?;
    let report =
        execute_filelist_write_plan_with(&plan, cancel, &mut |target, bytes, phase, fp| {
            write_bytes_atomic_with_metadata_observed(
                &target.path,
                bytes,
                filelist_write_metadata(target, phase),
                |tmp| {
                    if matches!(phase, FileListReplacementPhase::Commit) {
                        if cancel() || !claim.current() || (updating && !permitted(&permit)) {
                            return Err(std::io::Error::other("Update canceled or lock lost"));
                        }
                        revalidate_filelist_target(target)?;
                    }
                    capture_prepared_filelist_target(target, tmp, fp)
                },
            )
        });
    ensure!(
        report.status == FileListWriteStatus::Completed,
        "{}",
        report.summary()
    );
    drop(claim);
    // Inspect also seeds the cache on eligible volumes, including for peers.
    finish(status()?, true, &message)
}

fn scan(root: &Path, cancel: &dyn Fn() -> bool) -> Result<Vec<String>> {
    use crate::walker_runtime::{classify_walker_entry, walk_adaptive_with_options};
    let mut entries = Vec::new();
    let mut problem = None;
    let mut size = 0;
    let metrics = walk_adaptive_with_options(
        root,
        1,
        1,
        true,
        true,
        Default::default(),
        |entry| {
            if cancel() {
                return false;
            }
            let path = &entry.path;
            if path.parent() == Some(root)
                && path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(management_entry)
            {
                return true;
            }
            if path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("filelist.txt"))
            {
                if path.parent() != Some(root) {
                    problem = Some("Nested FileList detected");
                    return false;
                }
                return true;
            }
            if classify_walker_entry(path, entry.file_type, true, true).is_none() {
                return true;
            }
            let Some(line) = path.strip_prefix(root).ok().and_then(|rel| rel.to_str()) else {
                problem = Some("Non-UTF-8 path");
                return false;
            };
            size += line.len() + 1;
            if size > LIMIT
                || entries.len() >= 1_200_000
                || line.contains(['\r', '\n'])
                || line.trim() != line
                || line.starts_with(['#', '\'', '"', '\u{feff}'])
                || (cfg!(unix) && line.contains('\\'))
            {
                problem = Some("Unsupported path or automatic update limit reached");
                return false;
            }
            entries.push(line.replace('\\', "/"));
            true
        },
        cancel,
    );
    ensure!(!cancel(), "Canceled");
    if let Some(error) = problem {
        bail!("{error}");
    }
    ensure!(
        metrics.read_dir_errors == 0,
        "Incomplete traversal. FileList retained"
    );
    Ok(entries)
}

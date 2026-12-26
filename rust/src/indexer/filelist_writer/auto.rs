//! Shared, opt-in FileList maintenance. The header describes the shared
//! policy. Authority to participate is stored only in the local profile.
use super::*;
use crate::indexer::filelist_cache;
#[cfg(test)]
use anyhow::bail;
use anyhow::ensure;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read};
use std::time::Duration;

#[cfg(windows)]
mod hidden;
mod inspection;
mod lease;
mod local;
mod location;
pub(crate) use local::{save_warnings, Warning};
mod warnings;
pub(crate) use warnings::{Warnings, MAX_WARNINGS, MAX_WARNING_BYTES, WARNING_LIMIT};
mod policy;
pub(in crate::indexer) mod refresh;
pub(crate) use inspection::Info;
use inspection::{inspect, last_check, permitted};
use lease::{Claim, GUARD};
use policy::Policy;
pub(crate) use policy::Problem;
#[cfg(test)]
mod tests;

const PREFIX: &str = "#@FlistWalker ";
const LOCK_BUSY: &str = "FileList update lock is busy or recent. Retry after 15 minutes.";
const LOCK: &str = ".filelist-auto.lock";
const CHECK: &str = ".filelist-auto.checked";
const LEGACY_LOCK: &str = ".flistwalker-auto.lock";
const LEGACY_CHECK: &str = ".flistwalker-auto.checked";
const LEGACY_GUARD: &str = ".flistwalker-auto.guard";
const LIMIT: usize = filelist_cache::MAX;
const BOM: &[u8] = b"\xef\xbb\xbf";

fn hash(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in Sha256::digest(data) {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

// Only valid management settings and a matching managed body can be cached.
pub(in crate::indexer) fn cache_prefix(bytes: &[u8]) -> Option<usize> {
    let p = Policy::parse(bytes);
    (!p.invalid && (!p.enabled || p.matches(bytes))).then_some(p.offset)
}

#[cfg(test)]
pub(crate) fn managed_plan(plan: FileListWritePlan) -> Result<FileListWritePlan> {
    managed_plan_cancellable(plan, &|| false)
}
pub(crate) fn managed_plan_cancellable(
    mut plan: FileListWritePlan,
    cancel: &impl Fn() -> bool,
) -> Result<FileListWritePlan> {
    ensure!(
        plan.targets.len() == 1,
        "Automatic updates cannot propagate to ancestors"
    );
    let target = &mut plan.targets[0];
    if !Policy::parse(target.prior.bytes.as_deref().unwrap_or_default()).enabled {
        plan.created_entries = enable_target(target, cancel)?;
    }
    Ok(plan)
}

pub(super) fn preserve_policy(
    target: &mut FileListWriteTarget,
    entry_count: usize,
    cancel: &impl Fn() -> bool,
) -> Result<usize> {
    if Policy::parse(target.prior.bytes.as_deref().unwrap_or_default()).enabled {
        return enable_target(target, cancel);
    }
    Ok(entry_count)
}

// Match the PID, timestamp and sequence from fs_atomic::build_temp_path.
// Only exclude abandoned management files at the managed root.
fn management_entry(name: &str) -> bool {
    if matches!(
        name,
        LOCK | GUARD | CHECK | LEGACY_LOCK | LEGACY_GUARD | LEGACY_CHECK
    ) {
        return true;
    }
    let Some(rest) = name
        .strip_prefix("..filelist-auto.")
        .or_else(|| name.strip_prefix("..flistwalker-auto."))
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

// Only probe real management spellings. A differently cased file on a
// case-sensitive volume is an ordinary entry, even beside a live guard.
fn management_alias(root: &Path, name: &str) -> bool {
    if !name.starts_with('.')
        || name.contains(['/', '\\'])
        || !name.bytes().any(|b| b.is_ascii_uppercase())
    {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if !management_entry(&lower) {
        return false;
    }
    let actual = root.join(name);
    let standard = root.join(lower);
    let (Ok(a), Ok(b)) = (actual.symlink_metadata(), standard.symlink_metadata()) else {
        return false;
    };
    if !a.is_file() || !b.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let identity = |path: &Path| {
            let file = fs::File::options()
                .access_mode(0)
                .custom_flags(0x00200000)
                .open(path)
                .ok()?; // FILE_FLAG_OPEN_REPARSE_POINT
            crate::ui_model::windows_file_identity(&file)
        };
        identity(&actual)
            .zip(identity(&standard))
            .is_some_and(|(x, y)| x == y)
    }
    #[cfg(not(any(unix, windows)))]
    {
        actual
            .canonicalize()
            .ok()
            .zip(standard.canonicalize().ok())
            .is_some_and(|(x, y)| x == y)
    }
}

pub(in crate::indexer) fn excluded(list: &Path, line: &str) -> bool {
    line.eq_ignore_ascii_case("filelist.txt")
        || management_entry(line)
        || list
            .parent()
            .is_some_and(|root| management_alias(root, line))
}

fn enable_target(target: &mut FileListWriteTarget, cancel: &impl Fn() -> bool) -> Result<usize> {
    if target.generated.as_ref().is_some_and(|g| g.needs_filter) {
        let old = target.generated.take().unwrap();
        let mut text = String::new();
        target.generated = old
            .filter_managed(&target.path, &mut target.kinds, &mut text, cancel)?
            .map(std::sync::Arc::new);
        target.content = text.into_bytes();
    }
    let prior = target.prior.bytes.as_deref().unwrap_or_default();
    let mut policy = Policy::parse(prior);
    policy.partial = target.partial;
    // Explicit recreation starts a fresh snapshot.
    policy.hierarchy_base = None;
    ensure!(
        !policy.invalid,
        "Fix malformed FileList directives before enabling updates"
    );
    if let Some(mut generated) = target.generated.take() {
        if let Some(g) = std::sync::Arc::get_mut(&mut generated) {
            let digest = g
                .digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            let header = policy.header(
                target.path.parent().context("Missing root")?,
                true,
                prior,
                g.size,
                Some(digest),
            )?;
            g.prepend(&header, cancel)?;
            target.content = header;
            target.generated = Some(generated);
            return Ok(target.kinds.len());
        }
        generated.write_text(&mut target.content, || Ok(()))?;
    }
    let mut body = Vec::with_capacity(target.content.len());
    let mut entry_count = 0;
    for (i, line) in std::str::from_utf8(&target.content)?.lines().enumerate() {
        if i % 1024 == 0 {
            ensure!(!cancel(), "Canceled");
        }
        if excluded(&target.path, line) {
            continue;
        }
        ensure!(
            policy::directive(line).is_none(),
            "Reserved directive in path"
        );
        ensure!(
            entry_count < filelist_cache::MAX_ROWS,
            "Managed FileList exceeds row limit"
        );
        body.extend_from_slice(line.as_bytes());
        body.push(b'\n');
        if i < target.kinds.len() {
            target.kinds[entry_count] = target.kinds[i];
        }
        entry_count += 1;
    }
    target.kinds.truncate(entry_count);
    target.content = policy.render(
        target.path.parent().context("Missing FileList root")?,
        true,
        prior,
        &body,
    )?;
    Ok(entry_count)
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
            claim = Some(Claim::take(&plan.root)?.context(LOCK_BUSY)?);
        }
    }
    if let Some(lock) = &mut claim {
        lock.seal()?;
    }
    Ok(claim)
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
    SetInterval {
        hours: u64,
        expected: Info,
    },
    FullUpdate {
        expected: Info,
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

pub(crate) fn enable_local(profile: &Path, root: &Path) -> Result<()> {
    ensure!(profile.is_absolute(), "Missing settings directory");
    let permit = permit_path(profile, root);
    fs::create_dir_all(permit.parent().unwrap())?;
    crate::fs_atomic::write_bytes_atomic(&permit, b"allow")?;
    Ok(())
}

fn permit_path(profile: &Path, root: &Path) -> PathBuf {
    profile
        .join("filelist-writers")
        .join(hash(root.as_os_str().as_encoded_bytes()))
}

// Apply the display attribute to each replacement, before the final
// ownership check. Hiding a marker must never be required for publication.
fn write_marker(
    path: &Path,
    bytes: &[u8],
    mut verify: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::Write;
    crate::fs_atomic::write_stream_atomic(
        path,
        |file| {
            #[cfg(windows)]
            hidden::empty_marker(file);
            file.write_all(bytes)
        },
        AtomicWriteMetadata::default(),
        |_| verify(),
    )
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

fn revoke_permission(path: &Path, remove: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<()> {
    if permitted(path)? {
        remove(path)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn run(
    path: &Path,
    profile: &Path,
    action: Action,
    cancel: &impl Fn() -> bool,
) -> Result<Outcome> {
    let root = path.parent().context("Missing root")?.canonicalize()?;
    run_inspected(path, profile, action, Some(&root), cancel)
}

pub(in crate::indexer) fn is_directive(line: &str) -> bool {
    policy::directive(line).is_some()
}

// Read only the bounded settings prefix, even when the rows came from a cache.
pub(in crate::indexer) fn hierarchy_policy(
    reader: impl Read,
    modified: Option<SystemTime>,
) -> std::io::Result<(Option<SystemTime>, bool)> {
    let mut bytes = Vec::new();
    reader.take(4100).read_to_end(&mut bytes)?;
    let policy = Policy::parse(&bytes);
    if policy.invalid {
        return Ok((modified, false));
    }
    Ok((
        policy.baseline(modified),
        policy.enabled || policy.hierarchy_base.is_some(),
    ))
}

#[cfg(test)]
fn run_with(
    path: &Path,
    profile: &Path,
    action: Action,
    cancel: &impl Fn() -> bool,
    walker: impl FnOnce(&Path, &str, &dyn Fn() -> bool) -> Result<refresh::Changes>,
) -> Result<Outcome> {
    let root = path.parent().context("Missing root")?.canonicalize()?;
    run_checked(
        path,
        profile,
        action,
        Some(&root),
        cancel,
        |root, body, stop, _| walker(root, body, stop),
    )
}

pub(crate) fn run_inspected(
    path: &Path,
    profile: &Path,
    action: Action,
    inspected: Option<&Path>,
    cancel: &impl Fn() -> bool,
) -> Result<Outcome> {
    let full = matches!(action, Action::FullUpdate { .. });
    run_checked(
        path,
        profile,
        action,
        inspected,
        cancel,
        |root, body, stop, base| refresh::scan_mode(root, body, stop, full, base),
    )
}

fn run_checked(
    path: &Path,
    profile: &Path,
    action: Action,
    inspected: Option<&Path>,
    cancel: &impl Fn() -> bool,
    walker: impl FnOnce(&Path, &str, &dyn Fn() -> bool, Option<SystemTime>) -> Result<refresh::Changes>,
) -> Result<Outcome> {
    ensure!(
        profile.is_absolute() && !cancel(),
        "Unavailable local profile or canceled"
    );
    let root = path.parent().context("Missing root")?.canonicalize()?;
    // The menu may have been open across a symlink retarget. Bind the
    // operation to the same canonical root we will use for permission and I/O.
    ensure!(
        matches!(action, Action::Inspect | Action::Review) || inspected == Some(root.as_path()),
        "FileList folder changed. Check the folder and its settings again"
    );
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
                "FileList checked. Review settings in File List...",
            );
        }
        Action::Permit(enable) => {
            ensure!(!cancel(), "Canceled");
            if enable {
                enable_local(profile, &root)?;
            } else {
                revoke_permission(&permit, |path| fs::remove_file(path))
                    .context("Could not revoke update permission on this PC")?;
            }
            let info = status().context("Could not confirm update permission on this PC")?;
            ensure!(
                info.approved == enable,
                "Update permission on this PC changed. Check it again"
            );
            let message = info.permission_status();
            return finish(info, false, message);
        }
        _ => {}
    }
    // Only the explicit one-shot action can request removal of unverified rows.
    let full = matches!(action, Action::FullUpdate { .. });
    let action = match action {
        Action::FullUpdate { expected } => Action::Update {
            now: true,
            expected,
        },
        other => other,
    };
    let manual_off =
        matches!(&action, Action::Update { now: true, expected } if !expected.approved);
    let authorize = || permitted(&permit).ok() == Some(!manual_off);
    if let Action::Update { now, ref expected } = action {
        ensure!(
            authorize() && (now || expected.approved),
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
        return finish(info, false, LOCK_BUSY);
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
    let mut target = prepare_filelist_target(list.clone(), TargetRead::Managed, cancel)?;
    let original = target.prior.bytes.as_deref().context("FileList removed")?;
    let mut p = Policy::parse(original);
    let body = if p.offset == 0 {
        original.strip_prefix(BOM).unwrap_or(original)
    } else {
        &original[p.offset..]
    };
    let body_text = std::str::from_utf8(body)?;
    let enabling = matches!(action, Action::Configure { enable: true, .. });
    let mut paths = 0;
    let baseline = p.baseline(target.prior.modified);
    let mut references_child = false;
    ensure!(
        !body_text.contains('\0'),
        "Invalid or misplaced FileList directive"
    );
    for (i, line) in body_text.lines().enumerate() {
        if i % 1024 == 0 {
            ensure!(!cancel(), "Canceled");
        }
        ensure!(
            policy::directive(line).is_none(),
            "Invalid or misplaced FileList directive"
        );
        // Count only actual paths on opt-in. The merge checks its final count
        // after deletions, additions and any unreadable subtrees.
        let Some(entry) = crate::indexer::filelist_reader::entry_line(line) else {
            continue;
        };
        if !references_child {
            let path = strip_wrapping_quotes(entry);
            references_child = path.ends_with(".txt")
                && path
                    .rsplit_once(['/', '\\'])
                    .is_some_and(|(_, name)| matches!(name, "FileList.txt" | "filelist.txt"));
        }
        if enabling {
            paths += 1;
            ensure!(
                paths <= filelist_cache::MAX_ROWS,
                "Managed FileList exceeds row limit"
            );
        }
    }
    let mut scan_check = None;
    let message: String;
    let mut warnings = Warnings::default();
    let mut activate = false;
    let mut reuse = None;
    if let Action::SetInterval { hours, expected } = action {
        ensure!(
            (1..=8760).contains(&hours),
            "Use an interval from 1h to 8760h"
        );
        ensure!(
            expected.enabled
                && !expected.paused
                && p.matches(original)
                && expected.modified == target.prior.modified
                && expected.digest == p.digest
                && expected.hours == local::hours(&permit, &p, &root)?,
            "FileList changed. Recheck the settings before saving."
        );
        ensure!(!cancel() && claim.current(), "Canceled or lock lost");
        revalidate_filelist_target(&target)?;
        local::save_hours(&permit, hours)?;
        return finish(status()?, false, "Update interval saved on this PC");
    } else if let Action::Configure { enable, reviewed } = action {
        if enable {
            ensure!(
                reviewed == Some(Sha256::digest(original).into()),
                "FileList changed. Check FileList settings and review the text again"
            );
        }
        ensure!(
            !p.invalid,
            "Fix duplicate or malformed directives in the FileList"
        );
        activate = enable && !p.enabled;
        if references_child {
            p.hierarchy_base = baseline;
        }
        target.content = p.render(&root, enable, original, body)?;
        message = if enable {
            "FileList auto-update enabled".into()
        } else {
            "FileList auto-update disabled".into()
        };
    } else {
        // Read the authoritative text exactly once for the under-lock decision
        // and the transaction snapshot. Cached settings cannot authorize a scan.
        let Action::Update { now, expected } = action else {
            unreachable!()
        };
        let checked = match last_check(&root, p.digest.as_deref().unwrap_or_default()) {
            Ok(time) => time,
            Err(reason) => return finish(status()?, false, reason),
        };
        let mut current = Info {
            resolved_root: root.clone(),
            enabled: p.enabled,
            approved: permitted(&permit)?,
            paused: p.invalid || (p.enabled && !p.matches(original)),
            hours: local::hours(&permit, &p, &root)?,
            partial: p.partial,
            partial_at: None,
            saved_report: None,
            warnings: Warnings::default(),
            full_scan: false,
            problems: p.problems.clone(),
            checked,
            check_error: None,
            modified: target.prior.modified,
            digest: p.digest.clone(),
            reviewed: None,
        };
        current.restore_warnings(&permit);
        let expected = expected.without_unsaved();
        if now
            && !p.enabled
            && !p.invalid
            && expected.reviewed == Some(Sha256::digest(original).into())
        {
            current.reviewed = expected.reviewed;
        }
        if current != expected || (!now && !current.due()) {
            let info = if current.paused || !current.enabled {
                status()?
            } else {
                current
            };
            let message = if now {
                let same_settings = Info {
                    checked: info.checked,
                    ..expected
                };
                if info.checked != expected.checked && info == same_settings {
                    "Another check record was detected. No scan ran. Use Check FileList settings, then Update Now."
                } else {
                    "FileList settings or content changed. No scan ran. Check FileList settings before retrying."
                }
            } else {
                "FileList already checked or changed"
            };
            return finish(info, false, message);
        }
        ensure!(
            !current.paused
                && ((current.enabled && (now || current.approved))
                    || (now && current.reviewed.is_some())),
            "Automatic update paused"
        );
        ensure!(
            claim.current() && !cancel(),
            "FileList lease lost or canceled"
        );
        #[cfg(windows)]
        hidden::existing_check(&root);
        let mut changes = walker(&root, body_text, &|| cancel() || claim.stopped(), baseline)?;
        ensure!(
            !cancel() && claim.current() && authorize(),
            "Update canceled or ownership changed"
        );
        warnings = Warnings::collect(std::mem::take(&mut changes.warnings))?;
        if !changes.retained.is_empty() {
            if let Some(old) = filelist_cache::preserved_kinds(&list, cancel) {
                for &(new, prior) in &changes.retained {
                    if let Some(&code) = old.get(prior) {
                        changes.kinds[new] = code;
                    }
                }
            }
        }
        let added = changes.added;
        let removed = changes.removed.len();
        if added == 0 && removed == 0 {
            claim.seal()?;
            revalidate_filelist_target(&target)?;
            ensure!(!cancel() && claim.current(), "Canceled");
            let digest = p.digest.unwrap_or_default();
            if warnings.is_empty() && p.enabled {
                write_marker(
                    &root.join(CHECK),
                    format!("FWCHECK1{digest}").as_bytes(),
                    || {
                        check_root_selection(&target)?;
                        revalidate_filelist_target(&target)?;
                        if cancel()
                            || !claim.current()
                            || !authorize()
                            || last_check(&root, &digest).ok() != Some(checked)
                        {
                            return Err(std::io::Error::other(
                                "FileList check canceled or changed",
                            ));
                        }
                        Ok(())
                    },
                )?;
            } else {
                check_root_selection(&target)?;
                revalidate_filelist_target(&target)?;
                ensure!(
                    !cancel()
                        && claim.current()
                        && authorize()
                        && last_check(&root, &digest).ok() == Some(checked),
                    "FileList check canceled or changed"
                );
            }
            let mut refreshed = false;
            let mut local_only = false;
            if !cancel() && !filelist_cache::current_kinds(&list, original, &changes.kinds, cancel)
            {
                let publication = filelist_cache::publish_inner(
                    &list,
                    original,
                    cancel,
                    None,
                    Some(&target.parent_identity),
                    &changes.kinds,
                );
                local_only = matches!(publication, Err(filelist_cache::CacheSkip::SharedStorage));
                refreshed = publication.is_ok() || local_only;
            }
            let mut message = if warnings.is_empty() {
                let mut message = "Checked — no changes".to_owned();
                if current.partial_at.is_some()
                    && fs::remove_file(permit.with_extension("partial")).is_err()
                {
                    message.push_str(" Could not clear previous FileList warnings.");
                }
                message
            } else {
                format!(
                    "Checked with {} warnings. {}",
                    warnings.len(),
                    warnings.summary(full)
                )
            };
            let unsaved = record_warnings(profile, &list, original, warnings, full, &mut message);
            if local_only {
                message.push_str(" · Local cache saved. Shared cache unavailable.");
            }
            let mut info = status()?;
            if let Some(report) = unsaved {
                report.attach(&mut info);
            }
            // A child can change without changing a single parent row.
            return finish(
                info,
                refreshed || changes.nested || references_child,
                &message,
            );
        }
        p.partial = !warnings.is_empty();
        let add_base = p.hierarchy_base.is_none() && (changes.nested || references_child);
        if add_base {
            p.hierarchy_base = baseline;
        }
        target.content = if p.enabled {
            p.render(&root, true, original, changes.body.as_bytes())?
        } else {
            let mut data = original[..original.len() - body.len()].to_vec();
            if add_base {
                p.append_base(&mut data)?;
                ensure!(
                    data.len() <= 4096 && data.len() + changes.body.len() <= LIMIT,
                    "FileList hierarchy header exceeds update limit"
                );
            }
            data.extend_from_slice(changes.body.as_bytes());
            data
        };
        scan_check = Some((p.digest.unwrap_or_default(), checked));
        reuse = Some(
            filelist_cache::prepare_reuse(&list, original, &changes, &|| {
                cancel() || claim.stopped()
            })
            .unwrap_or_default(),
        );
        target.kinds = changes.kinds;
        message = if warnings.is_empty() {
            format!("FileList updated (+{added}, −{removed})")
        } else {
            format!(
                "Updated with {} warnings (+{added}, −{removed}). {}",
                warnings.len(),
                warnings.summary(full)
            )
        };
    }
    if scan_check.is_none() {
        target.kinds = filelist_cache::preserved_kinds(&list, cancel).unwrap_or_default();
        ensure!(!cancel(), "Canceled");
    }
    let plan = FileListWritePlan {
        prior_cache: None,
        root: root.clone(),
        root_target: list.clone(),
        targets: vec![target],
        created_entries: 0, // Settings and automatic refresh use their own notices.
    };
    claim.seal()?;
    let report =
        execute_filelist_write_plan_with(&plan, cancel, &mut |target, bytes, phase, fp| {
            write_bytes_atomic_with_metadata_observed(
                &target.path,
                bytes,
                filelist_write_metadata(target, phase),
                |tmp| {
                    let committing = matches!(phase, FileListReplacementPhase::Commit);
                    if let Some((digest, checked)) = scan_check.as_ref().filter(|_| committing) {
                        // A replacement, like an unchanged scan, requires the
                        // same verified check record at publication time.
                        if last_check(&root, digest).ok() != Some(*checked) {
                            return Err(std::io::Error::other(
                                "FileList check record changed or unavailable",
                            ));
                        }
                    }
                    capture_prepared_filelist_target(target, tmp, phase, fp)?;
                    if committing
                        && (cancel() || !claim.current() || (scan_check.is_some() && !authorize()))
                    {
                        return Err(std::io::Error::other("Update canceled or lock lost"));
                    }
                    Ok(())
                },
            )
        });
    ensure!(
        report.status == FileListWriteStatus::Completed,
        "{}",
        report.summary()
    );
    let mut message = message;
    if activate && !cancel() {
        if let Err(error) = enable_local(profile, &root) {
            message = format!("FileList saved. Could not enable updates on this PC: {error}");
        }
    }
    let unsaved = record_warnings(
        profile,
        &list,
        &plan.targets[0].content,
        warnings,
        full,
        &mut message,
    );
    drop(claim);
    // Publication is best effort, after the transaction and outside the lease.
    if !cancel() {
        let target = &plan.targets[0];
        let _ = filelist_cache::publish_inner(
            &list,
            &target.content,
            cancel,
            reuse,
            Some(&target.parent_identity),
            &target.kinds,
        );
    }
    drop(plan);
    // Inspect also seeds the cache on eligible volumes, including for peers.
    let mut info = status()?;
    if let Some(report) = unsaved {
        report.attach(&mut info);
    }
    finish(info, true, &message)
}

// Pin the scan to the committed body while the lease still excludes peers.
// Cache publication can race another replacement or complete check.
struct PendingReport {
    modified: SystemTime,
    digest: Option<String>,
    checked: Option<SystemTime>,
    warnings: Warnings,
    full: bool,
    at: SystemTime,
}

impl PendingReport {
    fn attach(self, info: &mut Info) {
        if !info.paused
            && info.modified == Some(self.modified)
            && info.digest == self.digest
            && info.checked == self.checked
            && info.partial_at < Some(self.at)
        {
            info.retain_unsaved(self.warnings, self.full, self.at);
        }
    }
}

fn record_warnings(
    profile: &Path,
    list: &Path,
    content: &[u8],
    warnings: Warnings,
    full: bool,
    message: &mut String,
) -> Option<PendingReport> {
    if !warnings.is_empty() {
        if let Err(error) = save_warnings(profile, list, warnings.clone(), full) {
            message.push_str(&format!(" Could not save warning details: {error}"));
            let policy = Policy::parse(content);
            let checked = if policy.enabled {
                last_check(list.parent()?, policy.digest.as_deref().unwrap_or_default()).ok()?
            } else {
                None
            };
            return Some(PendingReport {
                modified: regular(list).ok()??.modified().ok()?,
                digest: policy.digest,
                checked,
                warnings,
                full,
                at: SystemTime::now(),
            });
        }
    }
    None
}

#[cfg(test)]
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
                    .is_some_and(|s| management_entry(s) || management_alias(root, s))
            {
                return true;
            }
            if path.parent() == Some(root)
                && path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("filelist.txt"))
            {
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
                || entries.len() >= filelist_cache::MAX_ROWS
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

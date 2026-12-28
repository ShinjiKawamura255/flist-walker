//! Shared, opt-in FileList maintenance. The root FileList header controls
//! the schedule on every PC. Only scan warnings are kept in the profile.
use super::*;
use crate::indexer::{filelist_cache, is_cache_list};
#[cfg(test)]
use anyhow::bail;
use anyhow::ensure;
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Read};
use std::time::Duration;

#[cfg(windows)]
mod hidden;
mod ignore;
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
use inspection::{inspect, last_check};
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
    // Snapshot plans have already preserved an enabled policy.
    if creation_enabled(&plan) == Some(true) {
        return Ok(plan);
    }
    creation_plan_cancellable(plan, Some(true), &|| false)
}

// The portable reader reconstructs canonical rows to verify its digest.
// Preserve comments, quoting and line endings in the original text only.
// Generated lists already match, so avoid a second body allocation for them.
pub(super) fn mirror_text<'a>(
    root: &Path,
    text: &'a [u8],
    cancel: &dyn Fn() -> bool,
) -> Result<Cow<'a, [u8]>> {
    let policy = Policy::parse(text);
    let body = if policy.offset == 0 {
        text.strip_prefix(BOM).unwrap_or(text)
    } else {
        &text[policy.offset..]
    };
    let mut canonical = None;
    let mut row = String::new();
    let mut offset = 0;
    for (i, raw) in std::str::from_utf8(body)?.split_inclusive('\n').enumerate() {
        if i % 1024 == 0 {
            ensure!(!cancel(), "Canceled");
        }
        row.clear();
        if let Some(line) = crate::indexer::filelist_reader::entry_line(raw) {
            let path = strip_wrapping_quotes(line);
            let normalized;
            let relative = if path.contains('\\') {
                normalized = path.replace('\\', "/");
                let checked = prior_relative(&normalized, root)?;
                // Preserve the exact bytes used for the text digest. Headerless
                // rows require native separators, configured rows allow either.
                if checked == normalized
                    && (policy.offset != 0 || filelist_cache::safe_relative(path))
                {
                    path
                } else {
                    checked
                }
            } else {
                prior_relative(path, root)?
            };
            append_path(&mut row, "", relative);
            row.push('\n');
        }
        if canonical.is_none() && row != raw {
            canonical = Some(body[..offset].to_vec());
        }
        if let Some(bytes) = &mut canonical {
            bytes.extend_from_slice(row.as_bytes());
            ensure!(bytes.len() <= LIMIT, "FileList.cache exceeds update limit");
        }
        offset += raw.len();
    }
    let data = if let Some(bytes) = canonical {
        Cow::Owned(policy.render(root, policy.enabled, text, &bytes)?)
    } else {
        Cow::Borrowed(if policy.offset == 0 { body } else { text })
    };
    // Text directives allow indentation and a final line without a newline.
    // Standalone verification requires every header row to begin with '#'
    // and the last directive to be separated from the reconstructed paths.
    let offset = Policy::parse(&data).offset;
    if offset > 0 {
        let header = std::str::from_utf8(&data[..offset])?.trim_start_matches('\u{feff}');
        if !header.ends_with('\n') || header.lines().any(|s| !s.starts_with('#')) {
            let mut normalized = Vec::with_capacity(data.len() + 1);
            for line in header.lines() {
                normalized.extend_from_slice(line.trim_start().as_bytes());
                normalized.push(b'\n');
            }
            normalized.extend_from_slice(&data[offset..]);
            return Ok(Cow::Owned(normalized));
        }
    }
    Ok(data)
}

pub(crate) fn creation_enabled(plan: &FileListWritePlan) -> Option<bool> {
    let target = plan
        .targets
        .iter()
        .find(|t| t.kind == FileListWriteTargetKind::Root)?;
    Some(Policy::parse(target.prior_text()).enabled)
}

pub(crate) fn set_creation_ignore(
    plan: &mut FileListWritePlan,
    rules: Option<&crate::ignore_list::IgnoreRules>,
    ignore_case: bool,
) -> Result<()> {
    let target = plan
        .targets
        .iter_mut()
        .find(|target| target.kind == FileListWriteTargetKind::Root)
        .context("Missing FileList target")?;
    target.creation_ignore = Some(ignore::encode(rules, ignore_case)?);
    Ok(())
}

type IgnoreFilter = (crate::query::CompiledIgnoreTerms, bool);

pub(super) fn creation_ignore(target: &FileListWriteTarget) -> Result<Option<IgnoreFilter>> {
    let policy = Policy::parse(target.prior_text());
    ensure!(
        !policy.invalid,
        "Fix invalid FileList settings before recreating the list"
    );
    ignore::decode(policy.ignore_rules.as_deref())
}

pub(crate) fn creation_plan_cancellable(
    mut plan: FileListWritePlan,
    change: Option<bool>,
    cancel: &impl Fn() -> bool,
) -> Result<FileListWritePlan> {
    let target = plan
        .targets
        .iter_mut()
        .find(|t| t.kind == FileListWriteTargetKind::Root)
        .context("Missing FileList target")?;
    plan.created_entries = apply_creation_policy(target, change, cancel)?;
    plan.stage_mirror(cancel)?;
    Ok(plan)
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

pub(super) fn apply_creation_policy(
    target: &mut FileListWriteTarget,
    change: Option<bool>,
    cancel: &impl Fn() -> bool,
) -> Result<usize> {
    let prior = target.prior_text();
    let mut policy = Policy::parse(prior);
    let prior = if prior.starts_with(BOM) { BOM } else { &[] };
    // A GUI recreation explicitly replaces the filter, including clearing
    // it. Snapshot writers without that choice retain the existing filter.
    if let Some(rules) = target.creation_ignore.take() {
        policy.ignore_rules = (!rules.is_empty()).then_some(rules);
    }
    let enabled = change.unwrap_or(policy.enabled);
    if !enabled
        && policy.ignore_rules.is_none()
        && (policy.invalid || (!policy.has_auto_update && policy.interval.is_none()))
    {
        return Ok(target.kinds.len());
    }
    ensure!(
        !policy.invalid,
        "Fix malformed FileList directives before enabling updates"
    );
    ensure!(!cancel(), "Canceled");
    policy.partial = target.partial;
    // Explicit recreation starts a fresh snapshot.
    policy.hierarchy_base = None;
    let root = target.path.parent().context("Missing FileList root")?;
    if target.generated.as_ref().is_some_and(|g| g.needs_filter) {
        let old = target.generated.take().unwrap();
        let mut text = String::new();
        target.generated = old
            .filter_managed(&target.path, &mut target.kinds, &mut text, cancel)?
            .map(std::sync::Arc::new);
        target.content = text.into_bytes();
    }
    if let Some(generated) = target.generated.as_mut() {
        let g = std::sync::Arc::get_mut(generated).context("FileList scratch is in use")?;
        let digest = enabled.then(|| g.digest.iter().map(|b| format!("{b:02x}")).collect());
        let header = policy.header(root, enabled, prior, g.size, digest)?;
        g.prepend(&header, cancel)?;
        target.content = header;
        return Ok(target.kinds.len());
    }
    // The plain-text fallback can exceed the managed limits while disabled.
    // Compact complete serialized rows and their kind hints in place.
    let body = &mut target.content;
    let mut read = 0;
    let mut written = 0;
    let mut entry_count = 0;
    for i in 0..target.kinds.len() {
        if i % 1024 == 0 {
            ensure!(!cancel(), "Canceled");
        }
        let start = read;
        let len = body[start..]
            .iter()
            .position(|&b| b == b'\n')
            .context("Incomplete FileList row")?;
        read += len + 1;
        let line = std::str::from_utf8(&body[start..start + len])?;
        if excluded(&target.path, line) {
            continue;
        }
        ensure!(
            policy::directive(line).is_none(),
            "Reserved directive in path"
        );
        ensure!(
            !enabled || entry_count < filelist_cache::MAX_ROWS,
            "Managed FileList exceeds row limit"
        );
        if start != written {
            body.copy_within(start..read, written);
            target.kinds[entry_count] = target.kinds[i];
        }
        written += len + 1;
        entry_count += 1;
    }
    ensure!(read == body.len(), "FileList row count mismatch");
    body.truncate(written);
    target.kinds.truncate(entry_count);
    let header = policy.header(root, enabled, prior, written, enabled.then(|| hash(body)))?;
    body.reserve_exact(header.len());
    body.splice(..0, header);
    Ok(entry_count)
}

pub(super) struct WriteClaims(Vec<Claim>);

impl WriteClaims {
    pub(super) fn current(&self) -> bool {
        self.0.iter().all(Claim::current)
    }
}

// A confirmed manual creation can update its parents once. Background
// updates never build ancestor targets, and no managed parent accepts edits.
pub(super) fn reserve_write(plan: &FileListWritePlan) -> Result<Option<WriteClaims>> {
    let mut roots = Vec::new();
    let mut lock_root = plan.mirror.is_some();
    for target in &plan.targets {
        let managed =
            Policy::parse(&target.content).enabled || Policy::parse(target.prior_text()).enabled;
        if target.kind == FileListWriteTargetKind::Root {
            lock_root |= managed;
        } else {
            ensure!(
                !managed,
                "Cannot append to an automatically maintained ancestor. Choose current root only"
            );
            if target.has_parent_pair() {
                let parent = target.path.parent().context("Missing ancestor")?;
                ensure!(
                    filelist_directory_identity(parent)? == target.parent_identity,
                    "Parent FileList root changed"
                );
                roots.push(parent);
            }
        }
    }
    if lock_root {
        roots.push(&plan.root);
    }
    if roots.is_empty() {
        return Ok(None);
    }
    let mut claims = Vec::with_capacity(roots.len());
    for root in roots {
        let mut claim = Claim::take(root)?.context(LOCK_BUSY)?;
        claim.seal()?;
        claims.push(claim);
    }
    Ok(Some(WriteClaims(claims)))
}

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Inspect,
    Review,
    AcceptCache { reviewed: Option<[u8; 32]> },
    Enable { reviewed: Option<[u8; 32]> },
    Disable { expected: Info },
    SetInterval { hours: u64, expected: Info },
    FullUpdate { expected: Info },
    Update { now: bool, expected: Info },
}
#[derive(Debug)]
pub(crate) struct Outcome {
    pub info: Info,
    pub refresh: bool,
    pub message: String,
}

pub(crate) fn receipt_path(profile: &Path, root: &Path) -> PathBuf {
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

#[cfg(test)]
pub(crate) fn run(
    path: &Path,
    profile: &Path,
    action: Action,
    cancel: &impl Fn() -> bool,
) -> Result<Outcome> {
    let root = path.parent().context("Missing root")?.canonicalize()?;
    run_inspected(path, Some(profile), action, Some(&root), cancel)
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
        Some(profile),
        action,
        Some(&root),
        cancel,
        |root, body, stop, _| walker(root, body, stop),
    )
}

pub(crate) fn run_inspected(
    path: &Path,
    profile: Option<&Path>,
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
        |root, body, stop, (base, ignore)| refresh::scan_mode(root, body, stop, full, base, ignore),
    )
}

fn run_checked(
    path: &Path,
    profile: Option<&Path>,
    action: Action,
    inspected: Option<&Path>,
    cancel: &impl Fn() -> bool,
    walker: impl FnOnce(
        &Path,
        &str,
        &dyn Fn() -> bool,
        (Option<SystemTime>, Option<IgnoreFilter>),
    ) -> Result<refresh::Changes>,
) -> Result<Outcome> {
    ensure!(!cancel(), "Canceled");
    let profile = profile.filter(|p| p.is_absolute());
    let root = path.parent().context("Missing root")?.canonicalize()?;
    // The menu may have been open across a symlink retarget. Bind the
    // operation to the same canonical root used by the inspected FileList.
    ensure!(
        matches!(action, Action::Inspect | Action::Review) || inspected == Some(root.as_path()),
        "FileList folder changed. Check the folder and its settings again"
    );
    let list = root.join(path.file_name().context("Missing FileList name")?);
    let standalone = is_cache_list(&list);
    ensure!(
        standalone
            || list
                .file_name()
                .unwrap()
                .eq_ignore_ascii_case("FileList.txt"),
        "Unexpected FileList name"
    );
    let receipt = profile.map(|profile| receipt_path(profile, &root));
    let status = || inspect(&root, &list, receipt.as_deref(), false, cancel);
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
            let info = inspect(&root, &list, receipt.as_deref(), true, cancel)?;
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
        _ => {}
    }
    // Only the explicit one-shot action can request removal of unverified rows.
    let mut full = matches!(action, Action::FullUpdate { .. });
    let action = match action {
        Action::FullUpdate { expected } => Action::Update {
            now: true,
            expected,
        },
        other => other,
    };
    if let Action::Update {
        now: false,
        ref expected,
    } = action
    {
        if !expected.due() {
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
    let list = if standalone {
        check_cache_root_selection(&requested, cancel)?;
        requested.clone()
    } else {
        preferred_root_filelist_write_target(&root)?
    };
    if list != requested {
        let id = |path: &Path| {
            file_system_object_identity(path, &regular(path)?.context("FileList removed")?)
        };
        ensure!(id(&list)? == id(&requested)?, "FileList selection changed");
    }
    let status = || inspect(&root, &list, receipt.as_deref(), false, cancel);
    let read = if standalone {
        TargetRead::Manual
    } else {
        TargetRead::Managed
    };
    let mut target = prepare_filelist_target(list.clone(), read, cancel)?;
    // Keep the original binary and its fingerprint for rollback and commit
    // validation. Only the decoded text participates in the policy and merge.
    let decoded = if standalone {
        let (text, kinds) =
            filelist_cache::standalone_snapshot(&list, &|| cancel() || claim.stopped())?;
        revalidate_filelist_target(&target)?;
        check_cache_root_selection(&list, cancel)?;
        target.kinds = kinds;
        Some(text)
    } else {
        None
    };
    let original = decoded
        .as_deref()
        .or(target.prior.bytes.as_deref())
        .context("FileList removed")?;
    // A queued action may predate the observation of a conflicting text
    // list. Bind acknowledgement to the verified logical cache, not just
    // to the folder or a displayed checkbox.
    let conflict = if standalone {
        inspection::source::recorded(receipt.as_deref())?
            .filter(|digest| filelist_cache::matches_content(original, *digest, cancel))
    } else {
        None
    };
    if let Action::AcceptCache { reviewed } = action {
        let digest = conflict.context("FileList changed. Check the settings again.")?;
        ensure!(
            reviewed == Some(digest),
            "Review the current FileList.cache before using it"
        );
        claim.seal()?;
        check_cache_root_selection(&list, cancel)?;
        revalidate_filelist_target(&target)?;
        ensure!(!cancel() && claim.current(), "Canceled");
        inspection::source::clear(receipt.as_deref(), digest)?;
        drop(decoded);
        drop(target);
        drop(claim);
        return finish(
            inspect(&root, &list, receipt.as_deref(), true, cancel)?,
            false,
            "Using the reviewed FileList.cache",
        );
    }
    if conflict.is_some() && !matches!(action, Action::Disable { .. }) {
        return finish(status()?, false, "Review FileList.cache before updating.");
    }
    let mut p = Policy::parse(original);
    let body = if p.offset == 0 {
        original.strip_prefix(BOM).unwrap_or(original)
    } else {
        &original[p.offset..]
    };
    let body_text = std::str::from_utf8(body)?;
    let enabling = matches!(action, Action::Enable { .. });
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
            references_child = (path.ends_with(".txt") || path.ends_with(".cache"))
                && path.rsplit_once(['/', '\\']).is_some_and(|(_, name)| {
                    crate::indexer::hierarchy_name_supported(Path::new(name))
                });
        }
        if enabling {
            paths += 1;
            ensure!(
                paths <= filelist_cache::MAX_ROWS,
                "Managed FileList exceeds row limit"
            );
        }
    }
    let mut mirror = TextMirror::capture(&target, &|| cancel() || claim.stopped())?;
    let mut expected_check = None;
    let message: String;
    let mut warnings = Warnings::default();
    let mut warning_at = None;
    let mut reuse = None;
    let updating = matches!(action, Action::Update { .. });
    if references_child && !updating {
        p.hierarchy_base = baseline;
    }
    if let Action::SetInterval { hours, expected } = action {
        ensure!(
            (1..=8760).contains(&hours),
            "Use an interval from 1h to 8760h"
        );
        ensure!(
            expected.enabled
                && !expected.paused
                && expected.resolved_root == root
                && expected.modified == target.prior.modified
                && expected.digest == p.digest
                && expected.partial == p.partial
                && expected.ignore_rules == p.ignore_rules
                && expected.hours == p.hours(&root)
                && p.matches(original),
            "FileList changed. Recheck the settings before saving."
        );
        let digest = p.digest.clone().context("Missing FileList digest")?;
        let checked = last_check(&root, &digest).map_err(anyhow::Error::msg)?;
        expected_check = Some((digest, checked));
        // A settings write advances mtime. Preserve a complete check of this
        // body and rebind only this PC's outstanding report to the new mtime.
        p.partial &= checked < target.prior.modified;
        let mut current = Info {
            resolved_root: root.clone(),
            modified: target.prior.modified,
            digest: p.digest.clone(),
            ignore_rules: p.ignore_rules.clone(),
            checked,
            ..Info::default()
        };
        current.restore_warnings(receipt.as_deref());
        current.restore_unsaved(&expected);
        warnings = current.warnings;
        warning_at = current.partial_at;
        full = current.full_scan;
        p.interval = Some(hours);
        // The body is unchanged and p.matches already verified its digest.
        target.content = p.header(&root, true, original, body.len(), p.digest.clone())?;
        target.content.extend_from_slice(body);
        message = "FileList update interval saved".into();
    } else if let Action::Disable { expected } = action {
        // Disabling must remain possible when a check record is unreadable
        // or the body was edited. In both cases require the inspected bytes.
        ensure!(
            expected.enabled
                && p.enabled
                && expected.ignore_rules == p.ignore_rules
                && expected.resolved_root == root
                && expected.modified == target.prior.modified
                && expected.digest == p.digest
                && expected.hours == p.hours(&root)
                && match expected.reviewed {
                    Some(reviewed) => reviewed == <[u8; 32]>::from(Sha256::digest(original)),
                    None => p.matches(original),
                },
            "FileList changed. Recheck the settings before saving."
        );
        target.content = p.render(&root, false, original, body)?;
        message = "FileList auto-update disabled".into();
    } else if let Action::Enable { reviewed } = action {
        ensure!(
            reviewed == Some(Sha256::digest(original).into()),
            "FileList changed. Check FileList settings and review the FileList again"
        );
        ensure!(
            !p.invalid,
            "Fix duplicate or malformed directives in the FileList"
        );
        target.content = p.render(&root, true, original, body)?;
        message = "FileList auto-update enabled".into();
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
            paused: p.invalid || (p.enabled && !p.matches(original)),
            hours: p.hours(&root),
            partial: p.partial,
            partial_at: None,
            saved_report: None,
            warnings: Warnings::default(),
            full_scan: false,
            problems: p.problems.clone(),
            // Inspection hides check records while disabled. Still verify
            // the actual marker again before committing a manual update.
            checked: if p.enabled { checked } else { None },
            check_error: None,
            modified: target.prior.modified,
            digest: p.digest.clone(),
            ignore_rules: p.ignore_rules.clone(),
            reviewed: None,
        };
        current.restore_warnings(receipt.as_deref());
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
            !current.paused && (current.enabled || (now && current.reviewed.is_some())),
            "Automatic update paused"
        );
        ensure!(
            claim.current() && !cancel(),
            "FileList lease lost or canceled"
        );
        #[cfg(windows)]
        hidden::existing_check(&root);
        let ignore = ignore::decode(p.ignore_rules.as_deref())?;
        let mut changes = walker(
            &root,
            body_text,
            &|| cancel() || claim.stopped(),
            (baseline, ignore),
        )?;
        ensure!(
            !cancel() && claim.current(),
            "Update canceled or ownership changed"
        );
        warnings = Warnings::collect(std::mem::take(&mut changes.warnings))?;
        if !changes.retained.is_empty() {
            if !standalone {
                target.kinds = filelist_cache::preserved_kinds(&list, cancel).unwrap_or_default();
            }
            for &(new, prior) in &changes.retained {
                if let Some(&code) = target.kinds.get(prior) {
                    changes.kinds[new] = code;
                }
            }
        }
        let added = changes.added;
        let removed = changes.removed.len();
        let same_rows = added == 0 && removed == 0;
        if same_rows && (!standalone || changes.kinds == target.kinds) {
            if let Some(pair) = &mut mirror {
                pair.stage(&target, original, &changes.kinds, &|| {
                    cancel() || claim.stopped()
                })?;
            }
            claim.seal()?;
            revalidate_filelist_target(&target)?;
            ensure!(!cancel() && claim.current(), "Canceled");
            let digest = p.digest.as_deref().unwrap_or_default();
            let mut refreshed = false;
            let mut local_only = false;
            let verify = || {
                check_root_selection(&target)?;
                revalidate_filelist_target(&target)?;
                if cancel() || !claim.current() || last_check(&root, digest).ok() != Some(checked) {
                    return Err(std::io::Error::other("FileList check canceled or changed"));
                }
                Ok(())
            };
            let finalize = || {
                if warnings.is_empty() && p.enabled {
                    write_marker(
                        &root.join(CHECK),
                        format!("FWCHECK1{digest}").as_bytes(),
                        verify,
                    )
                } else {
                    verify()
                }
            };
            let mirrored = mirror.is_some();
            if mirror.as_ref().map(|pair| pair.current()).transpose()? == Some(false) {
                refreshed =
                    filelist_cache::needs_kind_refresh(&list, original, &changes.kinds, cancel);
                let plan = FileListWritePlan {
                    root: root.clone(),
                    root_target: list.clone(),
                    targets: Vec::new(),
                    prior_cache: None,
                    mirror,
                    created_entries: 0,
                };
                commit_update(
                    &plan,
                    Some(&target),
                    &claim,
                    Some((digest, checked)),
                    cancel,
                    &finalize,
                )?;
                if let Some(pair) = plan.mirror {
                    pair.publish_local(&list, cancel);
                }
            } else {
                finalize()?;
            }
            if !standalone
                && !mirrored
                && !cancel()
                && !filelist_cache::current_kinds(&list, original, &changes.kinds, cancel)
            {
                let reload =
                    filelist_cache::needs_kind_refresh(&list, original, &changes.kinds, cancel);
                let publication = filelist_cache::publish_inner(
                    &list,
                    original,
                    cancel,
                    None,
                    Some(&target.parent_identity),
                    &changes.kinds,
                );
                local_only = matches!(publication, Err(filelist_cache::CacheSkip::SharedStorage));
                refreshed = reload && (publication.is_ok() || local_only);
            }
            let mut message = if warnings.is_empty() {
                let mut message = "Checked — no changes".to_owned();
                if current.partial_at.is_some()
                    && receipt.as_ref().is_some_and(|path| {
                        fs::remove_file(path.with_extension("partial")).is_err()
                    })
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
            let unsaved = record_warnings(profile, &list, p, warnings, full, None, &mut message);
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
        // The merger omits the body when only kinds changed. A standalone
        // list still needs a replacement to expose the corrected kinds.
        let updated = if same_rows {
            body
        } else {
            changes.body.as_bytes()
        };
        target.content = if p.enabled {
            p.render(&root, true, original, updated)?
        } else {
            let mut data = original[..original.len() - body.len()].to_vec();
            if add_base {
                p.append_base(&mut data)?;
                ensure!(
                    data.len() <= 4096 && data.len() + updated.len() <= LIMIT,
                    "FileList hierarchy header exceeds update limit"
                );
            }
            data.extend_from_slice(updated);
            data
        };
        expected_check = Some((p.digest.unwrap_or_default(), checked));
        if !standalone {
            reuse = Some(
                filelist_cache::prepare_reuse(&list, original, &changes, &|| {
                    cancel() || claim.stopped()
                })
                .unwrap_or_default(),
            );
        }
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
    if !updating && !standalone {
        target.kinds = filelist_cache::preserved_kinds(&list, cancel).unwrap_or_default();
        ensure!(!cancel(), "Canceled");
    }
    drop(decoded);
    let saved_policy = Policy::parse(&target.content);
    let mut plan = if standalone {
        standalone_update_plan(target, &|| cancel() || claim.stopped())?
    } else {
        FileListWritePlan {
            prior_cache: None,
            mirror,
            root: root.clone(),
            root_target: list.clone(),
            targets: vec![target],
            created_entries: 0, // Settings and automatic refresh use their own notices.
        }
    };
    if plan.mirror.is_some() {
        plan.stage_mirror_with_reuse(reuse.take(), &|| cancel() || claim.stopped())?;
    }
    claim.seal()?;
    commit_update(
        &plan,
        plan.mirror_source(),
        &claim,
        expected_check
            .as_ref()
            .map(|(digest, checked)| (digest.as_str(), *checked)),
        cancel,
        &|| Ok(()),
    )?;
    let mut message = message;
    if let Some(digest) = conflict {
        if inspection::source::clear(receipt.as_deref(), digest).is_err() {
            message.push_str(" Could not clear the previous cache warning.");
        }
    }
    let unsaved = record_warnings(
        profile,
        &list,
        saved_policy,
        warnings,
        full,
        warning_at,
        &mut message,
    );
    drop(claim);
    // Publication is best effort, after the transaction and outside the lease.
    if !cancel() {
        if let Some(mirror) = &plan.mirror {
            mirror.publish_local(&list, cancel);
        } else if !standalone {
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
    }
    drop(plan);
    // Inspect also seeds the cache on eligible volumes, including for peers.
    let mut info = status()?;
    if let Some(report) = unsaved {
        report.attach(&mut info);
    }
    finish(info, true, &message)
}

fn commit_update(
    plan: &FileListWritePlan,
    mirror_source: Option<&FileListWriteTarget>,
    claim: &Claim,
    expected_check: Option<(&str, Option<SystemTime>)>,
    cancel: &dyn Fn() -> bool,
    finalize: &dyn Fn() -> std::io::Result<()>,
) -> Result<()> {
    let report = execute_and_finalize(
        plan,
        cancel,
        &mut |target, bytes, phase, fp| {
            write_filelist_target_guarded(
                target,
                bytes,
                phase,
                fp,
                mirror_source,
                || {
                    if cancel() {
                        Err(std::io::Error::other(ReplacementCanceled))
                    } else {
                        Ok(())
                    }
                },
                || {
                    if let Some((digest, checked)) = expected_check {
                        // A replacement, like an unchanged scan, requires the
                        // same verified check record at publication time.
                        if last_check(&plan.root, digest).ok() != Some(checked) {
                            return Err(std::io::Error::other(
                                "FileList check record changed or unavailable",
                            ));
                        }
                    }
                    if cancel() || !claim.current() {
                        return Err(std::io::Error::other("Update canceled or lock lost"));
                    }
                    Ok(())
                },
            )
        },
        &|_| finalize(),
    );
    ensure!(
        report.status == FileListWriteStatus::Completed,
        "{}",
        report.summary()
    );
    Ok(())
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
    profile: Option<&Path>,
    list: &Path,
    policy: Policy,
    warnings: Warnings,
    full: bool,
    previous_at: Option<SystemTime>,
    message: &mut String,
) -> Option<PendingReport> {
    if !warnings.is_empty() {
        let at = previous_at.unwrap_or_else(SystemTime::now);
        if let Err(error) = profile
            .context("Settings unavailable")
            .and_then(|profile| local::save_warnings_at(profile, list, &warnings, full, at))
        {
            message.push_str(&format!(" Could not save warning details: {error}"));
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
                at,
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

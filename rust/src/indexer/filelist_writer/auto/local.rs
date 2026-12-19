//! Per-profile preferences and receipts. A partial scan never advances the
//! shared complete-check marker or discloses unreadable path names to peers.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Warning {
    pub path: String,
    pub reason: String,
}

impl Warning {
    pub(crate) fn valid(&self) -> bool {
        !self.path.is_empty()
            && self.path.len() <= 4096
            && self.reason.len() <= 512
            && !self.path.contains(['\0', '\n', '\r', '\\'])
            && self.path.split('/').all(|s| !matches!(s, "" | "." | ".."))
            && Path::new(&self.path)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
    }
}

fn read<T: serde::de::DeserializeOwned>(path: &Path, limit: u64) -> Result<Option<T>> {
    let Some(meta) = regular(path)? else {
        return Ok(None);
    };
    ensure!(meta.len() <= limit, "Oversized local FileList setting");
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Oversized local FileList setting"
    );
    Ok(Some(serde_json::from_slice(&bytes)?))
}

fn write(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    fs::create_dir_all(path.parent().context("Missing profile directory")?)?;
    crate::fs_atomic::write_bytes_atomic(path, &serde_json::to_vec(value)?)?;
    Ok(())
}

pub(super) fn hours(permit: &Path, p: &Policy, root: &Path) -> Result<u64> {
    let hours =
        read(&permit.with_extension("hours"), 1024 * 1024)?.unwrap_or_else(|| p.hours(root));
    ensure!((1..=8760).contains(&hours), "Invalid local interval");
    Ok(hours)
}

pub(super) fn save_hours(permit: &Path, hours: u64) -> Result<()> {
    write(&permit.with_extension("hours"), &hours)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    modified: SystemTime,
    digest: Option<String>,
    at: SystemTime,
    warnings: Vec<Warning>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<(String, String)>,
    #[serde(default)]
    full: bool,
}

pub(crate) fn save_warnings(
    profile: &Path,
    list: &Path,
    warnings: Warnings,
    full: bool,
) -> Result<()> {
    let root = list.parent().context("Missing root")?;
    let mut prefix = Vec::new();
    let file = fs::File::open(list)?;
    let modified = file.metadata()?.modified()?;
    file.take(4100).read_to_end(&mut prefix)?;
    let digest = Policy::parse(&prefix).digest;
    // Keep small receipts compatible. Path validation excludes newlines.
    let mut legacy = Vec::new();
    let mut groups = Vec::new();
    if warnings.len() <= 64 {
        legacy.extend(warnings.rows().map(|(path, reason)| Warning {
            path: path.into(),
            reason: reason.into(),
        }));
    } else {
        for i in 0..warnings.group_count() {
            let (reason, range) = warnings.group(i);
            let mut paths = String::new();
            for n in range {
                paths.push_str(warnings.path(n));
                paths.push('\n');
            }
            groups.push((reason.to_owned(), paths));
        }
    }
    write(
        &permit_path(profile, root).with_extension("partial"),
        &Receipt {
            modified,
            digest,
            at: SystemTime::now(),
            warnings: legacy,
            groups,
            full,
        },
    )
}

pub(super) fn restore(permit: &Path, info: &mut Info) -> Result<()> {
    let Some(r) = read::<Receipt>(
        &permit.with_extension("partial"),
        (MAX_WARNING_BYTES + 4096) as u64,
    )?
    else {
        return Ok(());
    };
    ensure!(
        r.warnings.is_empty() || r.groups.is_empty(),
        "Ambiguous warning receipt"
    );
    let mut rows = r.warnings;
    let mut remaining = MAX_WARNING_BYTES;
    for (reason, paths) in r.groups {
        ensure!(
            reason.len() <= 512 && paths.ends_with('\n'),
            "Invalid warning group"
        );
        for path in paths.split_terminator('\n') {
            ensure!(
                rows.len() < MAX_WARNINGS && path.len() <= 4096,
                WARNING_LIMIT
            );
            remaining = remaining
                .checked_sub(path.len() + reason.len() + 64)
                .context(WARNING_LIMIT)?;
            rows.push(Warning {
                path: path.to_owned(),
                reason: reason.clone(),
            });
        }
    }
    let warnings = Warnings::collect(rows)?;
    if Some(r.modified) == info.modified
        && r.digest == info.digest
        && info.checked.is_none_or(|t| t < r.at)
    {
        info.partial_at = Some(r.at);
        info.warnings = warnings;
        info.full_scan = r.full;
    }
    Ok(())
}

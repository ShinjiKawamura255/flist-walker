//! Per-profile preferences and receipts. A partial scan never advances the
//! shared complete-check marker or discloses unreadable path names to peers.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Warning {
    pub path: String,
    pub reason: String,
}

pub(crate) const MAX_WARNINGS: usize = 64;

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

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let Some(meta) = regular(path)? else {
        return Ok(None);
    };
    const LIMIT: u64 = 1024 * 1024;
    ensure!(meta.len() <= LIMIT, "Oversized local FileList setting");
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= LIMIT,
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
    let hours = read(&permit.with_extension("hours"))?.unwrap_or_else(|| p.hours(root));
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
}

pub(crate) fn save_warnings(profile: &Path, list: &Path, warnings: Vec<Warning>) -> Result<()> {
    let root = list.parent().context("Missing root")?;
    let mut prefix = Vec::new();
    let file = fs::File::open(list)?;
    let modified = file.metadata()?.modified()?;
    file.take(4100).read_to_end(&mut prefix)?;
    let digest = Policy::parse(&prefix).digest;
    write(
        &permit_path(profile, root).with_extension("partial"),
        &Receipt {
            modified,
            digest,
            at: SystemTime::now(),
            warnings,
        },
    )
}

pub(super) fn restore(permit: &Path, info: &mut Info) -> Result<()> {
    let Some(r) = read::<Receipt>(&permit.with_extension("partial"))? else {
        return Ok(());
    };
    ensure!(
        r.warnings.len() <= MAX_WARNINGS && r.warnings.iter().all(Warning::valid),
        "Invalid partial FileList receipt"
    );
    if Some(r.modified) == info.modified
        && r.digest == info.digest
        && info.checked.is_none_or(|t| t < r.at)
    {
        info.partial_at = Some(r.at);
        info.warnings = r.warnings;
    }
    Ok(())
}

//! A discrepancy belongs to one observed cache version. A new PC or a
//! different list requires no local permission to use shared settings.
use super::*;

pub(super) const STALE: &str = "FileList.cache differs from the last FileList.txt seen here.";

pub(in super::super) fn recorded(receipt: Option<&Path>) -> Result<Option<[u8; 32]>> {
    let Some(path) = receipt.map(|p| p.with_extension("conflict")) else {
        return Ok(None);
    };
    let Some(meta) = regular(&path)? else {
        return Ok(None);
    };
    ensure!(meta.len() == 32, "Invalid FileList conflict record");
    let mut digest = [0; 32];
    fs::File::open(path)?.read_exact(&mut digest)?;
    Ok(Some(digest))
}

pub(in super::super) fn clear(receipt: Option<&Path>, digest: [u8; 32]) -> Result<()> {
    if let Some(path) = receipt {
        if recorded(receipt)? == Some(digest) {
            fs::remove_file(path.with_extension("conflict"))?;
        }
    }
    Ok(())
}

pub(super) enum Observation {
    None,
    Text {
        digest: [u8; 32],
        policy: Box<Policy>,
        pair: Option<filelist_cache::PairCheck>,
        aligned: bool,
    },
    Cache {
        recorded: [u8; 32],
        stale: bool,
    },
}

impl Observation {
    pub(super) fn start(
        path: &Path,
        len: usize,
        receipt: Option<&Path>,
        cancel: &impl Fn() -> bool,
    ) -> Result<Self> {
        if receipt.is_none() {
            return Ok(Self::None);
        }
        if is_cache_list(path) {
            return Ok(match recorded(receipt)? {
                Some(recorded) => Self::Cache {
                    recorded,
                    stale: false,
                },
                None => Self::None,
            });
        }
        // The directory alone can flag a disagreement. It never authorizes
        // a cache-based scan: that requires verifying the frames and body.
        let cache = path.with_file_name(filelist_cache::CACHE_NAME);
        let Ok(snapshot) = filelist_cache::standalone_inspection(&cache, cancel, |_| false) else {
            ensure!(!cancel(), "Canceled");
            return Ok(Self::None);
        };
        let policy = Box::new(Policy::parse(&snapshot.header));
        let pair = if !policy.enabled && !policy.invalid && (4101..=LIMIT).contains(&len) {
            filelist_cache::verified_pair(path, len, &snapshot)
        } else {
            None
        };
        Ok(Self::Text {
            digest: snapshot.text,
            policy,
            pair,
            aligned: false,
        })
    }

    // Large disabled pairs have no BodySHA256. Only a generation-bound
    // comparison with this exact cache directory can replace the source read.
    pub(super) fn verified_inactive(&mut self) -> Option<Policy> {
        if let Self::Text {
            pair: Some(pair),
            policy,
            aligned,
            ..
        } = self
        {
            if pair.verified() {
                *aligned = true;
                return Some(std::mem::take(policy.as_mut()));
            }
        }
        None
    }

    pub(super) fn check_cache(&mut self, digest: [u8; 32]) -> bool {
        if let Self::Cache { recorded, stale } = self {
            *stale = *recorded == digest;
            return *stale;
        }
        false
    }

    // When verified body hashes and settings agree we need no extra pass
    // through the text. A disabled list may have no body hash at all.
    pub(super) fn decided(&mut self, text: &Policy, verified: bool) -> bool {
        let Self::Text {
            policy, aligned, ..
        } = self
        else {
            return true;
        };
        if text.invalid
            || policy.invalid
            || text.enabled != policy.enabled
            || text.interval != policy.interval
            || text.partial != policy.partial
            || text.hierarchy_base != policy.hierarchy_base
            || text.ignore_rules != policy.ignore_rules
            || (text.enabled && !verified)
        {
            return true;
        }
        *aligned = text.enabled && text.digest == policy.digest;
        *aligned
    }

    pub(super) fn compare(
        &mut self,
        path: &Path,
        text: &[u8],
        cancel: &impl Fn() -> bool,
    ) -> Result<()> {
        if let Self::Text {
            digest,
            aligned,
            pair,
            policy,
        } = self
        {
            let matches = |data: &[u8]| filelist_cache::matches_content(data, *digest, cancel);
            let mut same_header = true;
            *aligned = matches(text);
            if !*aligned {
                ensure!(!cancel(), "Canceled");
                // A synchronized cache normalizes comments and quoted paths.
                if let Ok(data) = mirror_text(path.parent().context("Missing root")?, text, cancel)
                {
                    *aligned = data.as_ref() != text && matches(&data);
                    same_header =
                        text.get(..Policy::parse(text).offset) == data.get(..policy.offset);
                }
            }
            ensure!(!cancel(), "Canceled");
            if *aligned && same_header {
                if let Some(pair) = pair {
                    pair.remember();
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(self, info: &mut Info, receipt: Option<&Path>) -> Result<()> {
        match self {
            Self::Cache { stale: true, .. } => {
                info.paused = true;
                info.problems.push(Problem {
                    line: None, text: String::new(), reason: STALE,
                    fix: "Restore FileList.txt and choose Refresh Index to keep its edits. To use the cached entries, review them and then open File List...",
                    error: true,
                });
            }
            Self::Text {
                digest,
                aligned: true,
                ..
            } => clear(receipt, digest)?,
            Self::Text {
                digest,
                aligned: false,
                ..
            } if recorded(receipt)? != Some(digest) => {
                let path = receipt
                    .context("Missing settings folder")?
                    .with_extension("conflict");
                fs::create_dir_all(path.parent().context("Missing profile directory")?)?;
                crate::fs_atomic::write_bytes_atomic(&path, &digest)?;
            }
            _ => {}
        }
        Ok(())
    }
}

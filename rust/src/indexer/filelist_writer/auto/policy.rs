use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Problem {
    pub line: Option<usize>,
    pub text: String,
    pub reason: &'static str,
    pub fix: &'static str,
    pub error: bool,
}

#[derive(Default, Debug)]
pub(super) struct Policy {
    pub enabled: bool,
    pub has_auto_update: bool,
    pub partial: bool,
    pub hierarchy_base: Option<SystemTime>,
    pub interval: Option<u64>,
    pub digest: Option<String>,
    pub ignore_rules: Option<String>,
    pub offset: usize,
    extra: String,
    pub invalid: bool,
    pub problems: Vec<Problem>,
}

pub(super) fn directive(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let (prefix, rest) = line.split_at_checked("#@FlistWalker".len())?;
    (prefix.eq_ignore_ascii_case("#@FlistWalker")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace)))
    .then(|| rest.trim())
}

impl Policy {
    fn problem(
        &mut self,
        n: usize,
        text: &str,
        reason: &'static str,
        fix: &'static str,
        error: bool,
    ) {
        self.invalid |= error;
        self.problems.push(Problem {
            line: Some(n),
            text: text.to_owned(),
            reason,
            fix,
            error,
        });
    }

    pub(super) fn parse(bytes: &[u8]) -> Self {
        let mut p = Self::default();
        let mut seen = [false; 6];
        let data = bytes.strip_prefix(BOM).unwrap_or(bytes);
        let bom = bytes.len() - data.len();
        // Keep the inspection bounded even for a single very long first row.
        for (i, raw) in data[..data.len().min(4100)]
            .split_inclusive(|b| *b == b'\n')
            .enumerate()
        {
            let n = i + 1;
            let line = String::from_utf8_lossy(raw);
            let Some(setting) = directive(&line) else {
                break;
            };
            p.offset += raw.len();
            if p.offset + bom > 4096 {
                p.problem(
                    n,
                    "",
                    "The settings header exceeds 4096 bytes.",
                    "Shorten the header.",
                    true,
                );
                break;
            }
            if matches!(line, std::borrow::Cow::Owned(_)) || line.contains('\0') {
                p.problem(
                    n,
                    "",
                    "Invalid settings text.",
                    "Save the FileList as UTF-8 without NUL bytes.",
                    true,
                );
                break;
            }
            let original = line.as_ref();
            let line = original.trim_end_matches(['\r', '\n']);
            let Some((key, value)) = setting.split_once('=') else {
                p.problem(
                    n,
                    line,
                    "Missing '=' in a setting.",
                    "Use #@FlistWalker UpdateInterval=1h.",
                    true,
                );
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            let Some(index) = [
                "AutoUpdate",
                "UpdateInterval",
                "BodySHA256",
                "Partial",
                "HierarchyBase",
                "IgnoreRules",
            ]
            .iter()
            .position(|s| s.eq_ignore_ascii_case(key)) else {
                if key.is_empty() {
                    p.problem(
                        n,
                        line,
                        "Missing setting name.",
                        "Use AutoUpdate or UpdateInterval.",
                        true,
                    );
                } else {
                    p.problem(
                        n,
                        line,
                        "Unknown setting. This line is ignored.",
                        "Check the spelling of AutoUpdate, UpdateInterval or BodySHA256.",
                        false,
                    );
                    p.extra.push_str(original);
                    if !original.ends_with('\n') {
                        p.extra.push('\n');
                    }
                }
                continue;
            };
            if std::mem::replace(&mut seen[index], true) {
                p.problem(
                    n,
                    line,
                    "Duplicate setting.",
                    "Keep one line per setting.",
                    true,
                );
                continue;
            }
            match index {
                5 if ignore::valid(value) => p.ignore_rules = Some(value.to_owned()),
                5 => p.problem(
                    n,
                    "",
                    "Invalid IgnoreRules setting.",
                    "Repair the IgnoreRules line. Removing it clears the saved filter.",
                    true,
                ),
                0 if value.eq_ignore_ascii_case("true") => p.enabled = true,
                0 if value.eq_ignore_ascii_case("false") => (),
                0 => p.problem(
                    n,
                    line,
                    "Invalid AutoUpdate value.",
                    "Use AutoUpdate=true or AutoUpdate=false.",
                    true,
                ),
                1 => {
                    p.interval = value
                        .strip_suffix(['h', 'H'])
                        .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|v| v.parse().ok())
                        .filter(|v| (1..=8760).contains(v));
                    if p.interval.is_none() {
                        p.problem(
                            n,
                            line,
                            "Invalid UpdateInterval.",
                            "Use 1h to 8760h, for example UpdateInterval=6h.",
                            true,
                        );
                    }
                }
                4 => {
                    p.hierarchy_base = value.parse::<u64>().ok().and_then(|ns| {
                        SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(ns))
                    });
                    if p.hierarchy_base.is_none() {
                        p.problem(
                            n,
                            line,
                            "Invalid HierarchyBase.",
                            "Review the FileList header.",
                            true,
                        );
                    }
                }
                3 if value.eq_ignore_ascii_case("true") => p.partial = true,
                3 => p.problem(
                    n,
                    line,
                    "Invalid partial update marker.",
                    "Review the FileList header.",
                    true,
                ),
                _ if value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    p.digest = Some(value.to_ascii_lowercase())
                }
                _ => p.problem(
                    n,
                    line,
                    "Invalid BodySHA256.",
                    "Remove this line and review the list before resuming.",
                    true,
                ),
            }
        }
        if p.offset > 0 {
            p.offset += bom;
        }
        p.has_auto_update = seen[0];
        p.enabled &= !p.invalid;
        p
    }

    pub(super) fn baseline(&self, modified: Option<SystemTime>) -> Option<SystemTime> {
        modified.map(|saved| self.hierarchy_base.map_or(saved, |base| base.min(saved)))
    }

    pub(super) fn append_base(&self, data: &mut Vec<u8>) -> Result<()> {
        if let Some(base) = self.hierarchy_base {
            let ns = u64::try_from(base.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos())?;
            data.extend(format!("{PREFIX}HierarchyBase={ns}\n").bytes());
        }
        Ok(())
    }

    pub(super) fn hours(&self, root: &Path) -> u64 {
        self.interval.unwrap_or_else(|| location::hours(root))
    }
    pub(super) fn matches(&self, data: &[u8]) -> bool {
        self.enabled
            && self
                .digest
                .as_ref()
                .is_some_and(|d| *d == hash(&data[self.offset..]))
    }

    pub(super) fn render(
        &self,
        root: &Path,
        enabled: bool,
        original: &[u8],
        body: &[u8],
    ) -> Result<Vec<u8>> {
        let mut data = self.header(
            root,
            enabled,
            original,
            body.len(),
            enabled.then(|| hash(body)),
        )?;
        data.extend(body);
        Ok(data)
    }
    pub(super) fn header(
        &self,
        root: &Path,
        enabled: bool,
        original: &[u8],
        len: usize,
        digest: Option<String>,
    ) -> Result<Vec<u8>> {
        let mut data = if original.starts_with(BOM) {
            BOM.to_vec()
        } else {
            Vec::new()
        };
        data.extend(
            format!(
                "{PREFIX}AutoUpdate={enabled}\n{PREFIX}UpdateInterval={}h\n",
                self.hours(root)
            )
            .bytes(),
        );
        if let Some(digest) = digest {
            data.extend(format!("{PREFIX}BodySHA256={digest}\n").bytes());
        }
        if self.partial {
            data.extend_from_slice(b"#@FlistWalker Partial=true\n");
        }
        self.append_base(&mut data)?;
        if let Some(rules) = &self.ignore_rules {
            data.extend(format!("{PREFIX}IgnoreRules={rules}\n").bytes());
            ensure!(
                data.len() + self.extra.len() <= 4096,
                "FileList settings exceed 4096 bytes. Reduce the Ignore List and retry."
            );
        }
        data.extend(self.extra.as_bytes());
        ensure!(
            data.len() <= 4096,
            "Generated FileList header exceeds 4096 bytes"
        );
        ensure!(
            !enabled || data.len() + len <= LIMIT,
            "Managed FileList exceeds 512 MiB"
        );
        Ok(data)
    }
}

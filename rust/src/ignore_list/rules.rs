//! V2 is deliberately separate from the whitespace/token grammar used by V1.
use super::{load_ignore_terms_from_current_exe_result, load_ignore_terms_from_path_result};
use anyhow::{bail, Context, Result};
use regex::{RegexSet, RegexSetBuilder};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FILE: &str = ".flistwalkerignore";
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_RULES: usize = 4096;

#[cfg(test)]
thread_local! {
    static REGEX_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug)]
struct LegacyReadError;

impl std::fmt::Display for LegacyReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("failed to read ignore file (V1)")
    }
}

#[derive(Clone, Default, Debug)]
pub(crate) enum IgnoreSource {
    #[default]
    Auto,
    Explicit {
        path: PathBuf,
        v2: bool,
    },
}

#[derive(Debug)]
enum NameRule {
    Exact(String),
    Star(String, String),
}

impl NameRule {
    fn matches(&self, leaf: &[u8], fold: bool) -> bool {
        let eq = |text: &[u8], rule: &str| {
            if fold {
                text.eq_ignore_ascii_case(rule.as_bytes())
            } else {
                text == rule.as_bytes()
            }
        };
        match self {
            Self::Exact(name) => eq(leaf, name),
            Self::Star(start, end) => {
                leaf.len() >= start.len() + end.len()
                    && eq(&leaf[..start.len()], start)
                    && eq(&leaf[leaf.len() - end.len()..], end)
            }
        }
    }
}

#[derive(Debug)]
enum FileNames {
    Literals {
        names: Box<[String]>,
        tails: Option<Box<[u64]>>,
    },
    Globs(Box<[NameRule]>),
}

#[derive(Debug)]
pub(crate) struct Patterns {
    file_names: Option<FileNames>,
    sensitive: RegexSet,
    insensitive: RegexSet,
    // Each directory rule emits both a path prefix and a directory-only suffix.
    directory_only: Vec<bool>,
    has_directories: bool,
}

impl Patterns {
    fn file_names(lines: &[(String, bool)]) -> Option<FileNames> {
        // Both the parser and IPC supply regexes. Recognize only the exact
        // escaping produced by List::add. A single star between two
        // literal strings can never cross a component boundary.
        if lines.len() > 8 {
            return None;
        }
        let literal = |s: &str| {
            let name = s.replace('\\', "");
            (!name.contains('/') && regex::escape(&name) == s).then_some(name)
        };
        let mut names = Vec::new();
        let mut globs = Vec::new();
        for (s, dir) in lines {
            let body = s.strip_prefix("(?:^|/)")?.strip_suffix('$')?;
            if *dir || body.is_empty() || body.len() > 256 || !body.is_ascii() {
                return None;
            }
            if let Some((start, end)) = body.split_once("[^/]*") {
                globs.push(NameRule::Star(literal(start)?, literal(end)?));
            } else {
                names.push(literal(body)?);
            }
        }
        if !globs.is_empty() {
            globs.extend(names.into_iter().map(NameRule::Exact));
            return Some(FileNames::Globs(globs.into_boxed_slice()));
        }
        let names = names.into_boxed_slice();
        let tails = names
            .iter()
            .map(|name| name.as_bytes().last_chunk().map(Self::tail_key))
            .collect();
        Some(FileNames::Literals { names, tails })
    }

    pub(crate) fn compile(lines: &[(String, bool)]) -> Result<Option<Arc<Self>>> {
        if lines.is_empty() {
            return Ok(None);
        }
        let compile = |fold: bool| {
            RegexSetBuilder::new(lines.iter().map(|(p, _)| p))
                .case_insensitive(fold)
                .dot_matches_new_line(true)
                .build()
                .context("Ignore List patterns exceed the matcher limit")
        };
        Ok(Some(Arc::new(Self {
            file_names: Self::file_names(lines),
            sensitive: compile(false)?,
            insensitive: compile(true)?,
            has_directories: lines.iter().any(|(_, dir)| *dir),
            directory_only: lines.iter().map(|(_, dir)| *dir).collect(),
        })))
    }

    // Unanchored file rules cannot inspect the parent. Ask the caller
    // for the name only if every rule has this property.
    pub(crate) fn matches_glob_name<'a>(
        &self,
        fold: bool,
        leaf: impl FnOnce() -> Option<&'a [u8]>,
    ) -> Option<bool> {
        let FileNames::Globs(rules) = self.file_names.as_ref()? else {
            return None;
        };
        let raw = leaf()?;
        if raw.is_ascii() {
            return Some(rules.iter().any(|r| r.matches(raw, fold)));
        }
        // Use the original Unicode matcher. Invalid native bytes must
        // go through the normal lossy display conversion.
        let name = std::str::from_utf8(raw).ok()?;
        Some(self.matches(name, fold, || false))
    }

    pub(crate) fn matches(&self, path: &str, fold: bool, is_dir: impl FnOnce() -> bool) -> bool {
        #[cfg(test)]
        REGEX_SCANS.set(REGEX_SCANS.get() + 1);
        let set = if fold {
            &self.insensitive
        } else {
            &self.sensitive
        };
        // Most paths miss. Only collect matching rule IDs when we
        // actually have to distinguish directory-only patterns.
        if !set.is_match(path) {
            return false;
        }
        if !self.has_directories {
            return true;
        }
        set.matches(path).iter().any(|i| !self.directory_only[i]) || is_dir()
    }

    // Discard the ASCII case bit for a negative test only. Collisions
    // (including punctuation) still go through the normal comparison.
    fn tail_key(bytes: &[u8; 8]) -> u64 {
        u64::from_ne_bytes(*bytes) | 0x2020_2020_2020_2020
    }

    pub(crate) fn misses_literal_names(&self, path: &Path, fold: bool) -> bool {
        let Some(FileNames::Literals { names, tails }) = &self.file_names else {
            return false;
        };
        // Relativizing can remove the entire name, but cannot introduce a
        // match for a different final component. Leave trailing separators,
        // dot components, Unicode folding and namespace rewrites to display.
        let raw = path.as_os_str().as_encoded_bytes();
        // When every literal has at least eight bytes, an intact ASCII
        // suffix of the final component must match one of their tails.
        // Relativizing can remove the entire name, never change its end.
        if let (Some(tails), Some(word)) = (tails, raw.last_chunk::<8>()) {
            if word.is_ascii()
                && !word.contains(&b'/')
                && !word.contains(&b'\\')
                && !tails.contains(&Self::tail_key(word))
            {
                return true;
            }
        }
        let leaf = raw
            .rsplit(|c| matches!(c, b'/' | b'\\'))
            .next()
            .unwrap_or_default();
        if leaf.is_empty() || matches!(leaf, b"." | b"..") || !leaf.is_ascii() {
            return false;
        }
        #[cfg(windows)]
        if leaf.contains(&b':') || raw.strip_prefix(br"\\?\").unwrap_or(raw).contains(&b'?') {
            return false;
        }
        !names.iter().any(|name| {
            if fold {
                leaf.eq_ignore_ascii_case(name.as_bytes())
            } else {
                leaf == name.as_bytes()
            }
        })
    }

    pub(crate) fn has_directories(&self) -> bool {
        self.has_directories
    }

    pub(crate) fn lines(&self) -> Vec<(String, bool)> {
        self.sensitive
            .patterns()
            .iter()
            .cloned()
            .zip(self.directory_only.iter().copied())
            .collect()
    }

    pub(crate) fn needs_kind(&self, path: &str) -> bool {
        self.insensitive.is_match(path)
            && self
                .insensitive
                .matches(path)
                .iter()
                .any(|i| self.directory_only[i])
    }
}

// The worker mailbox owns this set during indexing. Only committed
// snapshots retain it afterwards, so eviction uses the tab reclaimer.
pub(crate) type DirectoryProbes = std::sync::Mutex<std::collections::BTreeSet<PathBuf>>;

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct IgnoreRules {
    pub(crate) legacy: Vec<String>,
    #[serde(with = "wire_patterns")]
    pub(crate) patterns: Option<Arc<Patterns>>,
    #[serde(skip)]
    pub(crate) root: Option<PathBuf>,
    // Only positive directory probes for untyped rows. This belongs to a
    // single GUI index generation and is never serialized or persisted.
    #[serde(skip)]
    pub(crate) probed_dirs: std::sync::Weak<DirectoryProbes>,
    global_count: usize,
    root_count: usize,
    independent: bool,
    pub(crate) error: Option<String>,
    pub(crate) unavailable: bool,
}

impl From<Vec<String>> for IgnoreRules {
    fn from(legacy: Vec<String>) -> Self {
        Self {
            legacy,
            ..Self::default()
        }
    }
}

impl IgnoreRules {
    pub(crate) fn for_new_index(&self) -> Self {
        Self {
            probed_dirs: Default::default(),
            ..self.clone()
        }
    }

    pub(crate) fn record_dir(&self, path: PathBuf) {
        // One bounded tree operation per lock. Never probe the filesystem,
        // clone a path or hold the lock across a batch while rendering.
        if let Some(dirs) = self.probed_dirs.upgrade() {
            dirs.lock().unwrap_or_else(|e| e.into_inner()).insert(path);
        }
    }

    pub(crate) fn is_directory(&self, entry: &impl crate::entry::EntryView) -> bool {
        self.is_directory_parts(entry.path(), entry.kind())
    }

    pub(crate) fn is_directory_parts(
        &self,
        path: &Path,
        kind: Option<crate::entry::EntryKind>,
    ) -> bool {
        kind.and_then(|k| k.snapshot_is_dir()).unwrap_or_else(|| {
            self.probed_dirs.upgrade().is_some_and(|dirs| {
                dirs.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(path)
            })
        })
    }

    pub(crate) fn only_literal_file_names(&self) -> bool {
        !self.unavailable
            && self.legacy.is_empty()
            && self
                .patterns
                .as_ref()
                .is_some_and(|p| matches!(p.file_names, Some(FileNames::Literals { .. })))
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.unavailable && self.legacy.is_empty() && self.patterns.is_none()
    }

    // Compare on the worker. A new tab can reuse all of the inherited
    // entries and their type hints if no list has changed.
    pub(crate) fn equivalent(&self, other: &Self) -> bool {
        self.root == other.root
            && self.error == other.error
            && self.independent == other.independent
            && self.global_count == other.global_count
            && self.root_count == other.root_count
            && self.legacy == other.legacy
            && match (&self.patterns, &other.patterns) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.directory_only == b.directory_only
                        && a.sensitive.patterns() == b.sensitive.patterns()
                }
                _ => false,
            }
    }

    pub(crate) fn summary(&self) -> String {
        let legacy = self.legacy.len();
        let global = self.global_count;
        let local = self.root_count;
        let mut label = format!(
            "Global (legacy): {legacy}\nGlobal: {global}\nRoot: {local}\nTotal: {} rules",
            legacy + global + local
        );
        if self.independent {
            label.push_str("\nRoot only (@inherit off)");
        }
        if let Some(error) = &self.error {
            label.push('\n');
            label.push_str(error);
        }
        label
    }

    // A failed refresh must not inherit a different root's rules. On first
    // failure the enabled filter blocks candidates until disabled or retried.
    pub(crate) fn refresh(&self, source: &IgnoreSource, root: &Path, gui: bool) -> Self {
        source
            .load(root, gui)
            .unwrap_or_else(|e| self.failed(root, format!("{e:#}")))
    }

    pub(crate) fn failed(&self, root: &Path, error: String) -> Self {
        let mut rules = if self.root.as_deref() == Some(root) {
            self.for_new_index()
        } else {
            Self {
                root: Some(root.to_owned()),
                unavailable: true,
                ..Self::default()
            }
        };
        let recovery = if rules.unavailable {
            "Refresh or disable Ignore List"
        } else {
            "Keeping previous rules; refresh to retry"
        };
        rules.error = Some(format!("{recovery}: {error}"));
        rules
    }
}

#[derive(Default)]
struct List {
    patterns: Vec<(String, bool)>,
    count: usize,
    independent: bool,
}

impl List {
    fn read(path: &Path, local: bool, optional: bool) -> Result<Self> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | if optional { libc::O_NOFOLLOW } else { 0 });
        }
        #[cfg(windows)]
        if optional {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(e) if optional && e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(e) => return Err(e.into()),
        };
        if !file.metadata()?.is_file() {
            bail!("expected a regular file");
        }
        let mut text = String::new();
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_BYTES {
            bail!("Ignore List exceeds 1 MiB");
        }
        Self::parse(&text, local)
    }

    fn parse(text: &str, local: bool) -> Result<Self> {
        let mut list = Self::default();
        let mut first = true;
        for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('@') {
                if !local || !first || !matches!(line, "@inherit on" | "@inherit off") {
                    bail!(
                        "line {}: expected @inherit on/off at the start of a root list",
                        i + 1
                    );
                }
                list.independent = line == "@inherit off";
            } else {
                list.add(line).with_context(|| format!("line {}", i + 1))?;
            }
            first = false;
        }
        Ok(list)
    }

    fn add(&mut self, line: &str) -> Result<()> {
        if self.count >= MAX_RULES {
            bail!("Ignore List exceeds {MAX_RULES} rules");
        }
        let literal = line.starts_with('"');
        let line = if literal {
            line[1..]
                .strip_suffix('"')
                .context("missing closing quote")?
        } else {
            line
        };
        let value = line.replace('\\', "/");
        let directory = value.ends_with('/');
        let rooted = value.starts_with('/');
        let body = value.strip_prefix('/').unwrap_or(&value);
        let body = body.strip_suffix('/').unwrap_or(body);
        if body.split('/').any(|part| matches!(part, "" | "." | "..")) || body.contains('\0') {
            bail!("expected a non-empty path without . or .. components");
        }
        if !literal && (value.starts_with('!') || body.contains("**")) {
            bail!("! and ** are unsupported; quote a literal name");
        }
        let mut pattern = String::from(if rooted { "^" } else { "(?:^|/)" });
        if literal {
            pattern.push_str(&regex::escape(body));
        } else {
            pattern.push_str(
                &regex::escape(body)
                    .replace(r"\*", "[^/]*")
                    .replace(r"\?", "[^/]"),
            );
        }
        if directory {
            self.patterns.push((format!("{pattern}/"), false));
        }
        self.patterns.push((format!("{pattern}$"), directory));
        self.count += 1;
        Ok(())
    }
}

impl IgnoreSource {
    pub(crate) fn load(&self, root: &Path, gui: bool) -> Result<IgnoreRules> {
        let mut rules = match self {
            Self::Explicit { path, v2: false } => IgnoreRules::from(
                load_ignore_terms_from_path_result(path).context(LegacyReadError)?,
            ),
            Self::Explicit { path, v2: true } => {
                let list =
                    List::read(path, false, false).with_context(|| path.display().to_string())?;
                IgnoreRules {
                    patterns: Patterns::compile(&list.patterns)?,
                    root_count: list.count,
                    ..IgnoreRules::default()
                }
            }
            Self::Auto => {
                let exe = std::env::current_exe()?;
                let global = exe.parent().context("missing executable directory")?;
                Self::combined(root, global, || {
                    let legacy = load_ignore_terms_from_current_exe_result();
                    if gui {
                        Ok(legacy.unwrap_or_default())
                    } else {
                        legacy.context(LegacyReadError)
                    }
                })?
            }
        };
        rules.root = Some(root.to_owned());
        Ok(rules)
    }

    pub(crate) fn load_for_tui(&self, root: &Path, previous: &IgnoreRules) -> Result<IgnoreRules> {
        match self.load(root, false) {
            // Legacy startup errors have always terminated the CLI.
            Err(e) if previous.root.is_none() && e.is::<LegacyReadError>() => Err(e),
            Err(e) => Ok(previous.failed(root, format!("{e:#}"))),
            Ok(rules) => Ok(rules),
        }
    }

    fn combined(
        root: &Path,
        global: &Path,
        legacy: impl FnOnce() -> Result<Vec<String>>,
    ) -> Result<IgnoreRules> {
        let read = |dir: &Path, local| {
            let path = dir.join(FILE);
            List::read(&path, local, true).with_context(|| path.display().to_string())
        };
        let same_directory = root == global
            || (root.join(FILE).is_file()
                && root
                    .canonicalize()
                    .is_ok_and(|r| global.canonicalize().is_ok_and(|g| g == r)));
        let mut local = if same_directory {
            List::default()
        } else {
            read(root, true)?
        };
        let (legacy, mut shared) = if local.independent {
            (Vec::new(), List::default())
        } else {
            (legacy()?, read(global, false)?)
        };
        shared.patterns.append(&mut local.patterns);
        Ok(IgnoreRules {
            legacy,
            patterns: Patterns::compile(&shared.patterns)?,
            global_count: shared.count,
            root_count: local.count,
            independent: local.independent,
            ..IgnoreRules::default()
        })
    }
}

// IPC transports escaped patterns, never a process-local compiled matcher.
mod wire_patterns {
    use super::Patterns;
    use serde::{Deserialize, Serialize};
    use std::sync::Arc;
    pub(super) fn serialize<S: serde::Serializer>(
        p: &Option<Arc<Patterns>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        p.as_deref()
            .map(Patterns::lines)
            .unwrap_or_default()
            .serialize(s)
    }
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Arc<Patterns>>, D::Error> {
        Patterns::compile(&Vec::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_155_simple_file_globs_match_without_a_regex_scan() {
        let list = List::parse(
            "Zeta-*.txt\nbulk-000*.txt\n*.bak\nskip*\naba*aba\n\"raw*\"\nk*.s\nS+1",
            true,
        )
        .unwrap();
        let patterns = Patterns::compile(&list.patterns).unwrap().unwrap();
        let check = |path: &str, fold: bool| {
            let expected = if fold {
                &patterns.insensitive
            } else {
                &patterns.sensitive
            }
            .is_match(path);
            let before = REGEX_SCANS.get();
            let hit = patterns
                .matches_glob_name(fold, || path.as_bytes().rsplit(|&c| c == b'/').next())
                .unwrap();
            assert_eq!(hit, expected, "{path:?}, folded={fold}");
            REGEX_SCANS.get() - before
        };
        for fold in [false, true] {
            for name in [
                "",
                "Zeta-.txt",
                "zeta-A.TXT",
                "Zeta-a\nb.txt",
                "bulk-0000001.txt",
                "bulk-9999999.txt",
                "a.bak",
                "skip",
                "SKIPandmore",
                "aba",
                "ababa",
                "abaaba",
                "raw*",
                "rawX",
                "K.s",
                "S+1",
                "s+1",
                "other",
            ] {
                for parent in ["", "目録/", "Zeta-0.txt/", "sub/skip/"] {
                    let path = format!("{parent}{name}");
                    assert_eq!(check(&path, fold), 0, "{path:?}");
                }
            }
            for path in [
                "dir/KeY.ſ",
                "Zeta-é.txt",
                "a/ſkip",
                "ß.BAK",
                "dir/💻",
                "bulk-000/b.txt",
            ] {
                check(path, fold);
            }
        }
    }

    #[test]
    fn tc_155_simple_file_globs_require_a_complete_unanchored_name_set() {
        let parse = |input: &str| {
            let list = List::parse(input, true).unwrap();
            Patterns::compile(&list.patterns).unwrap().unwrap()
        };
        // Each escaped dot costs two bytes, the star costs five.
        // Test the encoded body, excluding the fixed boundary anchors.
        for (suffix, fast) in [("aa", true), ("a.", false)] {
            let prefix = format!("{}{suffix}", "a.".repeat(83));
            let patterns = parse(&format!("*.tmp\n{prefix}*"));
            assert_eq!(patterns.file_names.is_some(), fast);
            assert!(patterns.matches(&format!("{prefix}x"), false, || panic!()));
        }
        for rule in [
            "*/src",
            "/file*",
            "file*/",
            "a?",
            "*x*",
            "資料*",
            "a\nb\nc\nd\ne\nf\ng\nh",
        ] {
            let patterns = parse(&format!("*.tmp\n{rule}"));
            assert!(patterns.file_names.is_none(), "{rule:?}");
        }
        for custom in [
            r"(?:^|/)a.[^/]*$",
            r"(?:^|/)a[^/]*[0-9]$",
            r"(?:^|/)a[^/]*|bad$",
            r"(?:^|/)(?i:k)[^/]*$",
        ] {
            let patterns = Patterns::compile(&[(custom.into(), false)])
                .unwrap()
                .unwrap();
            assert!(patterns.file_names.is_none(), "{custom:?}");
        }
        for rule in ["*", "*.bak", "a*a", "*.a\n\"only?\"", "temp.$*"] {
            let patterns = parse(rule);
            for fold in [false, true] {
                for s in [
                    "",
                    "dir/",
                    "dir/a",
                    "dir/aaa",
                    "other/a/",
                    "only?",
                    "dir/temp.$",
                    "dir/temp.$\n",
                    "AKa",
                    "x.bak",
                    "foo+bar",
                ] {
                    let expected = if fold {
                        &patterns.insensitive
                    } else {
                        &patterns.sensitive
                    }
                    .is_match(s);
                    assert_eq!(
                        patterns
                            .matches_glob_name(fold, || s.as_bytes().rsplit(|&c| c == b'/').next())
                            .unwrap(),
                        expected,
                        "{rule:?}: {s:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn tc_155_literal_tail_rejects_only_impossible_names() {
        let build = |input: &str| {
            let list = List::parse(input, true).unwrap();
            Patterns::compile(&list.patterns).unwrap().unwrap()
        };
        let patterns = build("report-0001.txt\nbackup-0002.txt\nk-report.txt\nlong-s.txt");
        // An ASCII tail can prove a miss even when the rest of the name
        // requires Unicode folding.
        assert!(patterns.misses_literal_names(Path::new("dir/日本語-0038.txt"), true));
        for raw in [
            "dir/report-0001.txt",
            "BACKUP-0002.TXT",
            "dir/K-report.txt",
            "dir/long-ſ.txt",
            "dir/long-s.txt/.",
            "dir/long-s.txt/",
            r"dir\long-s.txt",
        ] {
            assert!(
                !patterns.misses_literal_names(Path::new(raw), true),
                "{raw}"
            );
        }
        // The quick test deliberately folds punctuation too. Neither a
        // collision nor a common suffix can decide that a path is ignored.
        let punctuation = build("abc@.txt");
        for name in ["abc`.txt", "different-abc@.txt"] {
            assert!(punctuation.misses_literal_names(Path::new(name), true));
        }
        for mix in ["key.txt", "x*.txt", "dir/", "資料-0038.txt"] {
            let mixed = build(&format!("report-0001.txt\n{mix}"));
            let name = mix.replace('*', "y");
            assert!(!mixed.misses_literal_names(Path::new(&name), true));
        }
        for fold in [false, true] {
            for name in [
                "report-0001.txt",
                "REPORT-0001.TXT",
                "x-0001.txt",
                "résumé-0038.txt",
                "K-report.txt",
                "long-ſ.txt",
            ] {
                let hit = patterns.matches(name, fold, || panic!("not a directory rule"));
                let miss = patterns.misses_literal_names(Path::new(name), fold);
                assert!(!hit || !miss, "{name}, folded={fold}");
            }
        }
    }

    #[test]
    fn v2_literal_name_prefilter_requires_the_entire_pattern_set() {
        let build = |input: &str| {
            let list = List::parse(input, true).unwrap();
            Patterns::compile(&list.patterns).unwrap().unwrap()
        };
        for rule in [
            "*.log",
            "a?",
            "a/b",
            "a/",
            "/a",
            "資料",
            "a\nb\nc\nd\ne\nf\ng\nh",
        ] {
            let patterns = build(&format!("plain\n{rule}"));
            assert!(
                !patterns.misses_literal_names(Path::new("dir/other"), true),
                "{rule}"
            );
        }
        let patterns = build("key.txt\n\"a?\"\n\"a*\"\nS+1");
        for name in [
            "key.txt",
            "a?",
            "a*",
            "S+1",
            "KEY.TXT",
            "ſ+1",
            "Key.txt",
            ".",
            "..",
            "",
        ] {
            let path = Path::new("dir").join(name);
            assert!(!patterns.misses_literal_names(&path, true), "{name}");
        }
        assert!(patterns.misses_literal_names(Path::new("dir/other"), true));
        assert!(patterns.misses_literal_names(Path::new("dir/KEY.TXT"), false));
        // An escaped regular expression received over IPC need not have
        // been emitted by the local list parser.
        let custom = Patterns::compile(&[(r"(?:^|/)k.y$".into(), false)])
            .unwrap()
            .unwrap();
        assert!(!custom.misses_literal_names(Path::new("dir/key"), true));
    }

    #[test]
    fn v2_names_are_exact_and_directory_tests_are_lazy() {
        let list = List::parse(
            "old\n.git/\nsrc\\generated/\n/target/\n*.tmp\n\"#data\"\n\"!ok\"\n\"file?\"\n~$*\n",
            true,
        )
        .unwrap();
        let matcher = Patterns::compile(&list.patterns).unwrap().unwrap();
        for path in [
            "old",
            "a/old",
            "x/.git/config",
            "a/src/generated/ok",
            "target/x",
            "a/file.tmp",
            "#data",
            "!ok",
            "file?",
            "a/~$foo",
        ] {
            assert!(
                matcher.matches(path, false, || panic!("unexpected kind probe")),
                "{path}"
            );
        }
        for path in [
            "folder",
            "old/sub",
            "a/old.txt",
            ".github/c",
            "a/project.git/x",
            "a/mysrc/generated/x",
            "a/target/file",
            "file1",
            "file.tmp/a",
        ] {
            assert!(
                !matcher.matches(path, false, || panic!("unexpected kind probe")),
                "{path}"
            );
        }
        assert!(!matcher.matches("a/.git", true, || false));
        assert!(matcher.matches("a/.git", true, || true));
        assert!(!matcher.matches("a/.GIT", false, || true));
        assert!(matcher.matches("a/.GIT", true, || true));
        for invalid in [
            "!old",
            "@inherit maybe",
            "a//b",
            "**",
            "../outside",
            "/",
            "\"abc",
            "@inherit on\n@inherit off",
        ] {
            assert!(List::parse(invalid, true).is_err(), "{invalid}");
        }
        assert!(List::parse("@inherit off", false).is_err());
    }

    #[test]
    fn v2_root_can_opt_out_of_both_globals() {
        let global = std::env::temp_dir().join(format!("fw-combined-{}", std::process::id()));
        let local = global.join("project");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(global.join(FILE), "build/").unwrap();
        std::fs::write(local.join(FILE), "# a\n@inherit on\nlocal").unwrap();
        let load = || IgnoreSource::combined(&local, &global, || Ok(vec!["old".into()])).unwrap();
        let combined = load();
        assert_eq!(combined.legacy, ["old"]);
        assert_eq!(combined.global_count, 1);
        assert_eq!(combined.root_count, 1);
        assert!(combined
            .patterns
            .unwrap()
            .matches("a/build/f", false, || false));
        std::fs::write(local.join(FILE), "@inherit off\nlocal").unwrap();
        let independent = load();
        assert!(independent.legacy.is_empty());
        let patterns = independent.patterns.unwrap();
        assert!(!patterns.matches("a/build/f", false, || false));
        assert!(patterns.matches("local", false, || false));
        let same = IgnoreSource::combined(&global, &global, || Ok(Vec::new())).unwrap();
        assert_eq!((same.global_count, same.root_count), (1, 0));
        let alias = IgnoreSource::combined(&local.join(".."), &global, || Ok(Vec::new())).unwrap();
        assert_eq!((alias.global_count, alias.root_count), (1, 0));
        let source = IgnoreSource::Explicit {
            path: local.join("missing"),
            v2: false,
        };
        assert!(source
            .load_for_tui(&local, &IgnoreRules::default())
            .is_err());
        assert!(List::parse(&"x\n".repeat(MAX_RULES + 1), true).is_err());
        std::fs::remove_dir_all(global).unwrap();
    }
}

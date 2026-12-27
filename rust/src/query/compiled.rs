use super::score_run::{ScoreMatcher, ScoreRun, SkimRuns};
use super::{
    include_alternatives, parse_include_alternative, parse_terms, split_anchor,
    token_uses_regex_syntax, QueryField, QueryTerm,
};
use crate::path_utils::{display_path_with_mode, normalize_windows_path};
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

#[cfg(test)]
thread_local! {
    static QUERY_COMPILE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SKIM_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ASCII_PRECHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static IGNORE_ROOT_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static IGNORE_COMPILE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OWNED_DISPLAY_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FULL_CANDIDATE_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_compile_counts() {
    QUERY_COMPILE_COUNT.set(0);
    IGNORE_COMPILE_COUNT.set(0);
}

#[cfg(test)]
pub(crate) fn query_compile_count() -> usize {
    QUERY_COMPILE_COUNT.get()
}

#[cfg(test)]
pub(crate) fn ignore_compile_count() -> usize {
    IGNORE_COMPILE_COUNT.get()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryOptions {
    pub use_regex: bool,
    pub ignore_case: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct QueryScope<'a> {
    pub root: Option<&'a Path>,
    pub prefer_relative: bool,
    pub ignore_case: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceLevel {
    RankOnly,
    WithSpans,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryEvaluation {
    pub score: f64,
    pub spans: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct PreparedCandidate {
    name: String,
    full: String,
    path: String,
    field_path_bytes: Range<usize>,
    field_path_start: usize,
    dir: String,
    extension: String,
    extension_visible: String,
    visible: String,
    original_visible: Option<String>,
    filename: String,
    filename_start: usize,
    directory_visible: String,
    extension_start: usize,
}

// Ranking always uses the basename and visible path. Only scoped clauses need
// the other path projections, and only highlight callers need display offsets.
#[derive(Clone, Copy)]
struct MatchText<'a> {
    name: &'a str,
    full: &'a str,
    original_name: &'a str,
    original_full: &'a str,
    prepared: Option<&'a PreparedCandidate>,
}

impl<'a> MatchText<'a> {
    fn field(self, field: QueryField) -> (&'a str, &'a str) {
        match (field, self.prepared) {
            (QueryField::Any, _) => (self.name, self.full),
            (QueryField::Name, _) => (self.name, self.name),
            (QueryField::Path, Some(candidate)) => {
                let path = &candidate.path[candidate.field_path_bytes.clone()];
                (path, path)
            }
            (QueryField::Dir, Some(candidate)) => (&candidate.dir, &candidate.dir),
            (QueryField::Ext, Some(candidate)) => (&candidate.extension, &candidate.extension),
            (_, None) => unreachable!("scoped rank query requires its prepared fields"),
        }
    }
}

fn filename_and_visible<'a>(normalized_path: &'a Path, scope: QueryScope<'_>) -> (&'a str, String) {
    let filename = normalized_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    #[cfg(test)]
    OWNED_DISPLAY_COUNT.set(OWNED_DISPLAY_COUNT.get() + 1);
    let visible = display_path_with_mode(
        normalized_path,
        scope.root.unwrap_or_else(|| Path::new("")),
        scope.prefer_relative && scope.root.is_some(),
    );
    (filename, visible)
}

fn relative_display_range(visible: &str, relative: &str) -> Range<usize> {
    // strip_prefix can omit trailing separators and "." components that
    // are still visible. Only accept a match that reaches the same path.
    let start = visible.strip_suffix(relative).map(str::len).or_else(|| {
        visible
            .rfind(relative)
            .filter(|&i| Path::new(&visible[i..]) == Path::new(relative))
    });
    start.map_or(visible.len()..visible.len(), |i| i..i + relative.len())
}

// Path::file_name ignores trailing separators and "." components even
// when the displayed path has no root-relative projection.
fn through_filename(mut text: &str) -> &str {
    loop {
        text = text.trim_end_matches(std::path::is_separator);
        match text.strip_suffix('.') {
            Some(parent) if parent.ends_with(std::path::is_separator) => text = parent,
            _ => return text,
        }
    }
}

impl PreparedCandidate {
    fn match_text(&self) -> MatchText<'_> {
        MatchText {
            name: &self.name,
            full: &self.full,
            original_name: &self.filename,
            original_full: &self.visible,
            prepared: Some(self),
        }
    }

    #[cfg(test)]
    pub(crate) fn full_preparation_count() -> usize {
        FULL_CANDIDATE_COUNT.get()
    }

    fn from_path(path: &Path, scope: QueryScope<'_>, is_dir: Option<bool>, fold: bool) -> Self {
        #[cfg(test)]
        FULL_CANDIDATE_COUNT.set(FULL_CANDIDATE_COUNT.get() + 1);
        let normalized_path = normalize_windows_path(path);
        let (filename, visible) = filename_and_visible(&normalized_path, scope);
        let mut field_path_bytes =
            scope
                .root
                .filter(|_| !scope.prefer_relative)
                .map_or(0..visible.len(), |root| {
                    let relative = display_path_with_mode(&normalized_path, root, true);
                    relative_display_range(&visible, &relative)
                });
        let original_visible = (fold && has_kana_mark(&visible)).then(|| visible.clone());
        let visible = if let Some(raw) = &original_visible {
            let composed = compose_kana(raw);
            let offset = |i| {
                if i == raw.len() {
                    composed.len()
                } else {
                    fold_kana(&raw[..i], true).len()
                }
            };
            field_path_bytes = offset(field_path_bytes.start)..offset(field_path_bytes.end);
            composed
        } else {
            visible
        };
        let filename = fold_kana(filename, fold);
        let filename_end = through_filename(&visible[..field_path_bytes.end])
            .chars()
            .count();
        let filename_start = filename_end.saturating_sub(filename.chars().count());
        let field_path_start = visible[..field_path_bytes.start].chars().count();
        let field_path_visible = &visible[field_path_bytes.clone()];
        let directory_visible = field_path_visible
            .rfind(['/', '\\'])
            .map_or_else(String::new, |index| field_path_visible[..index].to_string());
        let extension = if is_dir == Some(true) {
            ""
        } else {
            normalized_path
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
        };
        let extension = fold_kana(extension, fold).into_owned();
        let extension_start = filename_end.saturating_sub(extension.chars().count());
        Self {
            name: normalize_text(&filename, scope.ignore_case),
            full: normalize_text(&visible, scope.ignore_case),
            path: normalize_field_path(&visible, scope.ignore_case),
            field_path_bytes,
            field_path_start,
            dir: normalize_field_path(&directory_visible, scope.ignore_case),
            extension: normalize_text(&extension, scope.ignore_case),
            extension_visible: extension,
            visible,
            original_visible,
            filename: filename.into_owned(),
            filename_start,
            directory_visible,
            extension_start,
        }
    }

    pub fn visible_text(&self) -> &str {
        self.original_visible.as_deref().unwrap_or(&self.visible)
    }
}

#[derive(Debug, Clone)]
struct LiteralPattern {
    anchored_start: bool,
    anchored_end: bool,
    core: String,
    core_chars: Vec<char>,
    first_char: Option<char>,
    last_char: Option<char>,
}

#[derive(Debug, Clone)]
struct AlternativeSet {
    alternatives: Vec<LiteralPattern>,
}

#[derive(Debug, Clone)]
struct ExactTermMatcher {
    field: QueryField,
    set: AlternativeSet,
    required_unanchored_count: usize,
}

#[derive(Debug, Clone)]
struct IncludeAlternative {
    exact: bool,
    literal: LiteralPattern,
}

#[derive(Debug, Clone)]
enum IncludeMatcher {
    Regex(Regex),
    Alternatives(Vec<IncludeAlternative>),
}

#[derive(Debug, Clone)]
struct ScopedAlternativeSet {
    field: QueryField,
    set: AlternativeSet,
}

#[derive(Debug, Clone)]
struct ScopedIncludeMatcher {
    field: QueryField,
    matcher: IncludeMatcher,
}

#[derive(Debug, Clone)]
pub struct CompiledQuery {
    exact_terms: Vec<ExactTermMatcher>,
    exclude_terms: Vec<ScopedAlternativeSet>,
    include_terms: Vec<ScopedIncludeMatcher>,
    include_literal_bonus_terms: Vec<ScopedAlternativeSet>,
    include_exact_bonus_terms: Vec<(QueryField, LiteralPattern)>,
    score_query: String,
    required_ascii: Box<[u8]>,
    ignore_case: bool,
    rank_projection: RankProjection,
    preserve_regex_case: bool,
    fold_kana: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RankProjection {
    NameAndFull,
    ScopedPath,
    Extension,
}

#[derive(Debug, Clone)]
pub struct CompiledIgnoreTerms {
    v2: Option<std::sync::Arc<crate::ignore_list::Patterns>>,
    unavailable: bool,
    terms: Vec<AlternativeSet>,
}

// Path::strip_prefix compares each root component. An exact textual
// directory prefix can skip that walk for ordinary descendants. Let Path
// handle dot components and redundant separators at the suffix boundaries.
fn ordinary_child_start(text: &[u8], base: &[u8]) -> Option<usize> {
    #[cfg(windows)]
    {
        // Only ordinary drive paths (with or without a verbatim prefix).
        // UNC and embedded namespace prefixes need display normalization.
        let drive = base.strip_prefix(br"\\?\").unwrap_or(base);
        if !matches!(drive, [b'a'..=b'z' | b'A'..=b'Z', b':', b'\\' | b'/', ..])
            || text.strip_prefix(br"\\?\").unwrap_or(text).contains(&b'?')
        {
            return None;
        }
    }
    if base.is_empty() {
        return None;
    }
    let (&separator, tail) = text.strip_prefix(base)?.split_first()?;
    let boundary = |c: u8| c == b'.' || std::path::is_separator(char::from(c));
    if !std::path::is_separator(char::from(separator))
        || boundary(*tail.first()?)
        || boundary(*tail.last()?)
    {
        return None;
    }
    Some(base.len() + 1)
}

fn exact_relative_child<'a>(path: &'a Path, root: &Path) -> Option<&'a str> {
    let text = path.to_str()?;
    let start = ordinary_child_start(text.as_bytes(), root.to_str()?.as_bytes())?;
    text.get(start..)
}

fn ordinary_child_name<'a>(path: &'a Path, root: &Path) -> Option<&'a [u8]> {
    let text = path.as_os_str().as_encoded_bytes();
    let start = ordinary_child_start(text, root.as_os_str().as_encoded_bytes())?;
    // Display paths normalize both separators on every platform. The
    // preceding exact root boundary ensures the name is not stripped off.
    let name = text[start..]
        .rsplit(|&c| matches!(c, b'/' | b'\\'))
        .next()?;
    #[cfg(windows)]
    if name.contains(&b':') {
        return None;
    }
    (!name.is_empty()).then_some(name)
}

#[cfg(windows)]
fn display_input(path: &Path) -> Option<&Path> {
    let raw = path.to_str()?;
    let text = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    if text.contains(r"\\?\")
        || text
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case(r"UNC\"))
    {
        return None;
    }
    Some(Path::new(text))
}

// Borrow ordinary paths. Windows display normalization removes extended
// prefixes before relativizing. UNC, embedded prefixes and lossy text use
// the display implementation so ignore rules see exactly the same spelling.
pub(crate) fn ignore_relative_path<'a>(
    path: &'a Path,
    root: &Path,
    scratch: &'a mut String,
) -> &'a str {
    scratch.clear();
    let Some(relative) = exact_relative_child(path, root).or_else(|| {
        #[cfg(test)]
        IGNORE_ROOT_WALKS.set(IGNORE_ROOT_WALKS.get() + 1);
        #[cfg(windows)]
        let (path, root) = (display_input(path)?, display_input(root)?);
        path.strip_prefix(root).unwrap_or(path).to_str()
    }) else {
        scratch.push_str(&display_path_with_mode(path, root, true).replace('\\', "/"));
        return scratch;
    };
    if !relative.contains('\\') {
        return relative;
    }
    let mut rest = relative;
    while let Some((part, tail)) = rest.split_once('\\') {
        scratch.push_str(part);
        scratch.push('/');
        rest = tail;
    }
    scratch.push_str(rest);
    scratch
}

impl CompiledIgnoreTerms {
    pub fn compile(terms: &[String], ignore_case: bool) -> Self {
        #[cfg(test)]
        IGNORE_COMPILE_COUNT.set(IGNORE_COMPILE_COUNT.get().saturating_add(1));
        Self {
            v2: None,
            unavailable: false,
            terms: terms
                .iter()
                .map(|term| compile_raw_alternative_set(term, ignore_case))
                .collect(),
        }
    }

    pub(crate) fn from_rules(rules: &crate::ignore_list::IgnoreRules, ignore_case: bool) -> Self {
        let mut matcher = Self::compile(&rules.legacy, ignore_case);
        matcher.v2 = rules.patterns.clone();
        matcher.unavailable = rules.unavailable;
        matcher
    }

    pub(crate) fn matches_entry(
        &self,
        path: &Path,
        scope: QueryScope<'_>,
        is_dir: impl FnOnce() -> bool,
    ) -> bool {
        self.matches_entry_buffered(path, scope, &mut String::new(), is_dir)
    }

    pub(crate) fn matches_entry_buffered(
        &self,
        path: &Path,
        scope: QueryScope<'_>,
        scratch: &mut String,
        is_dir: impl FnOnce() -> bool,
    ) -> bool {
        self.unavailable
            || (!self.terms.is_empty() && self.matches_path(path, scope))
            || self.v2.as_ref().is_some_and(|patterns| {
                if patterns.misses_literal_names(path, scope.ignore_case) {
                    return false;
                }
                let root = scope.root.unwrap_or_else(|| Path::new(""));
                if let Some(hit) = patterns
                    .matches_glob_name(scope.ignore_case, || ordinary_child_name(path, root))
                {
                    return hit;
                }
                patterns.matches(
                    ignore_relative_path(path, root, scratch),
                    scope.ignore_case,
                    is_dir,
                )
            })
    }

    pub fn matches(&self, candidate: &PreparedCandidate) -> bool {
        self.matches_name_and_path(&candidate.name, &candidate.path)
    }

    fn matches_name_and_path(&self, name: &str, path: &str) -> bool {
        self.terms
            .iter()
            .any(|term| matches_alternative_set(term, name, path))
    }

    pub fn matches_path(&self, path: &Path, scope: QueryScope<'_>) -> bool {
        // Ignore expressions only inspect the basename and slash-normalized
        // display path. No ranking, highlight offsets or field projections.
        // Windows verbatim prefixes and lossy native strings must undergo
        // the same transformations as display_path_with_mode before slicing.
        #[cfg(windows)]
        if std::iter::once(path)
            .chain(scope.root)
            .any(|p| p.to_str().is_none_or(|s| s.contains(r"\\?\")))
        {
            let normalized = normalize_windows_path(path);
            let (name, visible) = filename_and_visible(&normalized, scope);
            return self.matches_display(name, Cow::Owned(visible), scope.ignore_case);
        }
        let visible = scope
            .root
            .filter(|_| scope.prefer_relative)
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        self.matches_display(name, visible.to_string_lossy(), scope.ignore_case)
    }

    fn matches_display<'a>(
        &self,
        name: &'a str,
        mut visible: Cow<'a, str>,
        ignore_case: bool,
    ) -> bool {
        if visible.contains('\\') {
            visible = Cow::Owned(visible.replace('\\', "/"));
        }
        let mut name = Cow::Borrowed(name);
        if ignore_case {
            for text in [&mut visible, &mut name] {
                if text.bytes().any(|b| b.is_ascii_uppercase()) {
                    text.to_mut().make_ascii_lowercase();
                }
            }
        }
        self.matches_name_and_path(&name, &visible)
    }
}

impl CompiledQuery {
    pub fn compile(query: &str, options: QueryOptions) -> Result<Self, String> {
        #[cfg(test)]
        QUERY_COMPILE_COUNT.set(QUERY_COMPILE_COUNT.get().saturating_add(1));
        let fold_kana_enabled =
            !options.use_regex && query.chars().any(|c| matches!(c, '\u{3040}'..='\u{30ff}'));
        let query = fold_kana(query, fold_kana_enabled);
        let spec = parse_terms(&query, true);
        if !spec.invalid_terms.is_empty() {
            return Err(format!(
                "field query requires a value: {}",
                spec.invalid_terms.join(", ")
            ));
        }
        let exact_terms = compile_exact_term_matchers(&spec.exact_terms, options.ignore_case);
        let exclude_terms = spec
            .exclude_terms
            .iter()
            .map(|term| ScopedAlternativeSet {
                field: term.field,
                set: compile_alternative_set(
                    &literal_field_value(term.field, &term.value),
                    options.ignore_case,
                ),
            })
            .collect::<Vec<_>>();
        let mut include_terms = Vec::with_capacity(spec.include_terms.len());
        let mut include_literal_bonus_terms = Vec::new();
        let mut include_exact_bonus_terms = Vec::new();
        for term in &spec.include_terms {
            include_terms.push(ScopedIncludeMatcher {
                field: term.field,
                matcher: compile_include_matcher(
                    &term.value,
                    term.field,
                    options.use_regex,
                    options.ignore_case,
                )?,
            });
            if !options.use_regex {
                let literal_bonus_set = compile_non_exact_alternative_set(
                    &literal_field_value(term.field, &term.value),
                    options.ignore_case,
                );
                if !literal_bonus_set.alternatives.is_empty() {
                    include_literal_bonus_terms.push(ScopedAlternativeSet {
                        field: term.field,
                        set: literal_bonus_set,
                    });
                }
                for candidate in include_alternatives(&term.value) {
                    let Some((exact, parsed)) = parse_include_alternative(candidate) else {
                        continue;
                    };
                    if !exact {
                        continue;
                    }
                    let (_, _, core) = split_anchor(&parsed);
                    if let Some(pattern) = compile_literal_pattern(
                        &literal_field_value(term.field, core),
                        options.ignore_case,
                    ) {
                        include_exact_bonus_terms.push((term.field, pattern));
                    }
                }
            }
        }

        // A literal must match in full or as a subsequence. A single
        // alternative is mandatory even if other terms use OR or regex.
        let required_ascii = include_terms
            .iter()
            .filter_map(|term| {
                let IncludeMatcher::Alternatives(items) = &term.matcher else {
                    return None;
                };
                let [one] = items.as_slice() else {
                    return None;
                };
                Some(&one.literal)
            })
            .chain(exact_terms.iter().filter_map(|term| {
                let [one] = term.set.alternatives.as_slice() else {
                    return None;
                };
                Some(one)
            }))
            .map(|literal| {
                literal
                    .core
                    .bytes()
                    .filter(u8::is_ascii_alphanumeric)
                    .take(8)
                    .collect::<Box<[_]>>()
            })
            .find(|bytes| !bytes.is_empty())
            .unwrap_or_default();

        Ok(Self {
            required_ascii,
            exact_terms,
            exclude_terms,
            fold_kana: fold_kana_enabled,
            preserve_regex_case: options.ignore_case
                && include_terms
                    .iter()
                    .any(|term| matches!(term.matcher, IncludeMatcher::Regex(_))),
            include_terms,
            include_literal_bonus_terms,
            include_exact_bonus_terms,
            score_query: build_score_query(
                &spec.include_terms,
                &spec.exact_terms,
                options.ignore_case,
            ),
            ignore_case: options.ignore_case,
            rank_projection: spec
                .include_terms
                .iter()
                .chain(spec.exact_terms.iter())
                .chain(spec.exclude_terms.iter())
                .map(|term| match term.field {
                    QueryField::Any | QueryField::Name => RankProjection::NameAndFull,
                    QueryField::Path | QueryField::Dir => RankProjection::ScopedPath,
                    QueryField::Ext => RankProjection::Extension,
                })
                .max()
                .unwrap_or(RankProjection::NameAndFull),
        })
    }

    pub fn evaluate(
        &self,
        candidate: &PreparedCandidate,
        evidence: EvidenceLevel,
    ) -> Option<QueryEvaluation> {
        let score = self.rank_text(candidate.match_text(), &mut ScoreMatcher::default(), None)?;
        let spans = match evidence {
            EvidenceLevel::RankOnly => Vec::new(),
            EvidenceLevel::WithSpans => collect_spans(self, candidate),
        };
        Some(QueryEvaluation { score, spans })
    }

    pub(crate) fn extension_can_match_empty(&self) -> bool {
        self.include_terms.iter().any(|term| {
            term.field == QueryField::Ext
                && matches!(&term.matcher,IncludeMatcher::Regex(re) if re.is_match(""))
        })
    }

    pub fn prepare_candidate(
        &self,
        path: &Path,
        root: Option<&Path>,
        prefer_relative: bool,
    ) -> PreparedCandidate {
        PreparedCandidate::from_path(
            path,
            QueryScope {
                root,
                prefer_relative,
                ignore_case: self.ignore_case,
            },
            None,
            self.fold_kana,
        )
    }

    pub fn prepare_candidate_with_kind(
        &self,
        path: &Path,
        root: Option<&Path>,
        prefer_relative: bool,
        is_dir: Option<bool>,
    ) -> PreparedCandidate {
        PreparedCandidate::from_path(
            path,
            QueryScope {
                root,
                prefer_relative,
                ignore_case: self.ignore_case,
            },
            is_dir,
            self.fold_kana,
        )
    }

    // Regression guard: public visibility/highlight adapters intentionally project positive
    // clauses only. Do not replace these helpers with full evaluate() without updating the
    // paired tc_155_regression_* tests and the public compatibility contract.
    pub(crate) fn matches_positive_projection(&self, candidate: &PreparedCandidate) -> bool {
        matches_positive_terms(self, candidate.match_text())
    }

    pub(crate) fn positive_projection_spans(&self, candidate: &PreparedCandidate) -> Vec<usize> {
        collect_spans(self, candidate)
    }

    pub(crate) fn ranker(&self) -> Ranker<'_> {
        self.ranker_with_runs(None)
    }

    pub(crate) fn can_split_skim_run(&self) -> bool {
        super::score_run::can_split_skim_run(&self.score_query)
    }

    pub(crate) fn ranker_with_runs<'a>(&'a self, runs: Option<&'a SkimRuns>) -> Ranker<'a> {
        Ranker {
            query: self,
            matcher: ScoreMatcher::new(&self.score_query),
            run: match runs {
                Some(prefix) => ScoreRun::for_prefix(&self.score_query, prefix),
                None => ScoreRun::new(&self.score_query),
            },
            hit_run: 0,
        }
    }

    fn rank_text(
        &self,
        text: MatchText<'_>,
        matcher: &mut ScoreMatcher,
        run: Option<&mut ScoreRun>,
    ) -> Option<f64> {
        matches_compiled_query(self, text).then(|| score_entry(matcher, self, text, run))
    }

    // For an ordinary path, the displayed basename is the exact suffix of
    // the visible text. Fold ASCII case once for both fields, keeping the
    // originals for inline regex flags. Other spellings use full display
    // normalization below.
    fn borrowed_rank_text<'a>(
        &self,
        path: &'a Path,
        root: Option<&Path>,
        prefer_relative: bool,
        scratch: &'a mut [u8],
        overflow: &'a mut String,
    ) -> Option<MatchText<'a>> {
        #[cfg(windows)]
        let path = display_input(path)?;
        let original_full = if let Some(root) = root.filter(|_| prefer_relative) {
            #[cfg(windows)]
            let root = display_input(root)?;
            exact_relative_child(path, root)
                .or_else(|| path.strip_prefix(root).unwrap_or(path).to_str())?
        } else {
            path.to_str()?
        };
        let original_name = path.file_name()?.to_str()?;
        if !original_full.ends_with(original_name)
            || (self.fold_kana && has_kana_mark(original_full))
        {
            return None;
        }
        let full = if !self.ignore_case {
            original_full
        } else if let Some(bytes) = scratch.get_mut(..original_full.len()) {
            bytes.copy_from_slice(original_full.as_bytes());
            bytes.make_ascii_lowercase();
            std::str::from_utf8(bytes).ok()?
        } else {
            // A long display path still needs just one case-folded copy.
            *overflow = original_full.to_ascii_lowercase();
            overflow.as_str()
        };
        Some(MatchText {
            name: &full[full.len() - original_name.len()..],
            full,
            original_name,
            original_full,
            prepared: None,
        })
    }
}

// The query and the scoring state always have the same lifetime within a
// sequential pass or one parallel chunk. No path or score is shared.
pub(crate) struct Ranker<'q> {
    query: &'q CompiledQuery,
    matcher: ScoreMatcher,
    run: Option<ScoreRun<'q>>,
    hit_run: u8,
}

impl Ranker<'_> {
    fn rank_text(&mut self, text: MatchText<'_>) -> Option<f64> {
        let score = self
            .query
            .rank_text(text, &mut self.matcher, self.run.as_mut());
        self.hit_run = if score.is_some() {
            self.hit_run.saturating_add(1)
        } else {
            0
        };
        score
    }

    // All required ASCII letters and digits must still appear in order
    // before display conversion. On ordinary descendants both the name
    // and relative display are contained in the suffix. Otherwise keep the
    // entire path, including the name of a result equal to the root.
    fn has_required_sequence(&self, raw: &[u8], relative_root: Option<&Path>) -> bool {
        let bytes = relative_root
            .and_then(|root| ordinary_child_start(raw, root.as_os_str().as_encoded_bytes()))
            .map_or(raw, |start| &raw[start..]);
        let mut remaining = bytes.iter();
        self.query.required_ascii.iter().all(|required| {
            remaining.any(|byte| {
                if self.query.ignore_case {
                    byte.eq_ignore_ascii_case(required)
                } else {
                    byte == required
                }
            })
        })
    }

    pub(crate) fn rank_path(
        &mut self,
        path: &Path,
        root: Option<&Path>,
        prefer_relative: bool,
        is_dir: Option<bool>,
        resolve_is_dir: impl FnOnce() -> bool,
    ) -> Option<f64> {
        let query = self.query;
        if query.rank_projection == RankProjection::NameAndFull {
            // Relative paths, namespace removal, lossy display and kana
            // composition cannot introduce an ASCII letter or digit.
            // Only a run of hits justifies skipping the cheap first-byte
            // check. Alternating hits and misses still benefit from it.
            if let Some(&byte) = query.required_ascii.first().filter(|_| self.hit_run < 8) {
                #[cfg(test)]
                ASCII_PRECHECKS.set(ASCII_PRECHECKS.get() + 1);
                let raw = path.as_os_str().as_encoded_bytes();
                if !(raw.contains(&byte)
                    || (query.ignore_case
                        && byte.is_ascii_lowercase()
                        && raw.contains(&byte.to_ascii_uppercase())))
                {
                    self.hit_run = 0;
                    return None;
                }
                if self.hit_run == 0
                    && query.required_ascii.len() > 1
                    && !self.has_required_sequence(raw, root.filter(|_| prefer_relative))
                {
                    return None;
                }
            }
            if let Some(text) = query.borrowed_rank_text(
                path,
                root,
                prefer_relative,
                &mut [0; 256],
                &mut String::new(),
            ) {
                return self.rank_text(text);
            }
            let scope = QueryScope {
                root,
                prefer_relative,
                ignore_case: query.ignore_case,
            };
            let normalized_path = normalize_windows_path(path);
            let (filename, mut full) = filename_and_visible(&normalized_path, scope);
            let folded = fold_kana(filename, query.fold_kana);
            let name = normalize_text(&folded, query.ignore_case);
            if query.fold_kana && has_kana_mark(&full) {
                full = compose_kana(&full);
            }
            let original = query.preserve_regex_case.then(|| full.clone());
            if query.ignore_case {
                full.make_ascii_lowercase();
            }
            return self.rank_text(MatchText {
                name: &name,
                full: &full,
                original_name: filename,
                original_full: original.as_deref().unwrap_or(&full),
                prepared: None,
            });
        }
        let mut candidate = query.prepare_candidate_with_kind(path, root, prefer_relative, is_dir);
        let score = self.rank_text(candidate.match_text());
        if query.rank_projection != RankProjection::Extension
            || is_dir.is_some()
            || candidate.extension.is_empty()
        {
            return score;
        }

        // Unknown kinds start with their filename suffix. Only probe the
        // filesystem if removing it for a directory changes the result.
        candidate.extension.clear();
        candidate.extension_visible.clear();
        let directory_score = self.rank_text(candidate.match_text());
        if score != directory_score && resolve_is_dir() {
            directory_score
        } else {
            score
        }
    }
}

// Only canonical kana voicing pairs. Keep regex, half-width forms, path
// identity and every other code point untouched.
fn has_kana_mark(text: &str) -> bool {
    text.contains(['\u{3099}', '\u{309a}'])
}
fn fold_kana(text: &str, enabled: bool) -> std::borrow::Cow<'_, str> {
    if enabled && has_kana_mark(text) {
        compose_kana(text).into()
    } else {
        text.into()
    }
}
const VOICED:&str="ゔがぎぐげござじずぜぞだぢづでどばびぶべぼゞヴガギグゲゴザジズゼゾダヂヅデドバビブベボヷヸヹヺヾ";
const SEMI_VOICED: &str = "ぱぴぷぺぽパピプペポ";

pub(crate) fn has_kana_decomposition(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}') && (VOICED.contains(c) || SEMI_VOICED.contains(c))
}

fn kana_pair(base: char, mark: char) -> Option<char> {
    let (bases, voiced) = match mark {
        '\u{3099}' => ("うかきくけこさしすせそたちつてとはひふへほゝウカキクケコサシスセソタチツテトハヒフヘホワヰヱヲヽ", VOICED),
        '\u{309a}' => ("はひふへほハヒフヘホ", SEMI_VOICED),
        _ => return None,
    };
    bases
        .chars()
        .zip(voiced.chars())
        .find_map(|(b, v)| (base == b).then_some(v))
}
fn kana_units(text: &str) -> impl Iterator<Item = (char, usize)> + '_ {
    let mut chars = text.chars().peekable();
    std::iter::from_fn(move || {
        let base = chars.next()?;
        if let Some(ch) = chars.peek().and_then(|mark| kana_pair(base, *mark)) {
            chars.next();
            Some((ch, 2))
        } else {
            Some((base, 1))
        }
    })
}
fn compose_kana(text: &str) -> String {
    kana_units(text).map(|(c, _)| c).collect()
}

fn normalize_text(text: &str, ignore_case: bool) -> String {
    if ignore_case {
        text.to_ascii_lowercase()
    } else {
        text.to_string()
    }
}

fn normalize_field_path(text: &str, ignore_case: bool) -> String {
    let mut path = text.replace('\\', "/");
    if ignore_case {
        path.make_ascii_lowercase();
    }
    path
}

fn literal_field_value(field: QueryField, value: &str) -> String {
    if matches!(field, QueryField::Path | QueryField::Dir) {
        value.replace('\\', "/")
    } else {
        value.to_string()
    }
}

// Only query-level pipes separate alternatives. Regex groups, nested character
// classes and escaped pipes retain their regex meaning. An exact alternative's
// contents are literal, so its brackets and parentheses cannot hide separators.
fn regex_alternatives(term: &str) -> Vec<&str> {
    let mut alternatives = Vec::new();
    let mut start = 0;
    let mut groups = 0usize;
    // Class position: 0 = opening, 1 = after negation, 2 = after an item.
    let mut classes = Vec::<u8>::new();
    let mut escaped = false;
    for (index, ch) in term.char_indices() {
        let exact = term[start..].starts_with('\'') || term[start..].starts_with("^'");
        if exact {
            if ch == '|' {
                alternatives.push(&term[start..index]);
                start = index + 1;
            }
            continue;
        }
        if escaped {
            escaped = false;
            if let Some(first) = classes.last_mut() {
                *first = 2;
            }
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(first) = classes.last_mut() {
            match ch {
                ']' if *first == 2 => {
                    classes.pop();
                }
                '[' => {
                    *first = 2;
                    classes.push(0);
                }
                '^' if *first == 0 => *first = 1,
                _ => *first = 2,
            }
            continue;
        }
        match ch {
            '[' => classes.push(0),
            '(' => groups += 1,
            ')' => groups = groups.saturating_sub(1),
            '|' if groups == 0 => {
                alternatives.push(&term[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    alternatives.push(&term[start..]);
    alternatives
}

fn normalize_regex_alternatives(term: &str, field: QueryField, ignore_case: bool) -> String {
    regex_alternatives(term)
        .into_iter()
        .filter_map(parse_include_alternative)
        .filter_map(|(exact, value)| {
            if !exact {
                return Some(value);
            }
            let value = literal_field_value(field, &value);
            let (start, end, core) = split_anchor(&value);
            if core.is_empty() {
                return None;
            }
            // Literal query clauses have ASCII-only case folding and strict anchors.
            // Keep adjacent regex flags from changing that contract.
            let literal = core
                .chars()
                .map(|ch| {
                    if ignore_case && ch.is_ascii_alphabetic() {
                        format!("[{}{}]", ch.to_ascii_lowercase(), ch.to_ascii_uppercase())
                    } else {
                        regex::escape(&ch.to_string())
                    }
                })
                .collect::<String>();
            Some(format!(
                "(?-ix:{}{}{})",
                if start { r"\A" } else { "" },
                literal,
                if end { r"\z" } else { "" }
            ))
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn compile_literal_pattern(term: &str, ignore_case: bool) -> Option<LiteralPattern> {
    let normalized = normalize_text(term, ignore_case);
    let (anchored_start, anchored_end, core) = split_anchor(&normalized);
    if core.is_empty() {
        return None;
    }
    let core = core.to_string();
    let core_chars = core.chars().collect::<Vec<_>>();
    Some(LiteralPattern {
        anchored_start,
        anchored_end,
        first_char: core_chars.first().copied(),
        last_char: core_chars.last().copied(),
        core,
        core_chars,
    })
}

fn compile_alternative_set(term: &str, ignore_case: bool) -> AlternativeSet {
    let normalized = normalize_text(term, ignore_case);
    AlternativeSet {
        alternatives: include_alternatives(&normalized)
            .into_iter()
            .filter_map(|candidate| parse_include_alternative(candidate).map(|(_, value)| value))
            .filter_map(|candidate| compile_literal_pattern(&candidate, ignore_case))
            .collect(),
    }
}

fn compile_raw_alternative_set(term: &str, ignore_case: bool) -> AlternativeSet {
    let normalized = normalize_field_path(term, ignore_case);
    AlternativeSet {
        alternatives: include_alternatives(&normalized)
            .into_iter()
            .filter_map(|candidate| compile_literal_pattern(candidate, ignore_case))
            .collect(),
    }
}

fn compile_exact_term_matchers(terms: &[QueryTerm], ignore_case: bool) -> Vec<ExactTermMatcher> {
    let mut counts = BTreeMap::<QueryTerm, usize>::new();
    for term in terms {
        *counts.entry(term.clone()).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(term, count)| {
            // parse_query already removed the exact marker. A second quote is literal.
            let set = AlternativeSet {
                alternatives: compile_literal_pattern(
                    &literal_field_value(term.field, &term.value),
                    ignore_case,
                )
                .into_iter()
                .collect(),
            };
            let unanchored = set
                .alternatives
                .first()
                .is_some_and(|pattern| !pattern.anchored_start && !pattern.anchored_end);
            ExactTermMatcher {
                field: term.field,
                set,
                required_unanchored_count: if unanchored { count } else { 1 },
            }
        })
        .collect()
}

fn compile_non_exact_alternative_set(term: &str, ignore_case: bool) -> AlternativeSet {
    let normalized = normalize_text(term, ignore_case);
    AlternativeSet {
        alternatives: include_alternatives(&normalized)
            .into_iter()
            .filter_map(parse_include_alternative)
            .filter_map(|(exact, candidate)| {
                (!exact)
                    .then(|| compile_literal_pattern(&candidate, ignore_case))
                    .flatten()
            })
            .collect(),
    }
}

fn compile_include_matcher(
    term: &str,
    field: QueryField,
    use_regex: bool,
    ignore_case: bool,
) -> Result<IncludeMatcher, String> {
    if use_regex && token_uses_regex_syntax(term) {
        let pattern = normalize_regex_alternatives(term, field, ignore_case);
        return RegexBuilder::new(&pattern)
            .case_insensitive(ignore_case)
            .build()
            .map(IncludeMatcher::Regex)
            .map_err(|error| format!("invalid regex '{term}': {error}"));
    }
    Ok(IncludeMatcher::Alternatives(
        include_alternatives(term)
            .into_iter()
            .filter_map(parse_include_alternative)
            .filter_map(|(exact, candidate)| {
                compile_literal_pattern(&literal_field_value(field, &candidate), ignore_case)
                    .map(|literal| IncludeAlternative { exact, literal })
            })
            .collect(),
    ))
}

fn build_score_query(
    include_terms: &[QueryTerm],
    exact_terms: &[QueryTerm],
    ignore_case: bool,
) -> String {
    let mut score_query = include_terms
        .iter()
        .flat_map(|term| include_alternatives(&term.value))
        .filter_map(|term| {
            let (_, candidate) = parse_include_alternative(term)?;
            let (_, _, core) = split_anchor(&candidate);
            (!core.is_empty()).then_some(normalize_text(core, ignore_case))
        })
        .collect::<Vec<_>>()
        .join(" ");
    if score_query.is_empty() {
        if let Some(first_exact) = exact_terms.first() {
            score_query = normalize_text(&first_exact.value, ignore_case);
        }
    }
    score_query
}

fn is_subsequence(query: &[char], text: &str) -> bool {
    let mut qi = 0usize;
    for ch in text.chars() {
        if qi < query.len() && ch == query[qi] {
            qi += 1;
        }
    }
    qi == query.len()
}

fn matches_anchored_literal(pattern: &LiteralPattern, text: &str) -> bool {
    if pattern.anchored_start && pattern.anchored_end {
        text == pattern.core
    } else if pattern.anchored_start {
        text.starts_with(&pattern.core)
    } else if pattern.anchored_end {
        text.ends_with(&pattern.core)
    } else {
        text.contains(&pattern.core)
    }
}

fn matches_alternative_set(set: &AlternativeSet, name: &str, full: &str) -> bool {
    set.alternatives.iter().any(|pattern| {
        matches_anchored_literal(pattern, name) || matches_anchored_literal(pattern, full)
    })
}

fn literal_occurrence_count(text: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut search_from = 0;
    while let Some(offset) = text[search_from..].find(needle) {
        count += 1;
        search_from += offset + needle.len();
    }
    count
}

fn matches_exact_term(term: &ExactTermMatcher, candidate: MatchText<'_>) -> bool {
    let (name, full) = candidate.field(term.field);
    if term.required_unanchored_count <= 1 {
        return matches_alternative_set(&term.set, name, full);
    }
    term.set.alternatives.iter().any(|pattern| {
        literal_occurrence_count(name, &pattern.core)
            .max(literal_occurrence_count(full, &pattern.core))
            >= term.required_unanchored_count
    })
}

fn matches_include_literal(pattern: &LiteralPattern, name: &str, full: &str) -> bool {
    let matches = |text: &str| {
        (!pattern.anchored_start || pattern.first_char.is_some_and(|ch| text.starts_with(ch)))
            && (!pattern.anchored_end || pattern.last_char.is_some_and(|ch| text.ends_with(ch)))
            && (text.contains(&pattern.core) || is_subsequence(&pattern.core_chars, text))
    };
    matches(name) || (name != full && matches(full))
}

fn matches_include_matcher(matcher: &ScopedIncludeMatcher, candidate: MatchText<'_>) -> bool {
    let (name, full) = candidate.field(matcher.field);
    match &matcher.matcher {
        // Inline flags can disable case folding for only part of a pattern.
        // The engine must see the same original characters as the highlighter.
        IncludeMatcher::Regex(regex) => match matcher.field {
            QueryField::Any => {
                regex.is_match(candidate.original_name) || regex.is_match(candidate.original_full)
            }
            QueryField::Name => regex.is_match(candidate.original_name),
            field => {
                let prepared = candidate
                    .prepared
                    .expect("scoped regex requires prepared fields");
                let (text, _) = prepared.regex_field(field);
                regex.is_match(&text)
            }
        },
        IncludeMatcher::Alternatives(alternatives) => alternatives.iter().any(|alternative| {
            if alternative.exact {
                matches_anchored_literal(&alternative.literal, name)
                    || matches_anchored_literal(&alternative.literal, full)
            } else {
                matches_include_literal(&alternative.literal, name, full)
            }
        }),
    }
}

fn matches_compiled_query(compiled: &CompiledQuery, candidate: MatchText<'_>) -> bool {
    !compiled.exclude_terms.iter().any(|term| {
        let (name, full) = candidate.field(term.field);
        matches_alternative_set(&term.set, name, full)
    }) && matches_positive_terms(compiled, candidate)
}

fn matches_positive_terms(compiled: &CompiledQuery, candidate: MatchText<'_>) -> bool {
    compiled
        .exact_terms
        .iter()
        .all(|term| matches_exact_term(term, candidate))
        && compiled
            .include_terms
            .iter()
            .all(|matcher| matches_include_matcher(matcher, candidate))
}

fn fallback_score(query: &str, text: &str) -> f64 {
    if query.is_empty() {
        return 0.0;
    }
    let mut score = 0.0;
    if text.contains(query) {
        score += 25.0;
    }
    if text.starts_with(query) {
        score += 30.0;
    }
    score + query.len().min(text.len()) as f64
}

fn bonus_for_alternative_set(set: &ScopedAlternativeSet, candidate: MatchText<'_>) -> f64 {
    let (name, full) = candidate.field(set.field);
    let mut bonus = 0.0;
    if set.set.alternatives.iter().any(|pattern| {
        matches_anchored_literal(pattern, name) || matches_anchored_literal(pattern, full)
    }) {
        bonus += 150.0;
    }
    if set
        .set
        .alternatives
        .iter()
        .any(|pattern| name == pattern.core || full == pattern.core)
    {
        bonus += 150.0;
    }
    bonus
}

fn score_entry(
    matcher: &mut ScoreMatcher,
    compiled: &CompiledQuery,
    candidate: MatchText<'_>,
    run: Option<&mut ScoreRun>,
) -> f64 {
    let mut score = if compiled.score_query.is_empty() {
        0.0
    } else {
        let mut evaluate = |text: &str| {
            #[cfg(test)]
            SKIM_CALLS.set(SKIM_CALLS.get() + 1);
            matcher.fuzzy_match(text, &compiled.score_query)
        };
        match run {
            Some(run) => run.score(candidate.full, evaluate),
            None => evaluate(candidate.full),
        }
        .map(|value| value as f64)
        .unwrap_or_else(|| fallback_score(&compiled.score_query, candidate.full))
    };
    if !compiled.score_query.is_empty() && candidate.name == compiled.score_query {
        score += 1000.0;
    } else if !compiled.score_query.is_empty() && candidate.full == compiled.score_query {
        score += 900.0;
    }
    for term in &compiled.exact_terms {
        if matches_exact_term(term, candidate) {
            score += 800.0;
        }
    }
    for term in &compiled.include_literal_bonus_terms {
        score += bonus_for_alternative_set(term, candidate);
    }
    for (field, pattern) in &compiled.include_exact_bonus_terms {
        let (name, full) = candidate.field(*field);
        if matches_anchored_literal(pattern, name) || matches_anchored_literal(pattern, full) {
            score += 300.0;
            if name == pattern.core {
                score += 300.0;
            }
        }
    }
    score
}

fn chars_equal(left: char, right: char, ignore_case: bool) -> bool {
    if ignore_case && left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

fn exact_positions(text: &str, pattern: &LiteralPattern, ignore_case: bool) -> Vec<usize> {
    let text_chars = text.chars().collect::<Vec<_>>();
    let core_chars = pattern.core.chars().collect::<Vec<_>>();
    if core_chars.is_empty() || core_chars.len() > text_chars.len() {
        return Vec::new();
    }
    for start in 0..=text_chars.len() - core_chars.len() {
        if !core_chars
            .iter()
            .enumerate()
            .all(|(offset, query)| chars_equal(text_chars[start + offset], *query, ignore_case))
        {
            continue;
        }
        if pattern.anchored_start && start != 0 {
            continue;
        }
        if pattern.anchored_end && start + core_chars.len() != text_chars.len() {
            continue;
        }
        return (start..start + core_chars.len()).collect();
    }
    Vec::new()
}

fn fuzzy_positions(text: &str, pattern: &LiteralPattern, ignore_case: bool) -> Vec<usize> {
    if pattern.anchored_start
        && !matches!(pattern.core.chars().next(), Some(first) if text.chars().next().is_some_and(|value| chars_equal(value, first, ignore_case)))
    {
        return Vec::new();
    }
    if pattern.anchored_end
        && !matches!(pattern.core.chars().last(), Some(last) if text.chars().last().is_some_and(|value| chars_equal(value, last, ignore_case)))
    {
        return Vec::new();
    }
    let text_chars = text.chars().collect::<Vec<_>>();
    let query_chars = pattern.core.chars().collect::<Vec<_>>();
    if query_chars.len() <= text_chars.len() {
        for start in 0..=text_chars.len() - query_chars.len() {
            if query_chars
                .iter()
                .enumerate()
                .all(|(offset, query)| chars_equal(text_chars[start + offset], *query, ignore_case))
            {
                return (start..start + query_chars.len()).collect();
            }
        }
    }
    let mut positions = Vec::with_capacity(query_chars.len());
    let mut query_index = 0usize;
    for (index, value) in text_chars.iter().enumerate() {
        if query_index < query_chars.len()
            && chars_equal(*value, query_chars[query_index], ignore_case)
        {
            positions.push(index);
            query_index += 1;
        }
    }
    if query_index == query_chars.len() {
        positions
    } else {
        Vec::new()
    }
}

fn regex_positions(text: &str, regex: &Regex) -> Vec<usize> {
    let mut positions = Vec::new();
    for matched in regex.find_iter(text) {
        if matched.start() == matched.end() {
            continue;
        }
        let start = text[..matched.start()].chars().count();
        let len = text[matched.start()..matched.end()].chars().count();
        positions.extend(start..start + len);
    }
    positions
}

fn add_pattern_positions(
    spans: &mut BTreeSet<usize>,
    candidate: &PreparedCandidate,
    field: QueryField,
    pattern: &LiteralPattern,
    exact: bool,
    ignore_case: bool,
) {
    if field != QueryField::Any {
        let (text, offset) = match field {
            QueryField::Any => unreachable!(),
            QueryField::Name => (candidate.filename.clone(), candidate.filename_start),
            QueryField::Path => (
                candidate.visible[candidate.field_path_bytes.clone()].replace('\\', "/"),
                candidate.field_path_start,
            ),
            QueryField::Dir => (
                candidate.directory_visible.replace('\\', "/"),
                candidate.field_path_start,
            ),
            QueryField::Ext => (
                candidate.extension_visible.clone(),
                candidate.extension_start,
            ),
        };
        let hits = if exact {
            exact_positions(&text, pattern, ignore_case)
        } else {
            fuzzy_positions(&text, pattern, ignore_case)
        };
        spans.extend(hits.into_iter().map(|position| offset + position));
        return;
    }
    let filename_hits = if exact {
        exact_positions(&candidate.filename, pattern, ignore_case)
    } else {
        fuzzy_positions(&candidate.filename, pattern, ignore_case)
    };
    if !filename_hits.is_empty() {
        spans.extend(
            filename_hits
                .into_iter()
                .map(|position| candidate.filename_start + position),
        );
        return;
    }
    let visible_hits = if exact {
        exact_positions(&candidate.visible, pattern, ignore_case)
    } else {
        fuzzy_positions(&candidate.visible, pattern, ignore_case)
    };
    spans.extend(visible_hits);
}

impl PreparedCandidate {
    fn regex_field(&self, field: QueryField) -> (std::borrow::Cow<'_, str>, usize) {
        match field {
            QueryField::Any => unreachable!("unscoped regex tries basename and path"),
            QueryField::Name => (self.filename.as_str().into(), self.filename_start),
            QueryField::Path => (
                self.visible[self.field_path_bytes.clone()]
                    .replace('\\', "/")
                    .into(),
                self.field_path_start,
            ),
            QueryField::Dir => (
                self.directory_visible.replace('\\', "/").into(),
                self.field_path_start,
            ),
            QueryField::Ext => (self.extension_visible.as_str().into(), self.extension_start),
        }
    }
}

fn collect_spans(compiled: &CompiledQuery, candidate: &PreparedCandidate) -> Vec<usize> {
    let mut spans = BTreeSet::new();
    let text = candidate.match_text();
    for term in &compiled.exact_terms {
        let (name, full) = text.field(term.field);
        if let Some(pattern) = term.set.alternatives.iter().find(|pattern| {
            matches_anchored_literal(pattern, name) || matches_anchored_literal(pattern, full)
        }) {
            add_pattern_positions(
                &mut spans,
                candidate,
                term.field,
                pattern,
                true,
                compiled.ignore_case,
            );
        }
    }
    for matcher in &compiled.include_terms {
        let (name, full) = text.field(matcher.field);
        match &matcher.matcher {
            IncludeMatcher::Regex(regex) => {
                if matcher.field == QueryField::Any {
                    let filename_hits = regex_positions(&candidate.filename, regex);
                    if filename_hits.is_empty() {
                        spans.extend(regex_positions(&candidate.visible, regex));
                    } else {
                        spans.extend(
                            filename_hits
                                .into_iter()
                                .map(|position| candidate.filename_start + position),
                        );
                    }
                } else {
                    let (text, offset) = candidate.regex_field(matcher.field);
                    spans.extend(
                        regex_positions(&text, regex)
                            .into_iter()
                            .map(|position| offset + position),
                    );
                }
            }
            IncludeMatcher::Alternatives(alternatives) => {
                if let Some(alternative) = alternatives.iter().find(|alternative| {
                    if alternative.exact {
                        matches_anchored_literal(&alternative.literal, name)
                            || matches_anchored_literal(&alternative.literal, full)
                    } else {
                        matches_include_literal(&alternative.literal, name, full)
                    }
                }) {
                    add_pattern_positions(
                        &mut spans,
                        candidate,
                        matcher.field,
                        &alternative.literal,
                        alternative.exact,
                        compiled.ignore_case,
                    );
                }
            }
        }
    }
    if let Some(raw) = &candidate.original_visible {
        let mut offset = 0;
        let mut mapped = Vec::new();
        for (i, (_, width)) in kana_units(raw).enumerate() {
            if spans.contains(&i) {
                mapped.extend(offset..offset + width);
            }
            offset += width;
        }
        return mapped;
    }
    spans.into_iter().collect()
}

#[cfg(test)]
#[test]
fn tc_155_filelist_score_run_pair_keeps_matches_and_misses_in_order() {
    for query in ["aaa", "llt", "00t"] {
        let compiled = CompiledQuery::compile(
            query,
            QueryOptions {
                use_regex: false,
                ignore_case: false,
            },
        )
        .unwrap();
        let runs = SkimRuns::default();
        let mut rankers = [compiled.ranker(), compiled.ranker_with_runs(Some(&runs))];
        let mut calls = [0; 2];
        let expected = |path: &Path| {
            let candidate = compiled.prepare_candidate_with_kind(path, None, false, Some(false));
            compiled
                .evaluate(&candidate, EvidenceLevel::RankOnly)
                .map(|result| result.score)
        };
        for i in 0..100 {
            let first = i % 2 == 0;
            let path = match (query, first) {
                _ if i % 7 == 6 => "other.txt".to_owned(),
                ("aaa", true) => format!("part0000/keep-aaa-{i:07}.txt"),
                ("aaa", false) => "keep-aaa-1.txt".to_owned(),
                ("llt", true) => format!("items/{:07}-ll-t.txt", 1200 + i),
                ("llt", false) => format!("items/{:07}-bllt.txt", 1200 + i),
                (_, true) => "000.txt".to_owned(),
                (_, false) => "x0-0-t".to_owned(),
            };
            let expected = expected(Path::new(&path));
            for (ranker, count) in rankers.iter_mut().zip(&mut calls) {
                let before = SKIM_CALLS.get();
                let score = ranker.rank_path(
                    Path::new(&path),
                    None,
                    false,
                    Some(false),
                    || unreachable!(),
                );
                *count += SKIM_CALLS.get() - before;
                assert_eq!(score, expected, "{query} {path}");
            }
        }
        assert!(!runs.uniform());
        assert_eq!(runs.independent(), query == "00t");
        assert_eq!(calls, [2, 2], "{query}");
        if query == "00t" {
            let path = Path::new("b00Tt");
            for ranker in &mut rankers {
                assert_eq!(
                    ranker.rank_path(path, None, false, Some(false), || unreachable!()),
                    expected(path)
                );
            }
            assert!(!runs.independent());
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_rank_reuses_only_equivalent_skim_inputs_in_a_run() {
    let compiled = CompiledQuery::compile(
        "doc",
        QueryOptions {
            use_regex: false,
            ignore_case: false,
        },
    )
    .unwrap();
    let names = [
        "doc-ab01.rs",
        "doc-qx27.rs",
        "doc-qx28.rs",
        "doc-dx28.rs",
        "doc-dX28.rs",
        "doc.dX28.rs",
    ];
    let expected = names.map(|s| {
        let p = compiled.prepare_candidate(Path::new(s), None, false);
        compiled
            .evaluate(&p, EvidenceLevel::WithSpans)
            .unwrap()
            .score
    });
    let mut ranker = compiled.ranker();
    let before = SKIM_CALLS.get();
    let actual = names.map(|s| {
        ranker
            .rank_path(Path::new(s), None, false, Some(false), || {
                panic!("no kind lookup")
            })
            .unwrap()
    });
    assert_eq!(actual, expected);
    assert_eq!(SKIM_CALLS.get() - before, 4);
}

#[cfg(test)]
#[test]
fn tc_155_rank_skips_ascii_precheck_only_for_dense_runs_and_resumes_after_a_miss() {
    let compiled = CompiledQuery::compile(
        "z1",
        QueryOptions {
            use_regex: false,
            ignore_case: true,
        },
    )
    .unwrap();
    let mut ranker = compiled.ranker();
    let mut matches = |s: &str| {
        ranker
            .rank_path(Path::new(s), None, false, None, || panic!("no kind lookup"))
            .is_some()
    };
    let start = ASCII_PRECHECKS.get();
    for _ in 0..10 {
        assert!(matches("Z-1"));
        assert!(!matches("none"));
    }
    assert_eq!(ASCII_PRECHECKS.get(), start + 20, "skipped isolated hits");
    for _ in 0..8 {
        assert!(matches("Z-1"));
    }
    assert_eq!(ASCII_PRECHECKS.get(), start + 28);
    assert!(matches("z-11"));
    assert!(matches("z1.txt"));
    assert!(!matches("1Z"));
    assert_eq!(ASCII_PRECHECKS.get(), start + 28, "rechecked a dense hit");
    assert!(!matches("1Z"));
    assert!(matches("Z-1"));
    assert_eq!(ASCII_PRECHECKS.get(), start + 30);
}

#[cfg(test)]
#[test]
fn tc_155_rank_rejects_out_of_order_ascii_before_repeated_display_conversion() {
    // The root contains every required byte. Only the relative path can
    // contribute here. Decomposed kana makes display conversion observable.
    #[cfg(windows)]
    let root = Path::new(r"D:\1a2");
    #[cfg(not(windows))]
    let root = Path::new("/1a2");
    let miss = root.join("dir").join("か\u{3099}く-2a1.txt");
    let hit = root.join("dir").join("か\u{3099}く-1-A-2.txt");
    let query = CompiledQuery::compile(
        "が1a2",
        QueryOptions {
            use_regex: false,
            ignore_case: true,
        },
    )
    .unwrap();
    let mut ranker = query.ranker();
    let mut score =
        |path: &Path| ranker.rank_path(path, Some(root), true, None, || panic!("no kind lookup"));
    assert!(score(&miss).is_none());
    let before = OWNED_DISPLAY_COUNT.get();
    assert!(score(&miss).is_none());
    assert_eq!(OWNED_DISPLAY_COUNT.get(), before, "second miss");
    assert!(score(&hit).is_some());
    assert!(score(&miss).is_none());
    assert!(score(&hit).is_some());
}

#[cfg(test)]
#[test]
fn tc_155_rank_sequence_filter_never_suppresses_a_possible_match() {
    #[cfg(windows)]
    let root = Path::new(r"D:\base\Doc1234567890");
    #[cfg(not(windows))]
    let root = Path::new("/base/Doc1234567890");
    let mut paths = vec![
        root.to_owned(),
        root.join("plain"),
        root.join("1z2-z3"),
        root.join("Z1a2b3.TXT"),
        root.join("1z").join("x-a2").join("3"),
        root.join("12345678").join("90"),
        root.join("1234567890"),
        root.join("11-11"),
        root.join("か\u{3099}1A2"),
        root.join(".z").join("A1a2"),
        root.join("A1a2").join("."),
        Path::new("outside").join("z12-a3"),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        paths.push(root.join(std::ffi::OsStr::from_bytes(b"z1\xff2a3")));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        paths.push(root.join(std::ffi::OsString::from_wide(&[90, 49, 0xd800, 50, 51])));
        paths.push(r"\\?\D:\base\Doc1234567890\z1\2a3".into());
        paths.push(r"\\?\UNC\server\share\z123".into());
        paths.push(root.join(r"p\\?\D:\z1\2a3"));
    }
    for (q, regex) in [
        ("123", false),
        ("11", false),
        ("'1234567890", false),
        ("z1a2", false),
        ("^Z1", false),
        ("txt$", false),
        ("name:Doc12", false),
        ("name:Z123|plain", false),
        ("!plain 1a2", false),
        ("が1a2", false),
        ("none|Z 12", false),
        ("^z.*3$|plain", true),
        (r"(?i:Z\d+) 12", true),
    ] {
        for ignore_case in [false, true] {
            let compiled = CompiledQuery::compile(
                q,
                QueryOptions {
                    use_regex: regex,
                    ignore_case,
                },
            )
            .unwrap();
            let mut ranker = compiled.ranker();
            for relative in [true, false] {
                for path in &paths {
                    let candidate = compiled.prepare_candidate(path, Some(root), relative);
                    let expected = compiled
                        .evaluate(&candidate, EvidenceLevel::WithSpans)
                        .map(|m| m.score);
                    ranker.hit_run = 0;
                    assert_eq!(
                        ranker.rank_path(path, Some(root), relative, None, || panic!(
                            "unexpected kind lookup"
                        )),
                        expected,
                        "{q:?} {ignore_case} {relative} {path:?}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_rank_skips_display_when_a_required_character_is_missing() {
    // A decomposed kana mark normally forces display normalization.
    let path = Path::new("src/か\u{3099}く.txt");
    for query in ["がQ", "name:が7", "'がQ", "abc|が Q"] {
        let compiled = CompiledQuery::compile(
            query,
            QueryOptions {
                use_regex: false,
                ignore_case: true,
            },
        )
        .unwrap();
        let before = OWNED_DISPLAY_COUNT.get();
        let result = compiled
            .ranker()
            .rank_path(path, None, false, None, || panic!("no probes"));
        assert!(result.is_none(), "{query}");
        assert_eq!(OWNED_DISPLAY_COUNT.get(), before, "{query}");
    }
}

#[cfg(test)]
#[test]
fn tc_155_rank_borrows_filelist_paths_with_the_same_scores_as_highlighting() {
    #[cfg(windows)]
    let root = Path::new(r"D:\Work\Project");
    #[cfg(not(windows))]
    let root = Path::new("/Work/Project");
    let short = root.join("資料").join("Zeta-01.TXT");
    let long = root.join(format!("{}_Zeta.txt", "表".repeat(120)));
    let mut paths = vec![
        short.clone(),
        root.join("dir/./Zeta-02.TXT"),
        root.join("テスト/か\u{3099}.txt"),
        long.clone(),
        root.join("obj//.hidden"),
        root.join("."),
        root.to_owned(),
        root.with_file_name("Project2").join("Zeta-03.txt"),
        Path::new(r"\\server\share\Zeta.TXT").to_owned(),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        paths.push(root.join(std::ffi::OsStr::from_bytes(b"Zeta-\xff.txt")));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        paths.push(root.join(std::ffi::OsString::from_wide(&[0xd800, 90])));
        paths.push(r"\\?\D:\Work\Project\資料\Zeta-01.TXT".into());
        paths.push(r"\\?\UNC\server\share\Zeta.TXT".into());
        paths.push(root.join(r"dir\\?\C:\Zeta.txt"));
    }
    for (query, use_regex) in [
        ("zeta", false),
        ("Zt1", false),
        ("01", false),
        ("'Zeta !vendor", false),
        ("'Zeta 'Zeta", false),
        ("'資料", false),
        ("name:01|hidden", false),
        ("none|が txt", false),
        ("がT", false),
        ("!notfound", false),
        ("name:Zeta|.hidden", true),
        ("none|.hidden", true),
        (r"(?i:ZETA) txt", true),
        ("^ze|資料", false),
        ("name:TXT$", false),
        ("!Zeta", false),
        ("が", false),
        (r"name:(?-i:Zeta)-\d+", true),
        (r"(?-i:Zeta)|資料", true),
    ] {
        for ignore_case in [true, false] {
            let compiled = CompiledQuery::compile(
                query,
                QueryOptions {
                    use_regex,
                    ignore_case,
                },
            )
            .unwrap();
            let mut ranker = compiled.ranker();
            for (root, relative) in [(Some(root), true), (Some(root), false), (None, true)] {
                for path in &paths {
                    let candidate =
                        compiled.prepare_candidate_with_kind(path, root, relative, Some(false));
                    let expected = compiled
                        .evaluate(&candidate, EvidenceLevel::WithSpans)
                        .map(|m| m.score);
                    let before = OWNED_DISPLAY_COUNT.get();
                    let score =
                        ranker.rank_path(path, root, relative, Some(false), || panic!("no probes"));
                    assert_eq!(
                        score, expected,
                        "{query} {ignore_case} {path:?} {root:?} {relative}"
                    );
                    if path == &short || path == &long {
                        assert_eq!(
                            OWNED_DISPLAY_COUNT.get(),
                            before,
                            "borrow the ordinary path"
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_ignore_path_skips_unrelated_search_fields() {
    let root = Path::new("root");
    for ignore_case in [false, true] {
        for prefer_relative in [false, true] {
            let scope = QueryScope {
                root: Some(root),
                prefer_relative,
                ignore_case,
            };
            for term in [
                "hidden",
                "日本語/Dir",
                "^Name",
                "END$",
                "a|b",
                "'quote",
                "root",
            ] {
                let compiled = CompiledIgnoreTerms::compile(&[term.to_owned()], ignore_case);
                for path in [
                    "Hidden/Name",
                    "日本語/Dir/abc",
                    "Name",
                    "abc\\END",
                    "'quote",
                    "no-match",
                ] {
                    let path = root.join(path);
                    let expected =
                        compiled.matches(&PreparedCandidate::from_path(&path, scope, None, false));
                    let before = PreparedCandidate::full_preparation_count();
                    assert_eq!(
                        compiled.matches_path(&path, scope),
                        expected,
                        "{path:?} {term}"
                    );
                    assert_eq!(PreparedCandidate::full_preparation_count(), before);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_ignore_borrows_common_paths_and_preserves_display_scope() {
    let root = Path::new("root");
    for relative in [true, false] {
        for ignore_case in [true, false] {
            let scope = QueryScope {
                root: Some(root),
                prefer_relative: relative,
                ignore_case,
            };
            for term in [
                "^root/",
                "^dir/",
                "^name",
                "a|b",
                "日本語",
                "end$",
                "^name$",
                "abc/end",
            ] {
                let compiled = CompiledIgnoreTerms::compile(&[term.into()], ignore_case);
                for path in [
                    root,
                    Path::new("root/dir/name"),
                    Path::new("root/./dir/name"),
                    Path::new("root/日本語/a"),
                    Path::new("root/ABC/END"),
                    Path::new("other/abc/END"),
                    Path::new(r"root/abc\END"),
                ] {
                    let expected =
                        compiled.matches(&PreparedCandidate::from_path(path, scope, None, false));
                    let before = OWNED_DISPLAY_COUNT.get();
                    assert_eq!(
                        compiled.matches_path(path, scope),
                        expected,
                        "{term} {path:?}"
                    );
                    assert_eq!(
                        OWNED_DISPLAY_COUNT.get(),
                        before,
                        "avoid display allocation for ordinary paths"
                    );
                }
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStrExt;
                    let path = Path::new(std::ffi::OsStr::from_bytes(b"root/dir/\xffEND"));
                    assert_eq!(
                        compiled.matches_path(path, scope),
                        compiled.matches(&PreparedCandidate::from_path(path, scope, None, false))
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_globs_borrow_only_an_unchanged_child_name() {
    #[cfg(windows)]
    let root = Path::new(r"D:\work\Root");
    #[cfg(not(windows))]
    let root = Path::new("/work/Root");
    let rules_text = vec![
        (r"(?:^|/)k[^/]*\.s$".to_string(), false),
        (r"(?:^|/)bulk\-000[^/]*\.txt$".to_string(), false),
        (r"(?:^|/)Root$".to_string(), false),
        (r"(?:^|/)[^/]*\.tmp$".to_string(), false),
    ];
    let patterns = crate::ignore_list::Patterns::compile(&rules_text)
        .unwrap()
        .unwrap();
    let mut rules = crate::ignore_list::IgnoreRules::from(Vec::new());
    rules.patterns = Some(patterns.clone());
    for ignore_case in [false, true] {
        let matcher = CompiledIgnoreTerms::from_rules(&rules, ignore_case);
        let check = |path: &Path, base: &Path, fast: bool| {
            let scope = QueryScope {
                root: Some(base),
                prefer_relative: true,
                ignore_case,
            };
            let mut scratch = String::from("unused");
            let hit = matcher
                .matches_entry_buffered(path, scope, &mut scratch, || panic!("file-only rule"));
            let expected =
                crate::path_utils::display_path_with_mode(path, base, true).replace('\\', "/");
            assert_eq!(
                hit,
                patterns.matches(&expected, ignore_case, || false),
                "{path:?}, {base:?}, {expected:?}"
            );
            if fast {
                assert_eq!(scratch, "unused", "projected {path:?}");
            }
        };
        for name in [
            "K-test.S",
            "K.ſ",
            "bulk-0002.txt",
            "BULK-9999.TXT",
            "資料.tmp",
            "k日\n本.s",
            "Root",
            "not-here",
        ] {
            check(&root.join(name), root, true);
            check(&root.join("保管").join("dir").join(name), root, true);
            check(&root.join(format!("sub\\{name}")), root, true);
        }
        for tail in [
            ".",
            "..",
            "",
            "dir/..",
            "k.s/",
            "k.s/.",
            "bulk-0001.txt/child",
            "dir\\",
            "file.",
            "k.s\\..",
        ] {
            check(&root.join(tail), root, false);
        }
        check(root, root, false);
        check(&root.join("k.s"), &root.join("k.s"), false);
        check(Path::new("Root"), Path::new(""), false);
        check(Path::new("RootX/sub/K.s"), Path::new("Root"), false);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = std::ffi::OsStr::from_bytes(b"k\xff.s");
            check(&root.join(bad), root, false);
            check(&root.join(bad).join("k.s"), root, false);
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let bad = std::ffi::OsString::from_wide(&[b'k' as u16, 0xd800, 46, 115]);
            check(&root.join(bad), root, false);
            for (dir, path) in [
                (r"\\?\D:\Root", r"\\?\D:\Root\sub\K.s"),
                (r"\\?\UNC\s\share", r"\\?\UNC\s\share\k.s"),
                (r"D:\work\Root", r"D:\work\Root\prefix\\?\K.s"),
                (r"D:\work\Root", r"D:\work\Root\K.s:stream"),
            ] {
                check(Path::new(path), Path::new(dir), false);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_skips_normalization_for_literal_name_misses() {
    let mut rules = crate::ignore_list::IgnoreRules::from(Vec::new());
    let patterns = crate::ignore_list::Patterns::compile(&[
        (r"(?:^|/)key\.txt$".into(), false),
        (r"(?:^|/)S\+1$".into(), false),
    ])
    .unwrap()
    .unwrap();
    rules.patterns = Some(patterns.clone());
    let root = Path::new("Root");
    for ignore_case in [false, true] {
        let matcher = CompiledIgnoreTerms::from_rules(&rules, ignore_case);
        let scope = QueryScope {
            root: Some(root),
            prefer_relative: true,
            ignore_case,
        };
        let matches = |path: &Path| {
            matcher.matches_entry_buffered(path, scope, &mut String::new(), || {
                panic!("file rule requested metadata")
            })
        };
        let before = IGNORE_ROOT_WALKS.get();
        assert!(!matches(Path::new("Root/src/other.txt")));
        assert!(!matches(Path::new(r"Root\folder\not-key.txt")));
        assert_eq!(IGNORE_ROOT_WALKS.get(), before);

        let check = |path: &Path| {
            let relative = ignore_relative_path(path, root, &mut String::new()).to_owned();
            assert_eq!(
                matches(path),
                patterns.matches(&relative, ignore_case, || false),
                "{path:?}, {relative:?}, fold={ignore_case}"
            );
        };
        for path in [
            "Root/key.txt",
            "Root/KEY.TXT",
            "Root/key.txt/",
            "Root/key.txt/.",
            "Root/key.txt/other",
            "Root/./key.txt",
            "Root/S+1",
            "Root/ſ+1",
            "Root/Key.txt",
            "Root/../S+1",
            "Root/日本語/key.txt",
            "Root",
            "",
            r"mixed/path\key.txt",
            r"C:key.txt",
            r"\\?\C:\Root\key.txt",
            r"\\server\share\key.txt",
        ] {
            check(Path::new(path));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            check(Path::new(std::ffi::OsStr::from_bytes(b"Root/\xff/key.txt")));
            check(Path::new(std::ffi::OsStr::from_bytes(b"Root/\xfe.txt")));
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let bad = std::ffi::OsString::from_wide(&[0xd800]);
            check(&root.join(bad).join("key.txt"));
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_skips_exact_root_walk_and_preserves_component_boundaries() {
    #[cfg(windows)]
    let root = Path::new(r"D:\work\projects\Root");
    #[cfg(not(windows))]
    let root = Path::new("/work/projects/Root");
    let mut scratch = String::new();
    let before = IGNORE_ROOT_WALKS.get();
    let child = root.join("docs").join("資料.txt");
    assert_eq!(
        ignore_relative_path(&child, root, &mut scratch),
        "docs/資料.txt"
    );
    assert_eq!(IGNORE_ROOT_WALKS.get(), before);

    let check = |path: &Path, root: &Path| {
        assert_eq!(
            ignore_relative_path(path, root, &mut String::new()),
            display_path_with_mode(path, root, true).replace('\\', "/"),
            "{root:?} {path:?}"
        );
    };
    for tail in [
        "",
        "2/file",
        "/",
        "//dir/item",
        "/./file",
        "/dir/.",
        "/dir/item/",
        "/../file",
        "/.hidden",
        "/x//y/./z",
        "/.//dir/../a.",
        r"/sub\folder\file",
    ] {
        check(Path::new(&format!("{}{tail}", root.display())), root);
    }
    #[cfg(windows)]
    for (dir, path) in [
        (r"\\?\C:\Root", r"\\?\C:\Root\dir\file"),
        (r"C:\Root", r"C:\Root\dir\\?\D:\file"),
        (r"C:\Root", r"C:\Root\dir\."),
        (r"C:\Root", r"C:\Root\\child"),
        (r"\\server\share", r"\\server\share\child"),
        (r"C:relative", r"C:relative\dir\file"),
    ] {
        check(Path::new(path), Path::new(dir));
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_reuses_slash_buffer_and_preserves_relative_display() {
    let root = std::env::temp_dir().join("Root");
    let mut scratch = String::with_capacity(512);
    let buf = scratch.as_ptr();
    for path in [
        root.join("plain.txt"),
        root.join("folder").join("日本語.txt"),
        root.join(r"mixed\slash/Example.TXT"),
        root.join("dir/./file"),
        root.join("nested/../file"),
        root.clone(),
        root.with_file_name("Root-other").join("sibling.txt"),
    ] {
        let expected = display_path_with_mode(&path, &root, true).replace('\\', "/");
        let got = ignore_relative_path(&path, &root, &mut scratch);
        assert_eq!(got, expected);
        assert_eq!(scratch.as_ptr(), buf);
    }
    let leaf = root.join("plain.txt");
    assert_eq!(
        ignore_relative_path(&leaf, &root, &mut scratch).as_ptr(),
        leaf.file_name().unwrap().to_str().unwrap().as_ptr()
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = root.join(std::ffi::OsStr::from_bytes(b"dir/\xff.bin"));
        assert_eq!(
            ignore_relative_path(&path, &root, &mut scratch),
            "dir/\u{fffd}.bin"
        );
    }
    #[cfg(windows)]
    for (dir, file) in [
        (r"\\?\D:\Root", r"\\?\D:\Root\sub\file"),
        (r"\\?\UNC\host\share", r"\\?\UNC\host\share\sub\file"),
        (r"\\?\D:\Root", r"D:\Root\sub\file"),
        (r"D:\Root", r"\\?\D:\Root\sub\file"),
        (r"\\?\D:\Root", r"\\?\D:\Root\.\file"),
        (r"D:\Root", r"E:\outside"),
    ] {
        let (root, path) = (Path::new(dir), Path::new(file));
        assert_eq!(
            ignore_relative_path(path, root, &mut scratch),
            display_path_with_mode(path, root, true).replace('\\', "/")
        );
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_reuses_buffer_across_v2_rules_and_probes_only_directories() {
    let mut rules = crate::ignore_list::IgnoreRules::from(vec!["legacy".into()]);
    rules.patterns = crate::ignore_list::Patterns::compile(&[
        (r"(?:^|/)zeta\.txt$".into(), false),
        (r"^sub/dir$".into(), true),
        (r"^sub/dir/".into(), false),
    ])
    .unwrap();
    let root = std::env::temp_dir().join("Root");
    let mut scratch = String::new();
    for fold in [true, false] {
        let matcher = CompiledIgnoreTerms::from_rules(&rules, fold);
        let scope = QueryScope {
            root: Some(&root),
            prefer_relative: true,
            ignore_case: fold,
        };
        for (relative, dir, expected, probe) in [
            ("LEGACY.txt", false, fold, false),
            ("dir/legacy.txt", false, true, false),
            ("sub/Zeta.txt", true, fold, false),
            ("sub/dir", false, false, true),
            ("sub/dir", true, true, true),
            ("sub/dir/deep", false, true, false),
            ("sub/dir2", true, false, false),
            ("sub/zeta.txt", false, true, false),
        ] {
            let mut called = false;
            let got =
                matcher.matches_entry_buffered(&root.join(relative), scope, &mut scratch, || {
                    called = true;
                    dir
                });
            assert_eq!((got, called), (expected, probe), "{relative}");
        }
    }
}

#[cfg(test)]
#[test]
fn tc_155_filelist_ignore_path_only_set_skips_kind_lookup() {
    let patterns = crate::ignore_list::Patterns::compile(&[
        (r"(?:^|/)zeta\.txt$".into(), false),
        (r"^docs/[^/]*\.md$".into(), false),
    ])
    .unwrap()
    .unwrap();
    assert!(!patterns.has_directories());
    for fold in [false, true] {
        for (name, expected) in [
            ("日本語/Zeta.txt", fold),
            ("zeta.txt", true),
            ("azeta.txt", false),
            ("docs/説明.md", true),
            ("docs/sub/file.md", false),
            ("zeta.txt.bak", false),
        ] {
            assert_eq!(
                patterns.matches(name, fold, || panic!("unexpected probe")),
                expected
            );
        }
    }
}

use clap::{CommandFactory, FromArgMatches, Parser, ValueEnum};
use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use crate::actions::AuthorizedActionMode;
use crate::command_exec::CommandTemplate;
use crate::search::SearchSortMode as RuntimeSortMode;
use crate::search_catalog::validate_catalog_name;

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub(super) enum CliEntryType {
    #[default]
    All,
    #[value(aliases = ["files", "f"])]
    File,
    #[value(aliases = ["folders", "directory", "directories", "dir", "d"])]
    Folder,
}

impl CliEntryType {
    pub(super) fn include_flags(self) -> (bool, bool) {
        match self {
            Self::All => (true, true),
            Self::File => (true, false),
            Self::Folder => (false, true),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub(super) enum CliIndexSource {
    #[default]
    Auto,
    Filelist,
    Walker,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(super) enum CliColorMode {
    Auto,
    Always,
    #[default]
    Never,
}

impl CliColorMode {
    pub(super) fn enabled(self, no_color_is_set: bool) -> bool {
        match self {
            Self::Auto => !no_color_is_set,
            Self::Always => true,
            Self::Never => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(super) enum CliSortMode {
    #[default]
    Score,
    NameAsc,
    NameDesc,
    PathAsc,
    PathDesc,
    ModifiedDesc,
    ModifiedAsc,
    CreatedDesc,
    CreatedAsc,
    SizeDesc,
    SizeAsc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(super) enum CliAction {
    #[default]
    Print,
    Open,
    Reveal,
}

impl CliAction {
    pub(super) fn authorized_mode(self) -> Option<AuthorizedActionMode> {
        match self {
            Self::Print => None,
            Self::Open => Some(AuthorizedActionMode::ExecuteOrOpen),
            Self::Reveal => Some(AuthorizedActionMode::Reveal),
        }
    }
}

impl From<CliSortMode> for RuntimeSortMode {
    fn from(value: CliSortMode) -> Self {
        match value {
            CliSortMode::Score => Self::Score,
            CliSortMode::NameAsc => Self::NameAsc,
            CliSortMode::NameDesc => Self::NameDesc,
            CliSortMode::PathAsc => Self::PathAsc,
            CliSortMode::PathDesc => Self::PathDesc,
            CliSortMode::ModifiedDesc => Self::ModifiedDesc,
            CliSortMode::ModifiedAsc => Self::ModifiedAsc,
            CliSortMode::CreatedDesc => Self::CreatedDesc,
            CliSortMode::CreatedAsc => Self::CreatedAsc,
            CliSortMode::SizeDesc => Self::SizeDesc,
            CliSortMode::SizeAsc => Self::SizeAsc,
        }
    }
}

#[derive(Clone, Parser, Debug)]
#[command(name = "flistwalker")]
#[command(about = "Find files and folders with fuzzy search")]
#[command(version)]
pub struct Args {
    /// Query using fuzzy matching, fzf-style operators, and name:/path:/dir:/ext: fields. Quote the complete QUERY in a shell.
    #[arg(default_value = "", value_name = "QUERY")]
    pub(super) query: String,

    /// Check for a newer release without installing it.
    #[arg(long, default_value_t = false, exclusive = true)]
    pub(super) check_update: bool,

    /// Check for and install the latest supported release.
    #[arg(long, default_value_t = false, exclusive = true)]
    pub(super) update: bool,

    /// Root directory to search (defaults to the current directory).
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["use_default_root", "saved_root", "named_root", "preset", "list_saved_roots"]
    )]
    pub(super) root: Option<PathBuf>,

    /// Search using the persisted default root.
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with_all = ["root", "saved_root", "named_root", "preset", "list_saved_roots"]
    )]
    pub(super) use_default_root: bool,

    /// Search using a one-based index from the persisted saved roots.
    #[arg(
        long,
        value_name = "INDEX",
        requires = "cli",
        conflicts_with_all = ["root", "use_default_root", "named_root", "preset", "list_saved_roots"]
    )]
    pub(super) saved_root: Option<usize>,

    /// Search using a configured named root.
    #[arg(
        long,
        value_name = "NAME",
        requires = "cli",
        conflicts_with_all = ["root", "use_default_root", "saved_root", "preset", "list_saved_roots"]
    )]
    pub(super) named_root: Option<String>,

    /// Apply a saved pure-search preset in batch or interactive CLI mode.
    #[arg(
        long,
        value_name = "NAME",
        requires = "cli",
        conflicts_with_all = [
            "root", "use_default_root", "saved_root", "named_root", "entry_type", "max_depth", "follow_links", "regex",
            "case_sensitive", "source", "ignore_file", "no_ignore", "sort", "create_filelist",
            "list_saved_roots", "query"
        ]
    )]
    pub(super) preset: Option<String>,

    /// Maximum number of paths to return.
    #[arg(long, default_value_t = 1000)]
    pub(super) limit: usize,

    /// Maximum candidate depth below the search root (root children are depth 1).
    #[arg(long, value_name = "N", conflicts_with = "create_filelist")]
    pub(super) max_depth: Option<NonZeroUsize>,

    /// Include descendants of directory symbolic links and junctions.
    #[arg(long, default_value_t = false)]
    pub(super) follow_links: bool,

    /// Print paths without opening the GUI.
    #[arg(long, default_value_t = false)]
    pub(super) cli: bool,

    /// Run the interactive terminal selector.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) interactive: bool,

    /// Highlight matched text in CLI output (auto, always, or never).
    #[arg(
        long,
        value_enum,
        num_args = 0..=1,
        default_missing_value = "auto",
        requires = "cli"
    )]
    pub(super) color: Option<CliColorMode>,

    /// Print absolute paths instead of paths relative to the root.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) absolute: bool,

    /// Terminate each output path with NUL instead of a newline.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) print0: bool,

    /// Exit 1 for an empty batch after limiting (including --limit 0).
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with = "interactive"
    )]
    pub(super) fail_no_match: bool,

    /// Select files, folders, or both (aliases: files/f, folders/directory/directories/dir/d).
    #[arg(
        long = "type",
        value_enum,
        default_value_t = CliEntryType::All,
        requires = "cli"
    )]
    pub(super) entry_type: CliEntryType,

    /// Interpret QUERY as a regular expression.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) regex: bool,

    /// Match QUERY and ignore terms case-sensitively.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) case_sensitive: bool,

    /// Choose automatic FileList preference, FileList only, or walker only.
    #[arg(long, value_enum, default_value_t = CliIndexSource::Auto, requires = "cli")]
    pub(super) source: CliIndexSource,

    /// Read only PATH instead of global and root Ignore Lists.
    #[arg(
        long,
        value_name = "PATH",
        requires = "cli",
        conflicts_with = "no_ignore"
    )]
    pub(super) ignore_file: Option<PathBuf>,

    /// Format of --ignore-file (default: v1).
    #[arg(long, requires = "ignore_file", value_parser = ["v1", "v2"])]
    pub(super) ignore_format: Option<String>,

    /// Disable ignore-list filtering.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) no_ignore: bool,

    /// Write indexing/search progress and limit warnings to standard error (batch CLI only).
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with = "interactive"
    )]
    pub(super) progress: bool,

    /// Sort the complete match set before applying --limit.
    #[arg(
        long,
        value_enum,
        default_value_t = CliSortMode::Score,
        requires = "cli"
    )]
    pub(super) sort: CliSortMode,

    /// Print matches, open a match, or reveal its containing folder.
    #[arg(
        long,
        value_enum,
        default_value_t = CliAction::Print,
        requires = "cli",
        conflicts_with_all = ["interactive", "list_saved_roots"]
    )]
    pub(super) action: CliAction,

    /// Allow an open or reveal action to target every post-limit match.
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with_all = ["interactive", "list_saved_roots"]
    )]
    pub(super) action_all: bool,

    /// Execute COMMAND with all result paths expanded at one standalone {} argument.
    #[arg(
        short = 'x',
        long = "exec",
        value_name = "COMMAND... {} ...",
        num_args = 1..,
        allow_hyphen_values = true,
        requires = "cli",
        conflicts_with_all = ["action_all", "absolute", "print0", "list_saved_roots", "create_filelist"]
    )]
    pub(super) exec_command: Option<Vec<OsString>>,

    /// Cap the number of result paths placed in each external-command batch.
    #[arg(
        long,
        value_name = "N",
        requires = "exec_command",
        conflicts_with_all = ["action_all", "absolute", "print0"]
    )]
    pub(super) exec_max_args: Option<NonZeroUsize>,

    /// Report external-command batch counts without starting the command.
    #[arg(
        long,
        default_value_t = false,
        requires = "exec_command",
        conflicts_with_all = ["action_all", "absolute", "print0"]
    )]
    pub(super) dry_run: bool,

    /// Create the root FileList from a fresh walker index without prompting.
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with_all = ["interactive", "list_saved_roots", "action", "action_all"]
    )]
    pub(super) create_filelist: bool,

    /// Permit replacing a root FileList.txt or FileList.cache during --create-filelist.
    #[arg(long, default_value_t = false, requires = "create_filelist")]
    pub(super) overwrite_filelist: bool,

    /// Update pre-existing ancestor FileLists during --create-filelist.
    #[arg(long, default_value_t = false, requires = "create_filelist")]
    pub(super) propagate_ancestors: bool,

    /// List persisted saved roots without indexing or selecting paths.
    #[arg(
        long,
        default_value_t = false,
        requires = "cli",
        conflicts_with_all = [
            "root",
            "use_default_root",
            "saved_root",
            "interactive",
            "action",
            "action_all"
        ]
    )]
    pub(super) list_saved_roots: bool,

    /// List configured named roots without indexing.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) list_named_roots: bool,

    /// Add a named root as NAME=PATH and exit without indexing.
    #[arg(long, value_name = "NAME=PATH", requires = "cli")]
    pub(super) add_named_root: Option<String>,

    /// Remove a named root and exit without indexing.
    #[arg(long, value_name = "NAME", requires = "cli")]
    pub(super) remove_named_root: Option<String>,

    /// List configured search preset names without indexing.
    #[arg(long, default_value_t = false, requires = "cli")]
    pub(super) list_presets: bool,

    /// Save the current search as NAME without indexing. Custom --ignore-file paths cannot be saved.
    #[arg(long, value_name = "NAME", requires = "cli")]
    pub(super) save_preset: Option<String>,

    /// Remove a search preset and exit without indexing.
    #[arg(long, value_name = "NAME", requires = "cli")]
    pub(super) remove_preset: Option<String>,
}

impl Args {
    pub fn requests_update_command(&self) -> bool {
        self.check_update || self.update
    }

    pub fn update_requested(&self) -> bool {
        self.update
    }

    pub fn is_cli(&self) -> bool {
        self.cli
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn query(&self) -> String {
        self.query.clone()
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn follow_links(&self) -> bool {
        self.follow_links
    }

    pub fn max_depth(&self) -> crate::indexer::MaxDepth {
        self.max_depth.map(Into::into).unwrap_or_default()
    }

    pub(super) fn color_mode(&self) -> CliColorMode {
        self.color.unwrap_or_default()
    }
}

pub fn parse_args() -> Args {
    parse_args_from(normalize_update_args(std::env::args_os()), "flistwalker")
}

pub fn parse_gui_restart_args() -> Args {
    let program = std::env::args_os()
        .next()
        .unwrap_or_else(|| OsString::from("flistwalker"));
    parse_args_from(vec![program], "flistwalker")
}

pub(super) fn parse_dedicated_args() -> Args {
    let mut arguments = std::env::args_os().collect::<Vec<_>>();
    if !arguments.iter().any(|argument| argument == "--cli") {
        arguments.insert(1, OsString::from("--cli"));
    }
    parse_args_from(normalize_update_args(arguments), "fw")
}

fn parse_args_from(arguments: Vec<OsString>, command_name: &'static str) -> Args {
    let matches = Args::command()
        .name(command_name)
        .get_matches_from(arguments);
    Args::from_arg_matches(&matches).expect("clap validated CLI arguments")
}

fn normalize_update_args(arguments: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let arguments = arguments.into_iter().collect::<Vec<_>>();
    // QUERY after `--` and the external command tail belong to the caller.
    let is_passthrough = |argument: &OsString| {
        argument.to_str().is_some_and(|value| {
            value == "--"
                || value == "--exec"
                || value.starts_with("--exec=")
                || value.starts_with("-x")
        })
    };
    let is_update_command = arguments
        .iter()
        .skip(1)
        .take_while(|argument| !is_passthrough(argument))
        .any(|argument| argument == "--check-update" || argument == "--update");
    if !is_update_command {
        return arguments;
    }
    let mut arguments = arguments.into_iter();
    let mut normalized = vec![arguments.next().expect("update command has a program name")];
    let mut arguments = arguments.peekable();
    while let Some(argument) = arguments.next() {
        if is_passthrough(&argument) {
            normalized.push(argument);
            normalized.extend(arguments);
            break;
        }
        if argument == "--cli" {
            continue;
        }
        if argument == "--color" {
            match arguments.peek() {
                Some(value)
                    if value
                        .to_str()
                        .is_some_and(|value| CliColorMode::from_str(value, false).is_ok()) =>
                {
                    arguments.next();
                    continue;
                }
                None => continue,
                Some(value) if value.to_str().is_some_and(|value| value.starts_with('-')) => {
                    continue
                }
                _ => {} // Leave invalid values for clap to reject.
            }
        } else if argument
            .to_str()
            .and_then(|value| value.strip_prefix("--color="))
            .is_some_and(|value| CliColorMode::from_str(value, false).is_ok())
        {
            continue;
        }
        normalized.push(argument);
    }
    normalized
}

pub(super) fn parse_exec_template(
    args: &Args,
) -> std::result::Result<Option<CommandTemplate>, String> {
    args.exec_command
        .as_deref()
        .map(CommandTemplate::parse)
        .transpose()
        .map_err(|error| error.to_string())
}

pub fn validate_args(args: &Args) -> std::result::Result<(), String> {
    if args.cli {
        validate_exec_args(args)?;
    }
    if args.cli && !args.interactive {
        validate_batch_action_args(args).map_err(str::to_owned)?;
        validate_create_filelist_args(args).map_err(str::to_owned)?;
        if args.list_saved_roots {
            validate_list_saved_roots_args(args).map_err(str::to_owned)?;
        }
    }
    validate_catalog_args(args)?;
    Ok(())
}

fn validate_catalog_args(args: &Args) -> std::result::Result<(), String> {
    let management_count = usize::from(args.list_named_roots)
        + usize::from(args.add_named_root.is_some())
        + usize::from(args.remove_named_root.is_some())
        + usize::from(args.list_presets)
        + usize::from(args.save_preset.is_some())
        + usize::from(args.remove_preset.is_some());
    if management_count > 1 {
        return Err("catalog management options are mutually exclusive".to_string());
    }
    if args.preset.is_some() && management_count > 0 {
        return Err("--preset cannot be combined with catalog management options".to_string());
    }
    if args.save_preset.is_some() && args.ignore_file.is_some() {
        return Err(
            "--save-preset cannot store --ignore-file. Run the search directly with --ignore-file."
                .to_string(),
        );
    }
    for (option, name) in [
        ("--named-root", args.named_root.as_deref()),
        ("--preset", args.preset.as_deref()),
        ("--save-preset", args.save_preset.as_deref()),
        ("--remove-preset", args.remove_preset.as_deref()),
        ("--remove-named-root", args.remove_named_root.as_deref()),
    ] {
        if let Some(name) = name {
            validate_catalog_name(name).map_err(|error| format!("{option}: {error}"))?;
        }
    }
    if let Some(spec) = args.add_named_root.as_deref() {
        let Some((name, path)) = spec.split_once('=') else {
            return Err("--add-named-root requires NAME=PATH".to_string());
        };
        if name.trim().is_empty() || path.trim().is_empty() {
            return Err("--add-named-root requires non-empty NAME and PATH".to_string());
        }
        validate_catalog_name(name).map_err(|error| format!("--add-named-root: {error}"))?;
    }
    if management_count > 0 && args.interactive {
        return Err("catalog management options cannot be combined with --interactive".to_string());
    }
    if management_count > 0
        && (args.exec_command.is_some()
            || args.create_filelist
            || args.list_saved_roots
            || args.action != CliAction::Print
            || args.action_all
            || args.absolute
            || args.print0
            || args.progress
            || args.fail_no_match)
    {
        return Err(
            "catalog management options cannot be combined with output, action, or FileList operations"
                .to_string(),
        );
    }
    if management_count > 0 && args.save_preset.is_none() && !args.query.is_empty() {
        return Err("this catalog management option cannot be combined with QUERY".to_string());
    }
    Ok(())
}

pub(super) fn validate_list_saved_roots_args(args: &Args) -> std::result::Result<(), &'static str> {
    if args.follow_links
        || !args.query.is_empty()
        || args.limit != 1000
        || args.max_depth.is_some()
        || args.absolute
        || args.fail_no_match
        || !matches!(args.entry_type, CliEntryType::All)
        || args.regex
        || args.case_sensitive
        || !matches!(args.source, CliIndexSource::Auto)
        || args.ignore_file.is_some()
        || args.no_ignore
        || args.progress
        || !matches!(args.sort, CliSortMode::Score)
        || !matches!(args.action, CliAction::Print)
        || args.action_all
    {
        return Err("--list-saved-roots cannot be combined with search options");
    }
    Ok(())
}

fn validate_batch_action_args(args: &Args) -> std::result::Result<(), &'static str> {
    if args.action_all && args.action == CliAction::Print {
        return Err("--action-all requires --action open or --action reveal");
    }
    if args.action != CliAction::Print && (args.absolute || args.print0) {
        return Err("--absolute and --print0 are only valid with --action print");
    }
    Ok(())
}

fn validate_exec_args(args: &Args) -> std::result::Result<(), String> {
    let template = parse_exec_template(args)?;
    if template.is_some() && args.action != CliAction::Print {
        return Err("--exec cannot be combined with --action open or --action reveal".into());
    }
    Ok(())
}

fn validate_create_filelist_args(args: &Args) -> std::result::Result<(), &'static str> {
    if !args.create_filelist {
        return Ok(());
    }
    if !args.query.is_empty()
        || args.limit != 1000
        || args.max_depth.is_some()
        || args.absolute
        || args.print0
        || args.fail_no_match
        || !matches!(args.entry_type, CliEntryType::All)
        || args.regex
        || args.case_sensitive
        || !matches!(args.source, CliIndexSource::Auto)
        || args.ignore_file.is_some()
        || args.no_ignore
        || !matches!(args.sort, CliSortMode::Score)
        || !matches!(args.action, CliAction::Print)
        || args.action_all
    {
        return Err("--create-filelist cannot be combined with search, output, or action options");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use std::ffi::OsString;

    use super::{
        normalize_update_args, Args, CliColorMode, CliEntryType, CliIndexSource, CliSortMode,
    };

    #[test]
    fn preset_rejects_even_explicit_empty_query() {
        let base = ["fw", "--cli", "--preset", "DATA"];
        assert!(Args::try_parse_from(base).is_ok());
        for query in ["", " ", "archive"] {
            assert_eq!(
                Args::try_parse_from(base.into_iter().chain([query]))
                    .unwrap_err()
                    .kind(),
                clap::error::ErrorKind::ArgumentConflict
            );
        }
    }

    #[test]
    fn tc_169_cli_alias_flag_is_inert_for_update_commands() {
        let normalized = normalize_update_args([
            OsString::from("flistwalker"),
            OsString::from("--cli"),
            OsString::from("--update"),
        ]);

        assert_eq!(
            normalized,
            [OsString::from("flistwalker"), OsString::from("--update")]
        );
        Args::try_parse_from(normalized).expect("parse update command after alias normalization");
    }

    #[test]
    fn tc_169_color_alias_is_inert_for_update_commands() {
        for command in ["--update", "--check-update"] {
            for color in [
                vec!["--color"],
                vec!["--color", "auto"],
                vec!["--color", "always"],
                vec!["--color", "never"],
                vec!["--color=auto"],
            ] {
                for update_first in [false, true] {
                    let mut arguments = vec!["flistwalker", "--cli"];
                    if update_first {
                        arguments.push(command);
                    }
                    arguments.extend(&color);
                    if !update_first {
                        arguments.push(command);
                    }
                    let args = Args::try_parse_from(normalize_update_args(
                        arguments.into_iter().map(OsString::from),
                    ))
                    .expect("parse update with alias color preferences");
                    assert!(args.requests_update_command());
                    assert_eq!(args.update_requested(), command == "--update");
                    assert!(!args.cli);
                    assert!(args.color.is_none());
                }
            }
        }
    }

    #[test]
    fn tc_169_update_normalization_preserves_errors_and_argument_boundaries() {
        for arguments in [
            vec!["flistwalker", "--cli", "--color", "invalid", "--update"],
            vec!["flistwalker", "--cli", "--color=invalid", "--update"],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--update",
                "query",
            ],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--update",
                "--root",
                ".",
            ],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--update",
                "--interactive",
            ],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--update",
                "--exec",
                "echo",
                "{}",
            ],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--update",
                "--check-update",
            ],
        ] {
            Args::try_parse_from(normalize_update_args(
                arguments.into_iter().map(OsString::from),
            ))
            .expect_err("update compatibility must not hide invalid arguments or conflicts");
        }
        for arguments in [
            vec!["flistwalker", "--cli", "--color", "auto", "query"],
            vec!["flistwalker", "--cli", "--color", "auto", "--", "--update"],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "--exec",
                "echo",
                "--update",
                "{}",
            ],
            vec![
                "flistwalker",
                "--cli",
                "--color",
                "auto",
                "-x",
                "echo",
                "--check-update",
                "{}",
            ],
        ] {
            let original: Vec<OsString> = arguments.into_iter().map(OsString::from).collect();
            let normalized = normalize_update_args(original.clone());
            assert_eq!(normalized, original);
            let args =
                Args::try_parse_from(normalized).expect("parse ordinary search or command tail");
            assert!(!args.requests_update_command());
            assert!(args.cli);
            assert_eq!(args.color, Some(CliColorMode::Auto));
        }
    }

    #[test]
    fn default_gui_args_do_not_trigger_cli_option_requirements() {
        let args = Args::try_parse_from(["flistwalker"]).expect("parse default GUI arguments");

        assert!(!args.cli);
        assert!(!args.interactive);
        assert!(matches!(args.entry_type, CliEntryType::All));
        assert!(matches!(args.source, CliIndexSource::Auto));
        assert!(args.max_depth().is_unlimited());
        assert!(!args.follow_links());
    }

    #[test]
    fn cli_type_accepts_file_and_directory_aliases() {
        for value in ["file", "files", "f"] {
            let args = Args::try_parse_from(["flistwalker", "--cli", "--type", value])
                .expect("parse file type alias");
            assert!(matches!(args.entry_type, CliEntryType::File));
        }
        for value in ["folder", "folders", "directory", "directories", "dir", "d"] {
            let args = Args::try_parse_from(["flistwalker", "--cli", "--type", value])
                .expect("parse directory type alias");
            assert!(matches!(args.entry_type, CliEntryType::Folder));
        }
    }

    #[test]
    fn cli_sort_accepts_full_path_modes() {
        let asc = Args::try_parse_from(["flistwalker", "--cli", "--sort", "path-asc"])
            .expect("parse ascending path sort");
        let desc = Args::try_parse_from(["flistwalker", "--cli", "--sort", "path-desc"])
            .expect("parse descending path sort");

        assert!(matches!(asc.sort, CliSortMode::PathAsc));
        assert!(matches!(desc.sort, CliSortMode::PathDesc));
    }

    #[test]
    fn follow_links_accepts_gui_batch_tui_and_filelist_creation() {
        for flags in [
            vec!["flistwalker", "--follow-links"],
            vec!["flistwalker", "--cli", "--follow-links"],
            vec!["flistwalker", "--cli", "--interactive", "--follow-links"],
            vec![
                "flistwalker",
                "--cli",
                "--create-filelist",
                "--follow-links",
            ],
        ] {
            let args = Args::try_parse_from(flags).expect("accept follow links");
            assert!(args.follow_links());
            super::validate_create_filelist_args(&args).expect("valid FileList options");
        }
    }

    #[test]
    fn tc_180_max_depth_accepts_positive_gui_and_cli_values_and_rejects_zero() {
        let gui =
            Args::try_parse_from(["flistwalker", "--max-depth", "3"]).expect("parse GUI max depth");
        assert_eq!(gui.max_depth().value(), Some(3));

        let cli = Args::try_parse_from(["flistwalker", "--cli", "--max-depth", "1"])
            .expect("parse CLI max depth");
        assert_eq!(cli.max_depth().value(), Some(1));

        assert!(Args::try_parse_from(["flistwalker", "--max-depth", "0"]).is_err());
        assert!(Args::try_parse_from([
            "flistwalker",
            "--cli",
            "--create-filelist",
            "--max-depth",
            "2",
        ])
        .is_err());
    }

    #[test]
    fn tc_172_color_option_defaults_to_never_and_accepts_grep_style_auto() {
        let default_args =
            Args::try_parse_from(["flistwalker", "--cli"]).expect("parse default color mode");
        assert!(matches!(default_args.color_mode(), CliColorMode::Never));

        let auto = Args::try_parse_from(["flistwalker", "--cli", "--color"])
            .expect("parse bare color option");
        assert!(matches!(auto.color_mode(), CliColorMode::Auto));

        let always = Args::try_parse_from(["flistwalker", "--cli", "--color", "always"])
            .expect("parse always color mode");
        assert!(matches!(always.color_mode(), CliColorMode::Always));

        let never = Args::try_parse_from(["flistwalker", "--cli", "--color", "never"])
            .expect("parse never color mode");
        assert!(matches!(never.color_mode(), CliColorMode::Never));

        let gui = Args::try_parse_from(["flistwalker", "--color", "never"])
            .expect_err("color option must require CLI mode");
        assert!(gui.to_string().contains("--cli"));
    }

    #[test]
    fn tc_172_color_mode_obeys_no_color_except_when_forced() {
        assert!(CliColorMode::Auto.enabled(false));
        assert!(!CliColorMode::Auto.enabled(true));
        assert!(CliColorMode::Always.enabled(true));
        assert!(!CliColorMode::Never.enabled(false));
    }
}

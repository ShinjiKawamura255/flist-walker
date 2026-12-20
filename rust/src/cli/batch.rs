use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufWriter, IsTerminal, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tracing::warn;

use crate::actions::{
    execute_authorized_action_request, execute_or_open, AuthorizedActionBackend,
    AuthorizedActionGuard, AuthorizedActionOutcome, AuthorizedActionReport,
    AuthorizedActionRequest,
};
use crate::cli_tui::{run_cli_tui_with_ignore_source, CliTuiOptions, CliTuiOutcome};
use crate::command_exec::{execute_external_command, ExecOptions, ExecOutcome, ExecReport};
use crate::ignore_list::{ensure_ignore_list_sample, IgnoreRules, IgnoreSource};
use crate::indexer::{
    build_from_discovery, complete_filelist_walk, execute_filelist_write_plan,
    find_filelist_in_first_level_cancellable, is_index_build_cancelled, plan_snapshot,
    FileListWriteOptions, FileListWriteReport,
};
use crate::path_utils::{normalize_path_for_display, output_path_bytes};
use crate::persistence::load_persisted_roots_and_history;
use crate::query::{CompiledIgnoreTerms, CompiledQuery, QueryOptions, QueryScope};
use crate::search::{rank_search_results_uncached, SearchSortScope};
use crate::search_catalog::{
    load_search_catalog, search_catalog_file_path, update_search_catalog, PresetEntryType,
    PresetSortMode, PresetSource, SearchPreset,
};
use crate::ui_model::{display_path_with_mode, match_positions_with_kind};

use super::args::{
    parse_exec_template, validate_list_saved_roots_args, Args, CliAction, CliColorMode,
    CliEntryType, CliIndexSource, CliSortMode,
};
use crate::launch_path::resolve_root;

#[derive(Clone, Debug, PartialEq, Eq)]
enum BatchOutcome {
    Matches,
    NoMatch,
    Cancelled,
    ActionRejected,
    Action(AuthorizedActionReport),
    Exec(ExecReport),
}

pub(super) fn run_cli_mode(args: &Args) -> Result<ExitCode> {
    if let Some(exit_code) = run_catalog_management(args)? {
        return Ok(exit_code);
    }
    let mut effective_args = args.clone();
    if let Some(name) = args.preset.as_deref() {
        if let Err(error) = apply_search_preset(&mut effective_args, name) {
            eprintln!("error: {error}");
            return Ok(ExitCode::from(1));
        }
    }
    let args = &effective_args;
    if !args.interactive && args.list_saved_roots {
        list_saved_roots(args)?;
        return Ok(ExitCode::SUCCESS);
    }
    if !args.interactive && args.create_filelist {
        let root = match resolve_cli_root(args) {
            Ok(root) => root,
            Err(error) => {
                eprintln!("error: {error}");
                return Ok(ExitCode::from(2));
            }
        };
        let cancelled = install_cli_signal_handler()?;
        return Ok(cli_filelist_exit_code(run_cli_filelist(
            &root,
            args,
            cancelled.as_ref(),
        )));
    }
    if let Err(err) = ensure_ignore_list_sample() {
        warn!("failed to materialize ignore list sample: {}", err);
    }
    if args.interactive {
        run_interactive(args)
    } else {
        let root = match resolve_cli_root(args) {
            Ok(root) => root,
            Err(error) => {
                eprintln!("error: {error}");
                return Ok(ExitCode::from(2));
            }
        };
        let cancelled = install_cli_signal_handler()?;
        Ok(batch_exit_code(
            run_cli(args, &root, &cancelled)?,
            args.fail_no_match,
        ))
    }
}

fn run_catalog_management(args: &Args) -> Result<Option<ExitCode>> {
    let requested = args.list_named_roots
        || args.add_named_root.is_some()
        || args.remove_named_root.is_some()
        || args.list_presets
        || args.save_preset.is_some()
        || args.remove_preset.is_some();
    if !requested {
        return Ok(None);
    }
    let result = run_catalog_management_inner(args);
    match result {
        Ok(()) => Ok(Some(ExitCode::SUCCESS)),
        Err(error) => {
            eprintln!("error: {error}");
            Ok(Some(ExitCode::from(1)))
        }
    }
}

fn run_catalog_management_inner(args: &Args) -> Result<()> {
    if args.list_named_roots {
        let catalog = load_search_catalog()?;
        let stdout = io::stdout();
        let mut output = BufWriter::new(stdout.lock());
        for root in catalog.named_roots {
            writeln!(
                output,
                "{}\t{}",
                root.name,
                normalize_path_for_display(&root.path)
            )?;
        }
        output.flush()?;
        return Ok(());
    }
    if args.list_presets {
        let catalog = load_search_catalog()?;
        let stdout = io::stdout();
        let mut output = BufWriter::new(stdout.lock());
        for preset in catalog.presets {
            writeln!(output, "{}", preset.name)?;
        }
        output.flush()?;
        return Ok(());
    }

    let path = search_catalog_file_path()?;
    if let Some(spec) = args.add_named_root.as_deref() {
        let (name, raw_path) = spec
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--add-named-root requires NAME=PATH"))?;
        let root = resolve_root(Path::new(raw_path))?;
        update_search_catalog(&path, |catalog| catalog.add_named_root(name, root))?;
        return Ok(());
    }
    if let Some(name) = args.remove_named_root.as_deref() {
        update_search_catalog(&path, |catalog| catalog.remove_named_root(name))?;
        return Ok(());
    }
    if let Some(name) = args.remove_preset.as_deref() {
        update_search_catalog(&path, |catalog| catalog.remove_preset(name))?;
        return Ok(());
    }
    if let Some(name) = args.save_preset.as_deref() {
        let observed_root = args
            .named_root
            .as_deref()
            .map(named_root_path)
            .transpose()?;
        let root = match &observed_root {
            Some(path) => resolve_root(path)?,
            None => resolve_cli_root(args).map_err(anyhow::Error::msg)?,
        };
        let mut preset = SearchPreset {
            name: name.to_string(),
            search_text: String::new(),
            root_name: args.named_root.clone(),
            root_path: root,
            query: args.query.clone(),
            entry_type: preset_entry_type(args.entry_type),
            source: preset_source(args.source),
            regex: args.regex,
            ignore_case: !args.case_sensitive,
            ignore_enabled: !args.no_ignore,
            sort: preset_sort(args.sort),
            max_depth: args.max_depth(),
            follow_links: args.follow_links,
            extra: BTreeMap::new(),
        };
        update_search_catalog(&path, |catalog| {
            catalog.check_preset_root(&preset, observed_root.as_deref())?;
            // CLI saves search state, not GUI picker metadata. Read the latest
            // value under the catalog lock, including when the name is padded.
            let name = crate::search_catalog::validate_catalog_name(name)?;
            if let Some(existing) = catalog.preset(&name) {
                preset.search_text.clone_from(&existing.search_text);
                preset.extra.clone_from(&existing.extra);
            }
            catalog.save_preset(preset)
        })?;
        return Ok(());
    }
    Ok(())
}

fn apply_search_preset(args: &mut Args, name: &str) -> Result<()> {
    let catalog = load_search_catalog()?;
    let preset = catalog
        .preset(name)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("search preset is not configured: {name}"))?;
    args.root = Some(catalog.resolve_preset_root(&preset));
    args.use_default_root = false;
    args.saved_root = None;
    args.named_root = None;
    args.query = preset.query;
    args.entry_type = cli_entry_type(preset.entry_type);
    args.source = cli_source(preset.source);
    args.regex = preset.regex;
    args.case_sensitive = !preset.ignore_case;
    args.no_ignore = !preset.ignore_enabled;
    args.sort = cli_sort(preset.sort);
    args.max_depth = preset.max_depth.value().and_then(NonZeroUsize::new);
    args.follow_links = preset.follow_links;
    args.preset = None;
    Ok(())
}

fn preset_entry_type(value: CliEntryType) -> PresetEntryType {
    match value {
        CliEntryType::All => PresetEntryType::All,
        CliEntryType::File => PresetEntryType::File,
        CliEntryType::Folder => PresetEntryType::Folder,
    }
}

fn cli_entry_type(value: PresetEntryType) -> CliEntryType {
    match value {
        PresetEntryType::All => CliEntryType::All,
        PresetEntryType::File => CliEntryType::File,
        PresetEntryType::Folder => CliEntryType::Folder,
    }
}

fn preset_source(value: CliIndexSource) -> PresetSource {
    match value {
        CliIndexSource::Auto => PresetSource::Auto,
        CliIndexSource::Filelist => PresetSource::Filelist,
        CliIndexSource::Walker => PresetSource::Walker,
    }
}

fn cli_source(value: PresetSource) -> CliIndexSource {
    match value {
        PresetSource::Auto => CliIndexSource::Auto,
        PresetSource::Filelist => CliIndexSource::Filelist,
        PresetSource::Walker => CliIndexSource::Walker,
    }
}

fn preset_sort(value: CliSortMode) -> PresetSortMode {
    match value {
        CliSortMode::Score => PresetSortMode::Score,
        CliSortMode::NameAsc => PresetSortMode::NameAsc,
        CliSortMode::NameDesc => PresetSortMode::NameDesc,
        CliSortMode::PathAsc => PresetSortMode::PathAsc,
        CliSortMode::PathDesc => PresetSortMode::PathDesc,
        CliSortMode::ModifiedDesc => PresetSortMode::ModifiedDesc,
        CliSortMode::ModifiedAsc => PresetSortMode::ModifiedAsc,
        CliSortMode::CreatedDesc => PresetSortMode::CreatedDesc,
        CliSortMode::CreatedAsc => PresetSortMode::CreatedAsc,
        CliSortMode::SizeDesc => PresetSortMode::SizeDesc,
        CliSortMode::SizeAsc => PresetSortMode::SizeAsc,
    }
}

fn cli_sort(value: PresetSortMode) -> CliSortMode {
    match value {
        PresetSortMode::Score => CliSortMode::Score,
        PresetSortMode::NameAsc => CliSortMode::NameAsc,
        PresetSortMode::NameDesc => CliSortMode::NameDesc,
        PresetSortMode::PathAsc => CliSortMode::PathAsc,
        PresetSortMode::PathDesc => CliSortMode::PathDesc,
        PresetSortMode::ModifiedDesc => CliSortMode::ModifiedDesc,
        PresetSortMode::ModifiedAsc => CliSortMode::ModifiedAsc,
        PresetSortMode::CreatedDesc => CliSortMode::CreatedDesc,
        PresetSortMode::CreatedAsc => CliSortMode::CreatedAsc,
        PresetSortMode::SizeDesc => CliSortMode::SizeDesc,
        PresetSortMode::SizeAsc => CliSortMode::SizeAsc,
    }
}

fn run_interactive(args: &Args) -> Result<ExitCode> {
    let root = match resolve_cli_root(args) {
        Ok(root) => root,
        Err(error) => {
            eprintln!("error: {error}");
            return Ok(ExitCode::from(2));
        }
    };
    let source = ignore_source(args);
    let options = cli_tui_options(args, Vec::new());
    let outcome = run_cli_tui_with_ignore_source(&root, &options, Some(source))?;
    Ok(match outcome {
        CliTuiOutcome::Selected { paths, root } => {
            if let Some(template) = parse_exec_template(args).expect("validated --exec") {
                let cancelled = install_cli_signal_handler()?;
                let report = execute_external_command(
                    &root,
                    &paths,
                    &template,
                    ExecOptions {
                        max_paths_per_batch: args.exec_max_args.map(NonZeroUsize::get),
                        dry_run: args.dry_run,
                    },
                    cancelled.as_ref(),
                );
                write_cli_exec_report(&report);
                batch_exit_code(BatchOutcome::Exec(report), false)
            } else {
                write_cli_paths(
                    &paths,
                    &root,
                    args.absolute,
                    args.print0,
                    None,
                    &AtomicBool::new(false),
                )?;
                ExitCode::SUCCESS
            }
        }
        CliTuiOutcome::Cancelled => ExitCode::from(130),
    })
}

fn install_cli_signal_handler() -> Result<Arc<AtomicBool>> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal_cancelled = Arc::clone(&cancelled);
    ctrlc::set_handler(move || signal_cancelled.store(true, Ordering::Relaxed))
        .context("failed to install CLI signal handler")?;
    Ok(cancelled)
}

fn ignore_source(args: &Args) -> IgnoreSource {
    match args.ignore_file.clone() {
        Some(path) => IgnoreSource::Explicit {
            path,
            v2: args.ignore_format.as_deref() == Some("v2"),
        },
        None => IgnoreSource::Auto,
    }
}

fn cli_tui_options(args: &Args, ignore_terms: Vec<String>) -> CliTuiOptions {
    let (include_files, include_dirs) = args.entry_type.include_flags();
    CliTuiOptions {
        initial_query: args.query.clone(),
        limit: args.limit,
        max_depth: args.max_depth(),
        follow_links: args.follow_links,
        absolute: args.absolute,
        print0: args.print0,
        include_files,
        include_dirs,
        use_filelist: !matches!(args.source, CliIndexSource::Walker),
        require_filelist: matches!(args.source, CliIndexSource::Filelist),
        regex: args.regex,
        ignore_case: !args.case_sensitive,
        ignore_enabled: !args.no_ignore,
        ignore_terms,
        sort_mode: args.sort.into(),
        color_enabled: args.color_mode().enabled(no_color_is_set()),
    }
}

fn no_color_is_set() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

fn run_cli(args: &Args, root: &Path, cancelled: &Arc<AtomicBool>) -> Result<BatchOutcome> {
    let backend = CliActionBackend;
    run_cli_with_backend(args, root, cancelled, &backend)
}

fn run_cli_with_backend(
    args: &Args,
    root: &Path,
    cancelled: &Arc<AtomicBool>,
    backend: &dyn AuthorizedActionBackend,
) -> Result<BatchOutcome> {
    let (include_files, include_dirs) = args.entry_type.include_flags();
    let use_filelist = match args.source {
        CliIndexSource::Auto | CliIndexSource::Filelist => true,
        CliIndexSource::Walker => false,
    };
    let discovered_filelist = if use_filelist {
        match find_filelist_in_first_level_cancellable(root, || cancelled.load(Ordering::Relaxed)) {
            Ok(discovered) => discovered,
            Err(_) => return Ok(BatchOutcome::Cancelled),
        }
    } else {
        None
    };
    if matches!(args.source, CliIndexSource::Filelist) && discovered_filelist.is_none() {
        anyhow::bail!(
            "FileList was required but none was found in {}",
            root.display()
        );
    }

    let ignore_terms = if args.no_ignore {
        IgnoreRules::default()
    } else {
        ignore_source(args).load(root, false)?
    };
    let ignore_case = !args.case_sensitive;

    let index_started = Instant::now();
    if args.progress {
        eprintln!("Indexing {}...", root.display());
    }
    let (indexed_entries, indexed_count) = match build_from_discovery(
        root,
        use_filelist,
        discovered_filelist,
        (include_files, include_dirs),
        crate::indexer::WalkOptions {
            max_depth: args.max_depth(),
            follow_links: args.follow_links,
        },
        // A projected kind search cannot report the pre-query count without
        // checking every path. Keep the complete scan for --progress.
        (!args.regex && (!args.progress || (include_files && include_dirs)))
            .then(|| args.query.trim()),
        || cancelled.load(Ordering::Relaxed),
    ) {
        Ok((result, total)) => (result.entries, total),
        Err(error) if is_index_build_cancelled(&error) => return Ok(BatchOutcome::Cancelled),
        Err(error) => return Err(error),
    };
    if cancelled.load(Ordering::Relaxed) {
        return Ok(BatchOutcome::Cancelled);
    }
    if args.progress {
        eprintln!(
            "Indexed {} candidate(s) in {} ms; filtering and searching...",
            indexed_count,
            index_started.elapsed().as_millis()
        );
    }
    let entries = if ignore_terms.is_empty() {
        indexed_entries
    } else {
        let ignore = CompiledIgnoreTerms::from_rules(&ignore_terms, ignore_case);
        let scope = QueryScope {
            root: Some(root),
            prefer_relative: true,
            ignore_case,
        };
        let mut visible = Vec::with_capacity(indexed_entries.len());
        for entry in indexed_entries {
            if cancelled.load(Ordering::Relaxed) {
                return Ok(BatchOutcome::Cancelled);
            }
            if !ignore.matches_entry(entry.path(), scope, || {
                entry
                    .kind
                    .and_then(|k| k.snapshot_is_dir())
                    .unwrap_or_else(|| entry.path().is_dir())
            }) {
                visible.push(entry);
            }
        }
        visible
    };
    if cancelled.load(Ordering::Relaxed) {
        return Ok(BatchOutcome::Cancelled);
    }
    let entries = Arc::new(entries);
    let search_started = Instant::now();
    let (search_results, search_error) = rank_search_results_uncached(
        &entries,
        args.query.trim(),
        root,
        args.limit,
        args.regex,
        ignore_case,
        true,
        args.sort.into(),
        SearchSortScope::AllMatches,
    );
    if let Some(error) = search_error {
        return Err(anyhow::Error::msg(error));
    }
    if cancelled.load(Ordering::Relaxed) {
        return Ok(BatchOutcome::Cancelled);
    }
    if args.progress {
        let total = search_results.total_match_count;
        let returned = search_results.results.len();
        let elapsed_ms = search_started.elapsed().as_millis();
        if returned < total {
            eprintln!(
                "warning: --limit returned {returned} of {total} matched path(s) in {elapsed_ms} ms"
            );
        } else {
            eprintln!("Matched {total} path(s); returning {returned} in {elapsed_ms} ms");
        }
    }
    let paths = search_results
        .results
        .into_iter()
        .map(|(path, _score)| path)
        .collect::<Vec<_>>();

    if let Some(template) = parse_exec_template(args).expect("validated --exec template") {
        let report = execute_external_command(
            root,
            &paths,
            &template,
            ExecOptions {
                max_paths_per_batch: args.exec_max_args.map(NonZeroUsize::get),
                dry_run: args.dry_run,
            },
            cancelled.as_ref(),
        );
        write_cli_exec_report(&report);
        return Ok(if report.outcome == ExecOutcome::NoTargets {
            BatchOutcome::NoMatch
        } else {
            BatchOutcome::Exec(report)
        });
    }

    if args.action == CliAction::Print {
        let color_enabled = cli_output_color_enabled(
            args.color_mode(),
            io::stdout().is_terminal(),
            no_color_is_set(),
        );
        let color_query = color_enabled
            .then(|| {
                CompiledQuery::compile(
                    args.query.trim(),
                    QueryOptions {
                        use_regex: args.regex,
                        ignore_case,
                    },
                )
            })
            .transpose()
            .map_err(anyhow::Error::msg)?;
        write_cli_paths(
            &paths,
            root,
            args.absolute,
            args.print0,
            color_query.as_ref().map(|q| {
                (
                    q,
                    if include_files != include_dirs {
                        Some(include_dirs)
                    } else {
                        None
                    },
                )
            }),
            cancelled.as_ref(),
        )?;
        if cancelled.load(Ordering::Relaxed) {
            return Ok(BatchOutcome::Cancelled);
        }
        return Ok(if paths.is_empty() {
            BatchOutcome::NoMatch
        } else {
            BatchOutcome::Matches
        });
    }
    if paths.is_empty() {
        return Ok(BatchOutcome::NoMatch);
    }
    Ok(dispatch_cli_action(args, root, paths, cancelled, backend))
}

fn dispatch_cli_action(
    args: &Args,
    root: &Path,
    paths: Vec<PathBuf>,
    cancelled: &Arc<AtomicBool>,
    backend: &dyn AuthorizedActionBackend,
) -> BatchOutcome {
    if paths.len() > 1 && !args.action_all {
        eprintln!(
            "Action refused: {} matches require --action-all",
            paths.len()
        );
        return BatchOutcome::ActionRejected;
    }
    let request = AuthorizedActionRequest::new_with_cancellation(
        1,
        root.to_path_buf(),
        paths,
        args.action
            .authorized_mode()
            .expect("non-print CLI action has an authorized mode"),
        Arc::clone(cancelled),
    );
    let report = execute_authorized_action_request(&request, &CliActionGuard, backend);
    write_cli_action_report(&report);
    BatchOutcome::Action(report)
}

fn write_cli_paths(
    paths: &[PathBuf],
    root: &Path,
    absolute: bool,
    print0: bool,
    color_query: Option<(&CompiledQuery, Option<bool>)>,
    cancelled: &AtomicBool,
) -> Result<()> {
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());
    for path in paths {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let positions = color_query
            .map(|(query, is_dir)| {
                // Ranking always matches the relative display. Absolute output
                // only adds a prefix and must not re-evaluate anchored patterns.
                let positions = match_positions_with_kind(
                    path,
                    root,
                    query,
                    true,
                    is_dir.or_else(|| {
                        (query.extension_can_match_empty() && path.extension().is_some())
                            .then(|| path.is_dir())
                    }),
                );
                if !absolute || positions.is_empty() {
                    return positions;
                }
                let relative = display_path_with_mode(path, root, true);
                let full = display_path_with_mode(path, root, false);
                let Some(prefix) = full.strip_suffix(&relative) else {
                    return HashSet::new();
                };
                let offset = prefix.chars().count();
                positions.into_iter().map(|i| i + offset).collect()
            })
            .unwrap_or_default();
        write_cli_path_record(&mut output, path, root, absolute, print0, &positions)?;
    }
    if cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    output.flush()?;
    Ok(())
}

fn cli_output_color_enabled(
    mode: CliColorMode,
    stdout_is_terminal: bool,
    no_color_is_set: bool,
) -> bool {
    match mode {
        CliColorMode::Auto => stdout_is_terminal && !no_color_is_set,
        CliColorMode::Always => true,
        CliColorMode::Never => false,
    }
}

fn write_cli_path_record<W: Write>(
    output: &mut W,
    path: &Path,
    root: &Path,
    absolute: bool,
    print0: bool,
    positions: &HashSet<usize>,
) -> io::Result<()> {
    let path_bytes = output_path_bytes(path, root, !absolute, print0);
    let display = display_path_with_mode(path, root, !absolute);
    if !positions.is_empty() && path_bytes == display.as_bytes() {
        write_highlighted_path(output, &display, positions)?;
    } else {
        output.write_all(&path_bytes)?;
    }
    output.write_all(if print0 { b"\0" } else { b"\n" })
}

fn write_highlighted_path<W: Write>(
    output: &mut W,
    text: &str,
    positions: &HashSet<usize>,
) -> io::Result<()> {
    let mut highlighted = false;
    let mut chunk_start = 0;
    for (index, (byte_index, _)) in text.char_indices().enumerate() {
        let next = positions.contains(&index);
        if next == highlighted {
            continue;
        }
        output.write_all(&text.as_bytes()[chunk_start..byte_index])?;
        output.write_all(if next { b"\x1b[38;5;11m" } else { b"\x1b[0m" })?;
        chunk_start = byte_index;
        highlighted = next;
    }
    output.write_all(&text.as_bytes()[chunk_start..])?;
    if highlighted {
        output.write_all(b"\x1b[0m")?;
    }
    Ok(())
}

struct CliActionGuard;

impl AuthorizedActionGuard for CliActionGuard {
    fn is_current(&self, _request_id: u64, _trusted_root: &Path) -> bool {
        true
    }
}

struct CliActionBackend;

impl AuthorizedActionBackend for CliActionBackend {
    fn execute_or_open(&self, path: &Path) -> Result<()> {
        execute_or_open(path)
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        execute_or_open(path)
    }
    fn reveal_items(&self, parent: &Path, items: &[PathBuf]) -> Result<()> {
        crate::actions::reveal_items(parent, items)
    }
}

fn write_cli_action_report(report: &AuthorizedActionReport) {
    if let Some(backend_error) = report.backend_error.as_deref() {
        warn!(
            request_id = report.request_id,
            outcome = ?report.outcome,
            error = %backend_error,
            "CLI action backend failed"
        );
    }
    eprintln!("{}", format_cli_action_report(report));
}

fn write_cli_exec_report(report: &ExecReport) {
    match report.outcome {
        ExecOutcome::NoTargets => {}
        ExecOutcome::DryRun => eprintln!(
            "Dry run: {} paths in {} batches",
            report.total_paths, report.planned_batches
        ),
        ExecOutcome::Completed => eprintln!(
            "Command completed: {} paths in {} batches",
            report.completed_paths, report.launched_batches
        ),
        ExecOutcome::Cancelled => eprintln!(
            "Command canceled after {} of {} paths",
            report.completed_paths, report.total_paths
        ),
        ExecOutcome::Blocked => eprintln!(
            "Command blocked after {} of {} paths: {}",
            report.completed_paths,
            report.total_paths,
            report
                .diagnostic
                .as_deref()
                .unwrap_or("authorization failed")
        ),
        ExecOutcome::SpawnFailed => eprintln!(
            "Command failed to start after {} of {} paths: {}",
            report.completed_paths,
            report.total_paths,
            report.diagnostic.as_deref().unwrap_or("unknown error")
        ),
        ExecOutcome::ChildFailed => eprintln!(
            "Command failed after {} of {} paths with exit code {}",
            report.completed_paths,
            report.total_paths,
            report
                .exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ),
    }
}

fn format_cli_action_report(report: &AuthorizedActionReport) -> String {
    let path = report
        .display_path
        .as_deref()
        .map(normalize_path_for_display)
        .unwrap_or_else(|| "selected target".to_string());
    let diagnostic = report.diagnostic.as_deref().unwrap_or("executor failed");
    match report.outcome {
        AuthorizedActionOutcome::Completed => {
            format!(
                "Action completed: {}/{} targets",
                report.completed, report.total
            )
        }
        AuthorizedActionOutcome::Blocked => format!(
            "Action blocked: {path}: {}",
            report
                .diagnostic
                .as_deref()
                .unwrap_or("authorization failed")
        ),
        AuthorizedActionOutcome::Canceled => "Action canceled".to_string(),
        AuthorizedActionOutcome::Superseded => "Action superseded".to_string(),
        AuthorizedActionOutcome::Failed => format!("Action failed: {path}: {diagnostic}"),
        AuthorizedActionOutcome::PartialFailure => format!(
            "Action partial failure: completed {}/{} targets at {path}: {diagnostic}",
            report.completed, report.total
        ),
    }
}

fn named_root_path(name: &str) -> Result<PathBuf> {
    load_search_catalog()?
        .named_root(name)
        .map(|root| root.path.clone())
        .ok_or_else(|| anyhow::anyhow!("named root is not configured: {name}"))
}

fn resolve_cli_root(args: &Args) -> std::result::Result<PathBuf, String> {
    if args.use_default_root {
        let roots = load_persisted_roots_and_history();
        let root = roots
            .default_root
            .ok_or_else(|| "no persisted default root is configured".to_string())?;
        return resolve_root(&root).map_err(|error| error.to_string());
    }
    if let Some(index) = args.saved_root {
        let roots = crate::persistence::load_saved_roots().map_err(|err| err.to_string())?;
        let root = roots
            .get(index.saturating_sub(1))
            .filter(|_| index != 0)
            .ok_or_else(|| format!("saved root index {index} is not configured"))?;
        return resolve_root(root).map_err(|error| error.to_string());
    }
    if let Some(name) = args.named_root.as_deref() {
        return named_root_path(name)
            .and_then(|path| resolve_root(&path))
            .map_err(|error| error.to_string());
    }
    resolve_root(args.root.as_deref().unwrap_or(Path::new("."))).map_err(|error| error.to_string())
}

enum CliFileListOutcome {
    CanceledBeforePlan,
    FailedBeforePlan,
    Report(FileListWriteReport),
}

fn run_cli_filelist(root: &Path, args: &Args, cancelled: &AtomicBool) -> CliFileListOutcome {
    let entries = match complete_filelist_walk(
        root,
        args.follow_links,
        |_| {
            if args.progress {
                eprintln!("Indexing {} for FileList creation...", root.display());
            }
            Ok(())
        },
        || cancelled.load(Ordering::Relaxed),
    ) {
        Ok(entries) => entries,
        Err(error) if is_index_build_cancelled(&error) => {
            return CliFileListOutcome::CanceledBeforePlan
        }
        Err(error) => {
            eprintln!("FileList failed: {error}");
            return CliFileListOutcome::FailedBeforePlan;
        }
    };
    let should_cancel = || cancelled.load(Ordering::Relaxed);
    let report = match plan_snapshot(root, &entries, filelist_write_options(args), &should_cancel) {
        Ok(plan) => execute_filelist_write_plan(&plan, &should_cancel),
        Err(report) => *report,
    };
    write_cli_filelist_report(&report);
    CliFileListOutcome::Report(report)
}

fn filelist_write_options(args: &Args) -> FileListWriteOptions {
    FileListWriteOptions {
        allow_root_overwrite: args.overwrite_filelist,
        propagate_to_ancestors: args.propagate_ancestors,
    }
}

fn write_cli_filelist_report(report: &FileListWriteReport) {
    if report.status == crate::indexer::FileListWriteStatus::Completed {
        if let Some(warning) = crate::indexer::hierarchy_name_warning(&report.root_target) {
            eprintln!("warning: {warning}");
        }
    }
    for path in &report.committed {
        eprintln!("FileList committed: {}", path.display());
    }
    for failure in &report.failed {
        eprintln!(
            "FileList failed: {}: {}",
            failure.path.display(),
            failure.error
        );
    }
    for path in &report.rolled_back {
        eprintln!("FileList rolled back: {}", path.display());
    }
    for failure in &report.rollback_failed {
        eprintln!(
            "FileList rollback failed: {}: {}",
            failure.path.display(),
            failure.error
        );
    }
    if report.committed.is_empty()
        && report.failed.is_empty()
        && report.rolled_back.is_empty()
        && report.rollback_failed.is_empty()
    {
        eprintln!("FileList canceled");
    }
}

fn cli_filelist_exit_code(outcome: CliFileListOutcome) -> ExitCode {
    match outcome {
        CliFileListOutcome::CanceledBeforePlan => ExitCode::from(130),
        CliFileListOutcome::FailedBeforePlan => ExitCode::from(1),
        CliFileListOutcome::Report(report) => ExitCode::from(report.exit_code() as u8),
    }
}

fn absolute_stored_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn list_saved_roots(args: &Args) -> Result<()> {
    validate_list_saved_roots_args(args).map_err(anyhow::Error::msg)?;
    let roots = crate::persistence::load_saved_roots()?;
    let mut framed_output = Vec::new();
    for (position, root) in roots.iter().enumerate() {
        let path = absolute_stored_path(root);
        if args.print0 {
            framed_output.extend_from_slice(&output_path_bytes(&path, Path::new("."), false, true));
            framed_output.push(0);
        } else {
            framed_output
                .extend_from_slice(format!("{}\t{}\n", position + 1, path.display()).as_bytes());
        }
    }
    let stdout = io::stdout();
    let mut output = stdout.lock();
    output.write_all(&framed_output)?;
    output.flush()?;
    Ok(())
}

fn batch_exit_code(outcome: BatchOutcome, fail_no_match: bool) -> ExitCode {
    match outcome {
        BatchOutcome::Cancelled => ExitCode::from(130),
        BatchOutcome::NoMatch if fail_no_match => ExitCode::from(1),
        BatchOutcome::Matches | BatchOutcome::NoMatch => ExitCode::SUCCESS,
        BatchOutcome::ActionRejected => ExitCode::from(1),
        BatchOutcome::Action(report) => match report.outcome {
            AuthorizedActionOutcome::Completed => ExitCode::SUCCESS,
            AuthorizedActionOutcome::Canceled => ExitCode::from(130),
            AuthorizedActionOutcome::Blocked
            | AuthorizedActionOutcome::Superseded
            | AuthorizedActionOutcome::Failed
            | AuthorizedActionOutcome::PartialFailure => ExitCode::from(1),
        },
        BatchOutcome::Exec(report) => match report.outcome {
            ExecOutcome::Completed | ExecOutcome::DryRun | ExecOutcome::NoTargets => {
                ExitCode::SUCCESS
            }
            ExecOutcome::Cancelled => ExitCode::from(130),
            ExecOutcome::Blocked | ExecOutcome::SpawnFailed | ExecOutcome::ChildFailed => {
                ExitCode::from(1)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use std::collections::HashSet;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::ExitCode;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::actions::{
        AuthorizedActionBackend, AuthorizedActionMode, AuthorizedActionOutcome,
        AuthorizedActionReport,
    };
    use crate::path_utils::normalize_path_for_display;
    use crate::search::SearchSortMode;
    use anyhow::Result;

    use super::{
        batch_exit_code, cli_filelist_exit_code, cli_output_color_enabled, cli_tui_options,
        dispatch_cli_action, filelist_write_options, format_cli_action_report, ignore_source,
        run_cli, write_cli_path_record, BatchOutcome, CliFileListOutcome,
    };
    use crate::cli::args::{Args, CliColorMode};

    #[test]
    fn empty_ignore_uses_the_unfiltered_index_for_batch_actions() {
        let root = action_test_root("empty-ignore");
        fs::create_dir_all(&root).unwrap();
        for name in ["z.txt", "日本語.txt", "a.txt"] {
            fs::write(root.join(name), name).unwrap();
        }
        fs::write(root.join("FileList.txt"), "z.txt\n日本語.txt\na.txt\n").unwrap();
        let empty_list = root.join("empty.ignore");
        fs::write(&empty_list, "").unwrap();
        let canceled = Arc::new(AtomicBool::new(false));
        for no_ignore in [true, false] {
            let mut args = action_args("open", true);
            args.no_ignore = no_ignore;
            args.ignore_file = (!no_ignore).then(|| empty_list.clone());
            let backend = RecordingCliActionBackend::successful();
            let before = crate::query::ignore_compile_count();
            super::run_cli_with_backend(&args, &root, &canceled, &backend).unwrap();
            assert_eq!(crate::query::ignore_compile_count(), before);
            let names = backend
                .calls()
                .into_iter()
                .map(|(_, path)| path.file_name().unwrap().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(
                names,
                ["z.txt", "日本語.txt", "a.txt"].map(std::ffi::OsString::from)
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    struct RecordingCliActionBackend {
        calls: Mutex<Vec<(AuthorizedActionMode, PathBuf)>>,
        fail_at: Option<usize>,
        cancel_after_first_call: Option<Arc<AtomicBool>>,
    }

    impl RecordingCliActionBackend {
        fn successful() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_at: None,
                cancel_after_first_call: None,
            }
        }

        fn failing_at(call_index: usize) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_at: Some(call_index),
                cancel_after_first_call: None,
            }
        }

        fn canceling_after_first_call(cancellation: Arc<AtomicBool>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail_at: None,
                cancel_after_first_call: Some(cancellation),
            }
        }

        fn calls(&self) -> Vec<(AuthorizedActionMode, PathBuf)> {
            self.calls.lock().expect("recording backend lock").clone()
        }

        fn dispatch(&self, mode: AuthorizedActionMode, path: &Path) -> Result<()> {
            let call_index = {
                let mut calls = self.calls.lock().expect("recording backend lock");
                let index = calls.len();
                calls.push((mode, path.to_path_buf()));
                index
            };
            if call_index == 0 {
                if let Some(cancellation) = &self.cancel_after_first_call {
                    cancellation.store(true, Ordering::Release);
                }
            }
            if self.fail_at == Some(call_index) {
                anyhow::bail!("recorded backend failure {call_index}");
            }
            Ok(())
        }
    }

    impl AuthorizedActionBackend for RecordingCliActionBackend {
        fn execute_or_open(&self, path: &Path) -> Result<()> {
            self.dispatch(AuthorizedActionMode::ExecuteOrOpen, path)
        }

        fn reveal(&self, path: &Path) -> Result<()> {
            self.dispatch(AuthorizedActionMode::Reveal, path)
        }
    }

    fn action_test_root(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("flistwalker-cli-action-{name}-{nonce}"))
    }

    fn action_args(action: &str, action_all: bool) -> Args {
        let mut args = vec!["flistwalker", "--cli", "--action", action];
        if action_all {
            args.push("--action-all");
        }
        Args::try_parse_from(args).expect("parse action args")
    }

    fn action_report(outcome: BatchOutcome) -> AuthorizedActionReport {
        match outcome {
            BatchOutcome::Action(report) => report,
            other => panic!("expected action report, got {other:?}"),
        }
    }

    #[test]
    fn tc_163_interactive_startup_preserves_sort_ignore_and_saved_root_options() {
        let mut args = Args::try_parse_from([
            "flistwalker",
            "--cli",
            "--interactive",
            "--saved-root",
            "1",
            "--sort",
            "name-desc",
            "--no-ignore",
        ])
        .expect("interactive saved-root options should parse");
        let ignore_root = action_test_root("interactive-ignore-terms");
        fs::create_dir_all(&ignore_root).expect("create ignore root");
        let ignore_file = ignore_root.join("ignore-list.txt");
        fs::write(&ignore_file, "\u{feff}ignored\r\n").expect("write ignore fixture");
        args.ignore_file = Some(ignore_file);

        let options = cli_tui_options(
            &args,
            ignore_source(&args)
                .load(&ignore_root, false)
                .expect("load disabled TUI ignore terms")
                .legacy,
        );
        assert_eq!(options.sort_mode, SearchSortMode::NameDesc);
        assert!(!options.ignore_enabled);
        assert_eq!(options.ignore_terms, ["ignored"]);
        assert_eq!(args.saved_root, Some(1));

        let _ = fs::remove_dir_all(ignore_root);
    }

    #[test]
    fn tc_172_color_mode_applies_to_batch_and_interactive_output() {
        let always = Args::try_parse_from(["flistwalker", "--cli", "--color", "always"])
            .expect("parse forced color mode");
        assert!(cli_tui_options(&always, Vec::new()).color_enabled);

        let never = Args::try_parse_from(["flistwalker", "--cli", "--color", "never"])
            .expect("parse disabled color mode");
        assert!(!cli_tui_options(&never, Vec::new()).color_enabled);

        assert!(cli_output_color_enabled(CliColorMode::Auto, true, false));
        assert!(!cli_output_color_enabled(CliColorMode::Auto, false, false));
        assert!(!cli_output_color_enabled(CliColorMode::Auto, true, true));
        assert!(cli_output_color_enabled(CliColorMode::Always, false, true));
        assert!(!cli_output_color_enabled(CliColorMode::Never, true, false));

        let mut output = Vec::new();
        write_cli_path_record(
            &mut output,
            Path::new("root/match.txt"),
            Path::new("root"),
            false,
            false,
            &[1, 2].into_iter().collect(),
        )
        .expect("write colored path");
        assert_eq!(output, b"m\x1b[38;5;11mat\x1b[0mch.txt\n");

        let mut piped_output = Vec::new();
        write_cli_path_record(
            &mut piped_output,
            Path::new("root/match.txt"),
            Path::new("root"),
            false,
            false,
            &HashSet::new(),
        )
        .expect("write plain path");
        assert_eq!(piped_output, b"match.txt\n");
    }

    #[test]
    fn tc_162_batch_cli_maps_a_preexisting_cancel_request_to_cancelled() {
        let root = std::env::current_dir().expect("current directory");
        let args = Args::try_parse_from([
            "flistwalker",
            "--cli",
            "--source",
            "walker",
            "--root",
            root.to_str().expect("UTF-8 test path"),
        ])
        .expect("parse CLI arguments");
        let cancelled = Arc::new(AtomicBool::new(true));

        assert_eq!(
            run_cli(&args, &root, &cancelled).expect("cancelled CLI outcome"),
            BatchOutcome::Cancelled
        );
    }

    #[test]
    fn tc_164_cli_action_rejects_implicit_multi_and_preflight_escape_without_calls() {
        let root = action_test_root("preflight");
        let outside = action_test_root("outside");
        fs::create_dir_all(&root).expect("create root");
        fs::create_dir_all(&outside).expect("create outside");
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        let escape = outside.join("escape.txt");
        fs::write(&first, "first").expect("write first");
        fs::write(&second, "second").expect("write second");
        fs::write(&escape, "escape").expect("write escape");
        let root = root.canonicalize().expect("canonical root");
        let first = first.canonicalize().expect("canonical first");
        let second = second.canonicalize().expect("canonical second");
        let escape = escape.canonicalize().expect("canonical escape");
        let cancellation = Arc::new(AtomicBool::new(false));

        let implicit_backend = RecordingCliActionBackend::successful();
        assert_eq!(
            dispatch_cli_action(
                &action_args("open", false),
                &root,
                vec![first.clone(), second],
                &cancellation,
                &implicit_backend,
            ),
            BatchOutcome::ActionRejected
        );
        assert!(implicit_backend.calls().is_empty());

        let escape_backend = RecordingCliActionBackend::successful();
        let report = action_report(dispatch_cli_action(
            &action_args("open", true),
            &root,
            vec![first, escape.clone()],
            &cancellation,
            &escape_backend,
        ));
        assert_eq!(report.outcome, AuthorizedActionOutcome::Blocked);
        assert_eq!(report.completed, 0);
        assert!(escape_backend.calls().is_empty());
        let blocked_diagnostic = format_cli_action_report(&report);
        assert!(blocked_diagnostic.contains("outside current root"));
        assert!(blocked_diagnostic.contains(&normalize_path_for_display(&escape)));

        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn tc_164_cli_action_uses_recording_backend_for_open_reveal_partial_and_cancel() {
        let root = action_test_root("dispatch");
        fs::create_dir_all(&root).expect("create root");
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        fs::write(&first, "first").expect("write first");
        fs::write(&second, "second").expect("write second");
        let root = root.canonicalize().expect("canonical root");
        let first = first.canonicalize().expect("canonical first");
        let second = second.canonicalize().expect("canonical second");

        let open_backend = RecordingCliActionBackend::successful();
        let open = action_report(dispatch_cli_action(
            &action_args("open", false),
            &root,
            vec![first.clone()],
            &Arc::new(AtomicBool::new(false)),
            &open_backend,
        ));
        assert_eq!(open.outcome, AuthorizedActionOutcome::Completed);
        assert_eq!(
            open_backend.calls(),
            vec![(AuthorizedActionMode::ExecuteOrOpen, first.clone())]
        );

        let reveal_backend = RecordingCliActionBackend::successful();
        let reveal = action_report(dispatch_cli_action(
            &action_args("reveal", false),
            &root,
            vec![first.clone()],
            &Arc::new(AtomicBool::new(false)),
            &reveal_backend,
        ));
        assert_eq!(reveal.outcome, AuthorizedActionOutcome::Completed);
        assert_eq!(
            reveal_backend.calls(),
            vec![(AuthorizedActionMode::Reveal, root.clone())]
        );

        let partial_backend = RecordingCliActionBackend::failing_at(1);
        let partial = action_report(dispatch_cli_action(
            &action_args("open", true),
            &root,
            vec![first.clone(), second.clone()],
            &Arc::new(AtomicBool::new(false)),
            &partial_backend,
        ));
        assert_eq!(partial.outcome, AuthorizedActionOutcome::PartialFailure);
        assert_eq!((partial.completed, partial.total), (1, 2));
        assert_eq!(
            partial.backend_error.as_deref(),
            Some("recorded backend failure 1"),
            "raw backend detail remains available to internal tracing"
        );
        let partial_diagnostic = format_cli_action_report(&partial);
        assert!(partial_diagnostic.contains("completed 1/2 targets"));
        assert!(
            !partial_diagnostic.contains("recorded backend failure 1"),
            "public CLI diagnostics must not expose raw backend errors"
        );
        assert!(partial_diagnostic.contains(&normalize_path_for_display(&second)));
        assert_eq!(partial_backend.calls().len(), 2);
        assert_eq!(
            batch_exit_code(BatchOutcome::Action(partial.clone()), false),
            ExitCode::from(1)
        );

        let canceled = Arc::new(AtomicBool::new(true));
        let pre_canceled_backend = RecordingCliActionBackend::successful();
        let pre_canceled = action_report(dispatch_cli_action(
            &action_args("open", false),
            &root,
            vec![first.clone()],
            &canceled,
            &pre_canceled_backend,
        ));
        assert_eq!(pre_canceled.outcome, AuthorizedActionOutcome::Canceled);
        assert!(pre_canceled_backend.calls().is_empty());
        assert_eq!(
            batch_exit_code(BatchOutcome::Action(pre_canceled.clone()), false),
            ExitCode::from(130)
        );

        let between_canceled = Arc::new(AtomicBool::new(false));
        let between_backend =
            RecordingCliActionBackend::canceling_after_first_call(Arc::clone(&between_canceled));
        let between = action_report(dispatch_cli_action(
            &action_args("open", true),
            &root,
            vec![first, second],
            &between_canceled,
            &between_backend,
        ));
        assert_eq!(between.outcome, AuthorizedActionOutcome::Canceled);
        assert_eq!(between.completed, 1);
        assert_eq!(between_backend.calls().len(), 1);
        assert_eq!(
            batch_exit_code(BatchOutcome::Action(between), false),
            ExitCode::from(130)
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn tc_165_cli_filelist_exit_mapping_preserves_clean_cancel_and_rollback_failure() {
        let root_target = PathBuf::from("FileList.txt");
        let clean_cancel = crate::indexer::FileListWriteReport {
            status: crate::indexer::FileListWriteStatus::Canceled,
            root_target: root_target.clone(),
            committed: vec![root_target.clone()],
            failed: Vec::new(),
            rolled_back: vec![root_target.clone()],
            rollback_failed: Vec::new(),
        };
        let rollback_failure = crate::indexer::FileListWriteReport {
            status: crate::indexer::FileListWriteStatus::Canceled,
            root_target: root_target.clone(),
            committed: vec![root_target.clone()],
            failed: Vec::new(),
            rolled_back: Vec::new(),
            rollback_failed: vec![crate::indexer::FileListWriteFailure {
                path: root_target,
                error: "rollback injection".to_string(),
            }],
        };

        assert_eq!(
            cli_filelist_exit_code(CliFileListOutcome::Report(clean_cancel)),
            ExitCode::from(130)
        );
        assert_eq!(
            cli_filelist_exit_code(CliFileListOutcome::Report(rollback_failure)),
            ExitCode::from(1)
        );
        assert_eq!(
            cli_filelist_exit_code(CliFileListOutcome::FailedBeforePlan),
            ExitCode::from(1)
        );
    }

    #[test]
    fn tc_165_cli_propagate_flag_uses_production_options_and_bounded_planner() {
        let outer = action_test_root("filelist-options");
        let fixture = outer.join("fixture");
        let parent = fixture.join("parent");
        let root = parent.join("child");
        fs::create_dir_all(&root).expect("create bounded FileList root");
        let parent_filelist = parent.join("FileList.txt");
        fs::write(&parent_filelist, "keep.txt\n").expect("write parent FileList");
        let entry = root.join("entry.txt");
        fs::write(&entry, "entry").expect("write entry");

        let args = Args::try_parse_from([
            "flistwalker",
            "--cli",
            "--root",
            root.to_str().expect("UTF-8 test root"),
            "--create-filelist",
            "--propagate-ancestors",
        ])
        .expect("parse FileList propagation args");
        let options = filelist_write_options(&args);
        assert!(!options.allow_root_overwrite);
        assert!(options.propagate_to_ancestors);

        let plan = crate::indexer::plan_filelist_write_cancellable_with_ancestor_boundary(
            &root,
            std::slice::from_ref(&entry),
            options,
            &outer,
            &|| false,
        )
        .expect("plan bounded propagation through production options");
        let report = crate::indexer::execute_filelist_write_plan(&plan, &|| false);

        assert_eq!(
            report.status,
            crate::indexer::FileListWriteStatus::Completed
        );
        assert!(root.join("FileList.txt").is_file());
        assert!(fs::read_to_string(&parent_filelist)
            .expect("read propagated parent FileList")
            .contains("child"));
        assert!(report
            .committed
            .iter()
            .all(|path| path.starts_with(&fixture)));

        let _ = fs::remove_dir_all(&outer);
    }
}

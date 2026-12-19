//! CLI/TUI settings have their own file; the existing file remains GUI-owned.
use super::*;

pub const CLI_RUNTIME_CONFIG_FILE_NAME: &str = ".flistwalker_cli_config.json";

pub fn cli_runtime_config_file_path() -> Option<PathBuf> {
    settings_base_dir().map(|base| base.join(CLI_RUNTIME_CONFIG_FILE_NAME))
}

pub fn initialize_cli_runtime_config() -> RuntimeConfig {
    RuntimeConfig::load_or_seed_with(cli_runtime_config_file_path(), load_cli_config_locked)
}

fn load_cli_config_locked(path: &Path) -> RuntimeConfig {
    // The caller owns the CLI sidecar. A concurrent CLI startup may have won
    // while it waited; an existing (even invalid) CLI file must never be replaced.
    if let Some(config) = load_runtime_config_from_path_locked(path) {
        return config;
    }
    if config_entry_exists(path).unwrap_or(true) {
        return seed_runtime_config_locked(path);
    }
    match inherit_gui_config_locked(path) {
        Ok(Some(config)) => config,
        Ok(None) => seed_runtime_config_locked(path),
        Err(error) => {
            warn!(
                "failed to initialize CLI runtime config at {}: {}; using current environment values without writing",
                path.display(), error
            );
            RuntimeConfig::seed_from_current_env().0
        }
    }
}

fn inherit_gui_config_locked(path: &Path) -> Result<Option<RuntimeConfig>> {
    let base = path
        .parent()
        .context("CLI config has no settings directory")?;
    let gui_path = runtime_config_file_path_in(base);
    // Lock order is CLI -> GUI. GUI writers never acquire the CLI lock. This
    // also serializes copying against GUI migration out of an older location.
    let _gui_lock = acquire_sidecar_lock(&gui_path, Duration::from_secs(5))
        .context("failed to lock GUI config while copying CLI settings")?;
    copy_first_config_locked(path, &gui_sources(gui_path))
}

fn gui_sources(gui_path: PathBuf) -> Vec<PathBuf> {
    let mut sources = vec![gui_path.clone()];
    sources.extend(legacy_runtime_config_file_paths(&gui_path));
    sources
}

// Update-only invocations do not initialize settings or apply developer
// overrides. Consult the same source the CLI would load, without writing it.
pub(crate) fn cli_update_opt_out() -> bool {
    let Some(base) = settings_base_dir() else {
        return false;
    };
    let mut paths = vec![base.join(CLI_RUNTIME_CONFIG_FILE_NAME)];
    paths.extend(gui_sources(runtime_config_file_path_in(&base)));
    matches!(first_config(&paths), Ok(Some((_, _, config))) if config.disable_self_update)
}

fn first_config(sources: &[PathBuf]) -> Result<Option<(&Path, String, RuntimeConfig)>> {
    for source in sources {
        let text = match fs::read_to_string(source) {
            Ok(text) => text,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && !config_entry_exists(source)? =>
            {
                continue
            }
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", source.display()))
            }
        };
        let config: RuntimeConfig = serde_json::from_str(&text)
            .with_context(|| format!("invalid runtime config at {}", source.display()))?;
        return Ok(Some((source.as_path(), text, config)));
    }
    Ok(None)
}

fn copy_first_config_locked(path: &Path, sources: &[PathBuf]) -> Result<Option<RuntimeConfig>> {
    let Some((source, text, config)) = first_config(sources)? else {
        return Ok(None);
    };
    // Copy raw JSON so unknown keys and developer settings survive.
    let permissions = fs::metadata(source)?.permissions();
    if config_entry_exists(path)? {
        bail!("CLI settings appeared during initialization");
    }
    write_bytes_atomic_with_metadata(
        path,
        text.as_bytes(),
        AtomicWriteMetadata {
            permissions: Some(permissions),
            ..Default::default()
        },
    )
    .context("failed to copy GUI settings to CLI config")?;
    normalize_runtime_config_file_locked(path, &text, &config);
    Ok(Some(config))
}

#[cfg(test)]
mod tests;

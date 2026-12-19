//! Settings locations, legacy migration, and synchronous startup reads.
use super::schema::UiState;
use super::worker::{protect_failed_startup_read, seed_persisted_history_snapshot};
use crate::path_utils::{normalize_windows_path_buf, path_key};
#[cfg(not(test))]
use crate::runtime_config::settings_base_dir;
use crate::runtime_config::{legacy_settings_base_dirs, migrate_file_if_needed};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn ui_state_file_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        settings_base_dir().map(|base| ui_state_file_path_in(&base))
    }
}

pub(crate) fn ui_state_file_path_in(base: &Path) -> PathBuf {
    base.join(".flistwalker_ui_state.json")
}

pub(crate) fn load_ui_state() -> UiState {
    let Some(path) = ui_state_file_path() else {
        return UiState::default();
    };
    let source_path = migrate_or_legacy_ui_state_path(&path);
    let state = read_ui_state_for_destination(&source_path, &path);
    seed_persisted_history_snapshot(path, &state.query_history);
    state
}

pub(crate) fn read_ui_state_from_path(path: &Path) -> UiState {
    read_ui_state_for_destination(path, path)
}

fn read_ui_state_for_destination(source: &Path, destination: &Path) -> UiState {
    match fs::read_to_string(source) {
        Ok(text) => match serde_json::from_str::<UiState>(&text) {
            Ok(state) => state,
            Err(_) => {
                protect_failed_startup_read(destination);
                UiState::default()
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => UiState::default(),
        Err(_) => {
            protect_failed_startup_read(destination);
            UiState::default()
        }
    }
}

pub(crate) fn saved_roots_file_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        settings_base_dir().map(|base| saved_roots_file_path_in(&base))
    }
}

pub(crate) fn saved_roots_file_path_in(base: &Path) -> PathBuf {
    base.join(".flistwalker_roots.txt")
}

pub(crate) fn load_saved_roots() -> std::io::Result<Vec<PathBuf>> {
    let Some(file) = saved_roots_file_path() else {
        return Ok(Vec::new());
    };
    // An inaccessible current list must not be treated as a migration target.
    let file = if saved_roots_missing(&file) {
        migrate_or_legacy_saved_roots_path(&file)
    } else {
        file
    };
    try_read_saved_roots_from_path(&file)
}

pub(crate) fn migrate_or_legacy_ui_state_path(current_path: &Path) -> PathBuf {
    let legacy_paths = legacy_settings_base_dirs()
        .into_iter()
        .map(|base| ui_state_file_path_in(&base))
        .collect::<Vec<_>>();
    migrate_or_legacy_path(current_path, &legacy_paths)
}

pub(crate) fn migrate_or_legacy_saved_roots_path(current_path: &Path) -> PathBuf {
    let legacy_paths = legacy_settings_base_dirs()
        .into_iter()
        .map(|base| saved_roots_file_path_in(&base))
        .collect::<Vec<_>>();
    migrate_or_legacy_path(current_path, &legacy_paths)
}

pub(crate) fn migrate_or_legacy_path(current_path: &Path, legacy_paths: &[PathBuf]) -> PathBuf {
    if current_path.exists() {
        return current_path.to_path_buf();
    }
    for legacy_path in legacy_paths {
        if migrate_file_if_needed(current_path, legacy_path) {
            return current_path.to_path_buf();
        }
    }
    for legacy_path in legacy_paths {
        if legacy_path.exists() {
            return legacy_path.to_path_buf();
        }
    }
    current_path.to_path_buf()
}

pub(crate) fn read_saved_roots_from_path(file: &Path) -> Vec<PathBuf> {
    try_read_saved_roots_from_path(file).unwrap_or_default()
}

pub(super) fn saved_roots_missing(file: &Path) -> bool {
    fs::symlink_metadata(file).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

pub(crate) fn try_read_saved_roots_from_path(file: &Path) -> std::io::Result<Vec<PathBuf>> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) => {
            // A dangling link still represents an existing configuration.
            if error.kind() == std::io::ErrorKind::NotFound && saved_roots_missing(file) {
                return Ok(Vec::new());
            }
            return Err(std::io::Error::new(
                error.kind(),
                format!("Cannot read saved roots at {}. Check access and UTF-8 encoding, then restart. {error}", file.display()),
            ));
        }
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let path = normalize_windows_path_buf(PathBuf::from(line));
        let key = path_key(&path);
        if seen.insert(key) {
            out.push(path);
        }
    }
    Ok(out)
}

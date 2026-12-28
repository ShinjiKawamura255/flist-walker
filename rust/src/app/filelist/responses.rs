use super::super::{FileListResponse, FlistWalkerApp};
use super::commands::{FileListAppCommand, FileListCommand};
use crate::app::state::{
    FileListResponseContext, FileListResponseScope, PendingFileListIndexCompletionNotice,
};
use crate::path_utils::path_key;
use std::path::{Path, PathBuf};
impl FlistWalkerApp {
    fn set_filelist_completion_notice_for_tab(&mut self, tab_index: usize, notice: String) {
        if tab_index == self.shell.tabs.active_tab_index() {
            self.set_notice(notice);
        } else if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
            tab.notice = notice;
        }
    }

    fn set_filelist_notice_for_tab_id(&mut self, tab_id: Option<u64>, notice: String) {
        let Some(tab_index) = tab_id.and_then(|tab_id| self.find_tab_index_by_id(tab_id)) else {
            return;
        };
        self.set_filelist_completion_notice_for_tab(tab_index, notice);
    }

    fn track_filelist_completion_notice_for_reindex(
        &mut self,
        tab_index: usize,
        root: &Path,
        notice: String,
    ) {
        let active = tab_index == self.shell.tabs.active_tab_index();
        let Some(tab) = self.shell.tabs.get(tab_index) else {
            return;
        };
        let tab_id = tab.id;
        let request_id = if active {
            self.shell.indexing.pending_request_id
        } else {
            tab.index_state.pending_index_request_id
        };
        let Some(request_id) = request_id else {
            return;
        };
        self.shell
            .features
            .filelist
            .workflow
            .pending_index_completion_notices
            .insert(
                request_id,
                PendingFileListIndexCompletionNotice {
                    tab_id,
                    root: root.to_path_buf(),
                    notice,
                },
            );
    }

    fn resolve_filelist_target_tab_index(&self, tab_id: Option<u64>, root: &Path) -> Option<usize> {
        let tab_id = tab_id?;
        let tab_index = self.find_tab_index_by_id(tab_id)?;
        let tab_matches_root = self
            .shell
            .tabs
            .get(tab_index)
            .is_some_and(|tab| path_key(&tab.root) == path_key(root));
        tab_matches_root.then_some(tab_index)
    }

    fn handle_filelist_finished_response(
        &mut self,
        context: FileListResponseContext,
        root: PathBuf,
        path: PathBuf,
        count: usize,
        cache_skip: Option<crate::indexer::CacheSkip>,
        scan_warning: String,
    ) {
        if matches!(
            context.root_scope,
            FileListResponseScope::StaleRequestedRoot
        ) {
            return;
        }
        let target_tab_index = self.resolve_filelist_target_tab_index(context.tab_id, &root);
        if let Some(tab_index) = target_tab_index {
            self.dispatch_filelist_commands(vec![FileListCommand::App(
                FileListAppCommand::SetUseFileListForTab {
                    tab_index,
                    use_filelist: true,
                },
            )]);
        }

        use crate::indexer::CacheSkip::*;
        let details;
        let cache = match cache_skip {
            None if crate::indexer::is_cache_list(&path) => "Cache only",
            None => "Cache saved next to FileList.txt",
            Some(TooSmall) => "Cache skipped: under 256 KiB",
            Some(TooLarge) => "Cache skipped: over 512 MiB",
            Some(SourceUnavailable) => "Cache skipped: cannot identify or read FileList",
            Some(Storage) => "Cache skipped: check cache locations and permissions",
            Some(SharedStorage) => {
                "Shared cache skipped: check for conflicting files or permissions"
            }
            Some(UnsupportedRows) => "Cache skipped: unsupported FileList format",
            Some(UnsupportedRow(line)) => {
                details = format!("Cache skipped: unsupported path or length on line {line}");
                &details
            }
            Some(DuplicateRow(line)) => {
                details = format!("Cache skipped: duplicate path on line {line}");
                &details
            }
            Some(TooManyRows) => "Cache skipped: over 5 million rows",
            Some(CacheLimit) => "Cache skipped: cache size limit exceeded",
            Some(Verification) => "Cache skipped: could not verify saved FileList",
            Some(Canceled) => "Cache creation canceled",
        };
        let warning = crate::indexer::hierarchy_name_warning(&path)
            .filter(|_| !crate::indexer::is_cache_list(&path))
            .map_or_else(String::new, |s| format!(" · {s}"));
        match context.root_scope {
            FileListResponseScope::PreviousRoot => {
                let completion_notice = format!(
                    "Created {}: {} entries (previous root){warning}{scan_warning} · {cache}",
                    path.display(),
                    count
                );
                if let Some(tab_index) = target_tab_index {
                    self.set_filelist_completion_notice_for_tab(
                        tab_index,
                        completion_notice.clone(),
                    );
                    if tab_index != self.shell.tabs.active_tab_index() {
                        self.dispatch_filelist_commands(vec![FileListCommand::App(
                            FileListAppCommand::RequestBackgroundIndexRefreshForTab(tab_index),
                        )]);
                        self.track_filelist_completion_notice_for_reindex(
                            tab_index,
                            &root,
                            completion_notice,
                        );
                    }
                }
            }
            FileListResponseScope::CurrentRoot => {
                let completion_notice = format!(
                    "Created {}: {} entries{warning}{scan_warning} · {cache}",
                    path.display(),
                    count
                );
                if let Some(tab_index) = target_tab_index {
                    self.set_filelist_completion_notice_for_tab(
                        tab_index,
                        completion_notice.clone(),
                    );
                    if tab_index == self.shell.tabs.active_tab_index()
                        && self.shell.runtime.use_filelist
                    {
                        self.dispatch_filelist_commands(vec![FileListCommand::App(
                            FileListAppCommand::RequestIndexRefresh,
                        )]);
                        self.track_filelist_completion_notice_for_reindex(
                            tab_index,
                            &root,
                            completion_notice,
                        );
                    } else if tab_index != self.shell.tabs.active_tab_index() {
                        self.dispatch_filelist_commands(vec![FileListCommand::App(
                            FileListAppCommand::RequestBackgroundIndexRefreshForTab(tab_index),
                        )]);
                        self.track_filelist_completion_notice_for_reindex(
                            tab_index,
                            &root,
                            completion_notice,
                        );
                    }
                }
            }
            FileListResponseScope::StaleRequestedRoot => {}
        }
    }

    fn handle_filelist_failed_response(&mut self, context: FileListResponseContext, error: String) {
        let tab_id = context.tab_id;
        match context.root_scope {
            FileListResponseScope::StaleRequestedRoot => {}
            FileListResponseScope::PreviousRoot => {
                self.set_filelist_notice_for_tab_id(
                    tab_id,
                    format!("Create File List failed for previous root: {}", error),
                );
            }
            FileListResponseScope::CurrentRoot => {
                self.set_filelist_notice_for_tab_id(
                    tab_id,
                    format!("Create File List failed: {}", error),
                );
            }
        }
    }

    fn handle_filelist_canceled_response(&mut self, context: FileListResponseContext) {
        if !matches!(
            context.root_scope,
            FileListResponseScope::StaleRequestedRoot
        ) {
            self.set_filelist_notice_for_tab_id(
                context.tab_id,
                "Create File List canceled".to_string(),
            );
        }
    }

    pub(in crate::app) fn poll_filelist_response(&mut self) {
        let current_root = self.shell.runtime.root.clone();
        while let Ok(response) = self.shell.worker_bus.filelist.rx.try_recv() {
            match response {
                FileListResponse::PreflightFinished {
                    request_id,
                    root,
                    existing_path,
                    auto_update,
                    ancestor_confirmation_needed,
                } => {
                    let cancellation_requested =
                        self.shell.features.filelist.workflow.pending_request_id
                            == Some(request_id)
                            && self.shell.features.filelist.workflow.cancel_requested;
                    let Some((context, commands)) = self
                        .shell
                        .features
                        .filelist
                        .settle_response_context_commands(request_id, &root, &current_root)
                    else {
                        let commands = self
                            .shell
                            .features
                            .filelist
                            .discard_prepared_commands(request_id);
                        self.dispatch_filelist_commands(commands);
                        continue;
                    };
                    self.dispatch_filelist_commands(commands);
                    if cancellation_requested {
                        self.discard_prepared_filelist_snapshot(request_id);
                        self.handle_filelist_canceled_response(context);
                        continue;
                    }
                    let active_tab_id = self.current_tab_id();
                    if matches!(context.root_scope, FileListResponseScope::CurrentRoot)
                        && context.tab_id == active_tab_id
                    {
                        self.complete_filelist_preflight(
                            active_tab_id.unwrap_or_default(),
                            root,
                            request_id,
                            existing_path,
                            auto_update,
                            ancestor_confirmation_needed,
                        );
                    } else {
                        let commands = self
                            .shell
                            .features
                            .filelist
                            .discard_prepared_commands(request_id);
                        self.dispatch_filelist_commands(commands);
                        self.set_filelist_notice_for_tab_id(
                            context.tab_id,
                            "Create File List canceled because the active root changed".to_string(),
                        );
                    }
                }
                FileListResponse::Finished {
                    request_id,
                    root,
                    path,
                    count,
                    cache_skip,
                    warning,
                } => {
                    let Some((context, commands)) = self
                        .shell
                        .features
                        .filelist
                        .settle_response_context_commands(request_id, &root, &current_root)
                    else {
                        continue;
                    };
                    self.dispatch_filelist_commands(commands);
                    self.handle_filelist_finished_response(
                        context, root, path, count, cache_skip, warning,
                    );
                }
                FileListResponse::Failed {
                    request_id,
                    root,
                    error,
                } => {
                    let Some((context, commands)) = self
                        .shell
                        .features
                        .filelist
                        .settle_response_context_commands(request_id, &root, &current_root)
                    else {
                        continue;
                    };
                    self.dispatch_filelist_commands(commands);
                    self.handle_filelist_failed_response(context, error);
                }
                FileListResponse::Canceled { request_id, root } => {
                    let Some((context, commands)) = self
                        .shell
                        .features
                        .filelist
                        .settle_response_context_commands(request_id, &root, &current_root)
                    else {
                        continue;
                    };
                    self.dispatch_filelist_commands(commands);
                    self.handle_filelist_canceled_response(context);
                }
            }
        }
    }
}

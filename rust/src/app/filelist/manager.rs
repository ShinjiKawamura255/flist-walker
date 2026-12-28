use super::super::{FileListInput, FileListRequest, FileListRequestPhase};
use super::commands::{FileListCommand, FileListUiCommand, FileListWorkerCommand};
use crate::app::state::{
    FileListManager, FileListRequestContext, FileListResponseContext, FileListResponseScope,
    PartialOverwrite, PendingFileListAncestorConfirmation,
};
use crate::path_utils::path_key;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
impl FileListManager {
    pub(in crate::app::filelist) fn start_request_commands(
        &mut self,
        pending: PendingFileListAncestorConfirmation,
        propagate_to_ancestors: bool,
    ) -> Vec<FileListCommand> {
        let PendingFileListAncestorConfirmation {
            tab_id,
            root,
            prepared_request_id,
            cache_only,
        } = pending;
        let full = self
            .workflow
            .partial_overwrite
            .take()
            .is_some_and(|choice| choice.request_id == prepared_request_id && choice.full);
        self.start_request_commands_for_phase(
            tab_id,
            root,
            None,
            Some(prepared_request_id),
            if cache_only {
                FileListRequestPhase::WriteCache
            } else if full {
                FileListRequestPhase::WriteFull
            } else {
                FileListRequestPhase::Write
            },
            propagate_to_ancestors,
        )
    }

    pub(in crate::app::filelist) fn replace_text_with_cache_commands(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        prepared_request_id: u64,
    ) -> Vec<FileListCommand> {
        self.workflow.partial_overwrite = None;
        self.start_request_commands_for_phase(
            tab_id,
            root,
            None,
            Some(prepared_request_id),
            FileListRequestPhase::ReplaceTextWithCache,
            false,
        )
    }

    pub(in crate::app::filelist) fn start_preflight_commands(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        entries: FileListInput,
        walked_root: Option<crate::indexer::WalkedRoot>,
    ) -> Vec<FileListCommand> {
        self.start_request_commands_for_phase(
            tab_id,
            root,
            Some((entries, walked_root)),
            None,
            FileListRequestPhase::Preflight,
            false,
        )
    }

    fn start_request_commands_for_phase(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        snapshot: Option<(FileListInput, Option<crate::indexer::WalkedRoot>)>,
        prepared_request_id: Option<u64>,
        phase: FileListRequestPhase,
        propagate_to_ancestors: bool,
    ) -> Vec<FileListCommand> {
        let cancel = Arc::new(AtomicBool::new(false));
        let request_id = self.begin_request(tab_id, root.clone(), Arc::clone(&cancel));
        let (entries, walked_root) = snapshot
            .map(|(entries, root)| (Some(entries), root))
            .unwrap_or_default();
        if phase == FileListRequestPhase::Preflight {
            // Match the actual snapshot passed to the worker, even if the
            // active tab or Ignore List setting changes during preflight.
            self.workflow.ignore_rules_request = matches!(
                &entries,
                Some(FileListInput::Walker { ignore_terms: Some(rules), .. }
                    | FileListInput::Paths { ignore_terms: Some(rules), .. }
                    | FileListInput::Dedicated { ignore_terms: Some(rules), .. })
                    if !rules.is_empty()
            )
            .then_some(request_id);
            self.workflow.partial_overwrite = walked_root
                .as_ref()
                .filter(|w| !w.warnings.is_empty())
                .map(|w| PartialOverwrite {
                    request_id,
                    warning_count: w.warnings.len(),
                    full: false,
                });
        }
        let req = FileListRequest {
            #[cfg(test)]
            profile: None,
            walked_root,
            request_id,
            tab_id,
            auto_update_change: match phase {
                FileListRequestPhase::Write
                | FileListRequestPhase::WriteFull
                | FileListRequestPhase::ReplaceTextWithCache
                | FileListRequestPhase::WriteCache => {
                    prepared_request_id.and_then(|id| self.shared.take_creation(id))
                }
                _ => None,
            },
            root,
            entries,
            prepared_request_id,
            phase,
            propagate_to_ancestors,
            cancel,
        };
        vec![
            FileListCommand::Ui(FileListUiCommand::RefreshStatusLine),
            FileListCommand::Worker(FileListWorkerCommand::Start(Box::new(req))),
        ]
    }

    pub(in crate::app::filelist) fn discard_prepared_commands(
        &self,
        prepared_request_id: u64,
    ) -> Vec<FileListCommand> {
        vec![FileListCommand::Worker(FileListWorkerCommand::Start(
            Box::new(FileListRequest {
                #[cfg(test)]
                profile: None,
                request_id: prepared_request_id,
                tab_id: 0,
                root: PathBuf::new(),
                entries: None,
                walked_root: None,
                prepared_request_id: Some(prepared_request_id),
                phase: FileListRequestPhase::Discard,
                auto_update_change: None,
                propagate_to_ancestors: false,
                cancel: Arc::new(AtomicBool::new(false)),
            }),
        ))]
    }

    pub(in crate::app::filelist) fn send_failure_commands(&mut self) -> Vec<FileListCommand> {
        self.clear_request();
        vec![
            FileListCommand::Ui(FileListUiCommand::RefreshStatusLine),
            FileListCommand::Ui(FileListUiCommand::SetNotice(
                "Create File List worker is unavailable".to_string(),
            )),
        ]
    }

    pub(in crate::app::filelist) fn begin_request(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> u64 {
        self.workflow.pending_after_index = None;
        let request_id = self.workflow.next_request_id;
        self.workflow.next_request_id = self.workflow.next_request_id.saturating_add(1);
        self.workflow.pending_request_id = Some(request_id);
        self.workflow.pending_request_tab_id = Some(tab_id);
        self.workflow.pending_root = Some(root);
        self.workflow.pending_cancel = Some(cancel);
        self.workflow.in_progress = true;
        self.workflow.cancel_requested = false;
        request_id
    }

    pub(in crate::app::filelist) fn clear_request(&mut self) {
        self.workflow.pending_request_id = None;
        self.workflow.pending_request_tab_id = None;
        self.workflow.pending_root = None;
        self.workflow.pending_cancel = None;
        self.workflow.in_progress = false;
        self.workflow.cancel_requested = false;
    }

    pub(in crate::app::filelist) fn settle_response(
        &mut self,
        request_id: u64,
    ) -> Option<FileListRequestContext> {
        if self.workflow.pending_request_id != Some(request_id) {
            return None;
        }
        let context = FileListRequestContext {
            root: self.workflow.pending_root.clone(),
            tab_id: self.workflow.pending_request_tab_id,
        };
        self.clear_request();
        Some(context)
    }

    fn classify_response_scope(
        requested_root: Option<&Path>,
        response_root: &Path,
        current_root: &Path,
    ) -> FileListResponseScope {
        let response_root_key = path_key(response_root);
        let same_requested_root = requested_root
            .map(|root| path_key(root) == response_root_key)
            .unwrap_or(true);
        if !same_requested_root {
            return FileListResponseScope::StaleRequestedRoot;
        }
        if path_key(current_root) == response_root_key {
            FileListResponseScope::CurrentRoot
        } else {
            FileListResponseScope::PreviousRoot
        }
    }

    pub(in crate::app::filelist) fn settle_response_context_commands(
        &mut self,
        request_id: u64,
        response_root: &Path,
        current_root: &Path,
    ) -> Option<(FileListResponseContext, Vec<FileListCommand>)> {
        let context = self.settle_response(request_id)?;
        let response_context = FileListResponseContext {
            tab_id: context.tab_id,
            root_scope: Self::classify_response_scope(
                context.root.as_deref(),
                response_root,
                current_root,
            ),
        };
        Some((
            response_context,
            vec![FileListCommand::Ui(FileListUiCommand::RefreshStatusLine)],
        ))
    }

    pub(in crate::app::filelist) fn request_cancel(&mut self) -> Option<Arc<AtomicBool>> {
        if !self.workflow.in_progress || self.workflow.cancel_requested {
            return None;
        }
        self.workflow.cancel_requested = true;
        self.workflow.pending_cancel.as_ref().map(Arc::clone)
    }

    pub(in crate::app::filelist) fn cancel_stale_pending_confirmation(
        &mut self,
        current_tab_id: u64,
        current_root_key: &str,
    ) -> Option<u64> {
        let should_cancel = self
            .workflow
            .pending_confirmation
            .as_ref()
            .is_some_and(|pending| {
                pending.tab_id == current_tab_id && path_key(&pending.root) != current_root_key
            });
        if should_cancel {
            return self
                .workflow
                .pending_confirmation
                .take()
                .map(|pending| pending.prepared_request_id);
        }
        None
    }

    pub(in crate::app::filelist) fn cancel_stale_pending_ancestor_confirmation(
        &mut self,
        current_tab_id: u64,
        current_root_key: &str,
    ) -> Option<u64> {
        let should_cancel = self
            .workflow
            .pending_ancestor_confirmation
            .as_ref()
            .is_some_and(|pending| {
                pending.tab_id == current_tab_id && path_key(&pending.root) != current_root_key
            });
        if should_cancel {
            return self
                .workflow
                .pending_ancestor_confirmation
                .take()
                .map(|pending| pending.prepared_request_id);
        }
        None
    }

    pub(in crate::app::filelist) fn cancel_stale_pending_use_walker_confirmation(
        &mut self,
        current_tab_id: u64,
        current_root_key: &str,
    ) -> bool {
        let should_cancel = self
            .workflow
            .pending_use_walker_confirmation
            .as_ref()
            .is_some_and(|pending| {
                pending.source_tab_id == current_tab_id
                    && path_key(&pending.root) != current_root_key
            });
        if should_cancel {
            self.workflow.pending_use_walker_confirmation = None;
        }
        should_cancel
    }

    pub(in crate::app) fn clear_pending_for_tab(&mut self, tab_id: u64) -> Vec<u64> {
        let mut prepared_request_ids = Vec::new();
        if self.workflow.pending_request_tab_id == Some(tab_id) {
            if let Some(cancel) = self.workflow.pending_cancel.as_ref() {
                cancel.store(true, Ordering::Relaxed);
            }
            self.clear_request();
        }
        self.workflow
            .pending_index_completion_notices
            .retain(|_, pending| pending.tab_id != tab_id);
        if self
            .workflow
            .pending_after_index
            .as_ref()
            .is_some_and(|pending| pending.tab_id == tab_id)
        {
            self.workflow.pending_after_index = None;
        }
        if self
            .workflow
            .pending_confirmation
            .as_ref()
            .is_some_and(|pending| pending.tab_id == tab_id)
        {
            if let Some(pending) = self.workflow.pending_confirmation.take() {
                prepared_request_ids.push(pending.prepared_request_id);
            }
        }
        if self
            .workflow
            .pending_ancestor_confirmation
            .as_ref()
            .is_some_and(|pending| pending.tab_id == tab_id)
        {
            if let Some(pending) = self.workflow.pending_ancestor_confirmation.take() {
                prepared_request_ids.push(pending.prepared_request_id);
            }
        }
        if self
            .workflow
            .pending_use_walker_confirmation
            .as_ref()
            .is_some_and(|pending| pending.source_tab_id == tab_id)
        {
            self.workflow.pending_use_walker_confirmation = None;
        }
        prepared_request_ids
    }
}

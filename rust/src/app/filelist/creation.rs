use super::super::{
    FileListInput, FlistWalkerApp, PendingFileListAfterIndex, PendingFileListAncestorConfirmation,
    PendingFileListConfirmation, PendingFileListUseWalkerConfirmation,
};
use std::path::PathBuf;
use std::sync::Arc;
impl FlistWalkerApp {
    pub(in crate::app) fn discard_prepared_filelist_snapshot(&mut self, request_id: u64) {
        let commands = self
            .shell
            .features
            .filelist
            .discard_prepared_commands(request_id);
        self.dispatch_filelist_commands(commands);
    }

    pub(in crate::app) fn start_filelist_creation(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        prepared_request_id: u64,
        propagate_to_ancestors: bool,
    ) {
        let commands = self.shell.features.filelist.start_request_commands(
            tab_id,
            root,
            prepared_request_id,
            propagate_to_ancestors,
        );
        self.dispatch_filelist_commands(commands);
    }

    pub(in crate::app) fn request_filelist_creation(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        entries: impl Into<crate::indexer::WalkSnapshot>,
    ) {
        let snapshot = if self.current_tab_id() == Some(tab_id) {
            self.shell.runtime.freshness.as_ref()
        } else {
            self.shell
                .tabs
                .iter()
                .find(|tab| tab.id == tab_id)
                .and_then(|tab| tab.result_state.committed.freshness.as_ref())
        };
        let walked_root = snapshot
            .filter(|s| s.root == root)
            .and_then(|s| s.walked_root.clone());
        self.request_walked_filelist_creation(
            tab_id,
            root,
            FileListInput::Paths(entries.into()),
            walked_root,
        );
    }

    pub(in crate::app) fn request_walked_filelist_creation(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        entries: FileListInput,
        walked_root: Option<crate::indexer::WalkedRoot>,
    ) {
        let commands = self.shell.features.filelist.start_preflight_commands(
            tab_id,
            root,
            entries,
            walked_root,
        );
        self.dispatch_filelist_commands(commands);
    }

    pub(in crate::app) fn complete_filelist_preflight(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        prepared_request_id: u64,
        existing_path: Option<PathBuf>,
        auto_update: Option<bool>,
        ancestor_confirmation_needed: bool,
    ) {
        self.shell
            .features
            .filelist
            .shared
            .prepare_creation(prepared_request_id, auto_update);
        let notice = match existing_path.as_deref() {
            Some(path) if !crate::indexer::is_cache_list(path) => {
                format!(
                    "{} already exists. Choose overwrite or cancel.",
                    path.display()
                )
            }
            _ => "Choose whether to create FileList.txt".to_owned(),
        };
        self.shell.features.filelist.workflow.pending_confirmation =
            Some(PendingFileListConfirmation {
                tab_id,
                root,
                prepared_request_id,
                existing_path,
                ancestor_confirmation_needed,
            });
        self.set_notice(notice);
    }

    pub(in crate::app) fn request_filelist_creation_after_overwrite_check(
        &mut self,
        tab_id: u64,
        root: PathBuf,
        prepared_request_id: u64,
        ancestor_confirmation_needed: bool,
    ) {
        if ancestor_confirmation_needed {
            self.shell
                .features
                .filelist
                .workflow
                .pending_ancestor_confirmation = Some(PendingFileListAncestorConfirmation {
                tab_id,
                root,
                prepared_request_id,
            });
            self.set_notice(
                "Create File List will also update parent FileList entries. Continue or choose current root only.",
            );
            return;
        }
        self.start_filelist_creation(tab_id, root, prepared_request_id, false);
    }

    fn reuse_walker_for_filelist(&mut self, tab_id: u64) -> bool {
        let indexing = &self.shell.indexing;
        let runtime = &self.shell.runtime;
        if !indexing.index_start_admitted(tab_id)
            || indexing.lifecycle() != crate::app::TabResourceLifecycle::Ready
            || !indexing.committed_snapshot_present()
            || indexing.in_progress
            || indexing.pending_finish.is_some()
            || indexing.pending_request_id.is_some()
            || indexing.refresh_after_pending_finish.is_some()
            || indexing.root_after_pending_finish.is_some()
            || indexing.build_reclaim_pending
        {
            return false;
        }
        let Some(snapshot) = runtime.freshness.as_ref().filter(|s| {
            s.root == runtime.root
                && s.source == crate::indexer::IndexSource::Walker
                && s.reusable_walker_follow_links == Some(runtime.follow_links)
                && s.walked_root.is_some()
        }) else {
            return false;
        };

        // Share the complete, unfiltered input. Query, sort and the display
        // limit must never change membership in the saved list.
        let commands = self.shell.features.filelist.start_preflight_commands(
            tab_id,
            runtime.root.clone(),
            FileListInput::Walker {
                entries: Arc::clone(&runtime.all_entries),
                ignore_terms: self
                    .shell
                    .ui
                    .ignore_list_enabled
                    .then(|| Arc::clone(&runtime.ignore_list_terms)),
                ignore_case: runtime.ignore_case,
            },
            snapshot.walked_root.clone(),
        );
        self.set_notice("Creating File List from the last complete Walker scan");
        self.dispatch_filelist_commands(commands);
        true
    }

    pub(in crate::app) fn create_filelist(&mut self) {
        if self.shell.ui.ignore_list_enabled && self.shell.runtime.ignore_list_terms.unavailable {
            self.set_notice("Refresh or disable Ignore List before creating FileList");
            return;
        }
        if self.shell.features.filelist.workflow.in_progress {
            self.set_notice("Create File List is already running");
            return;
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_confirmation
            .is_some()
        {
            self.set_notice("Choose a File List action or cancel first");
            return;
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_ancestor_confirmation
            .is_some()
        {
            self.set_notice("Confirm ancestor FileList update choice or cancel first");
            return;
        }
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_use_walker_confirmation
            .is_some()
        {
            self.set_notice("Confirm Create File List action or cancel first");
            return;
        }
        let Some(tab_id) = self.current_tab_id() else {
            self.set_notice("Create File List is unavailable without an active tab");
            return;
        };
        if self.filelist_source_selected() {
            self.shell
                .features
                .filelist
                .workflow
                .pending_use_walker_confirmation = Some(PendingFileListUseWalkerConfirmation {
                source_tab_id: tab_id,
                root: self.shell.runtime.root.clone(),
            });
            self.set_notice("Confirmation required: Create File List needs Walker indexing");
            return;
        }

        let filters_adjusted =
            !self.shell.runtime.include_files || !self.shell.runtime.include_dirs;
        if !self.shell.runtime.include_files || !self.shell.runtime.include_dirs {
            self.shell.runtime.include_files = true;
            self.shell.runtime.include_dirs = true;
        }

        if self.reuse_walker_for_filelist(tab_id) {
            if filters_adjusted {
                self.apply_entry_filters(true);
            }
            return;
        }

        self.shell.features.filelist.workflow.pending_after_index =
            Some(PendingFileListAfterIndex {
                tab_id,
                root: self.shell.runtime.root.clone(),
                index_request_id: None,
            });
        self.request_create_filelist_walker_refresh();
        if self
            .shell
            .features
            .filelist
            .workflow
            .pending_after_index
            .is_none()
        {
            return;
        }
        self.set_notice(if filters_adjusted {
            "Preparing complete Walker snapshot with files/folders enabled before Create File List"
        } else {
            "Preparing fresh complete Walker snapshot before Create File List"
        });
    }
}

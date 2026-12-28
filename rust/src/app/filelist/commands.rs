use super::super::{FileListInput, FileListRequest, FileListRequestPhase, FlistWalkerApp};
// FileList reducer command surface. FileListManager owns the workflow state,
// and this module bridges those commands back into FlistWalkerApp.
pub(super) enum FileListUiCommand {
    RefreshStatusLine,
    SetNotice(String),
}

pub(super) enum FileListWorkerCommand {
    Start(Box<FileListRequest>),
}

pub(super) enum FileListAppCommand {
    RequestIndexRefresh,
    RequestBackgroundIndexRefreshForTab(usize),
    SetUseFileListForTab {
        tab_index: usize,
        use_filelist: bool,
    },
}

pub(super) enum FileListCommand {
    Ui(FileListUiCommand),
    Worker(FileListWorkerCommand),
    App(FileListAppCommand),
}
impl FlistWalkerApp {
    pub(in crate::app::filelist) fn dispatch_filelist_commands(
        &mut self,
        commands: Vec<FileListCommand>,
    ) {
        for command in commands {
            match command {
                FileListCommand::Ui(FileListUiCommand::RefreshStatusLine) => {
                    self.refresh_status_line();
                }
                FileListCommand::Ui(FileListUiCommand::SetNotice(notice)) => {
                    self.set_notice(notice);
                }
                FileListCommand::Worker(FileListWorkerCommand::Start(req)) => {
                    let req = *req;
                    #[cfg(test)]
                    let req = {
                        let mut req = req;
                        req.profile = self
                            .test_settings_paths
                            .as_ref()
                            .and_then(|p| p.ui_state.parent().map(std::path::Path::to_owned));
                        req
                    };
                    let discard_only = matches!(req.phase, FileListRequestPhase::Discard);
                    if let Err(error) = self.shell.worker_bus.filelist.tx.send(req) {
                        // A reused snapshot is still held by the active tab.
                        if let Some(
                            input @ (FileListInput::Paths { .. } | FileListInput::Dedicated { .. }),
                        ) = error.0.entries
                        {
                            self.stage_filelist_snapshot_reclaim(input);
                        }
                        if discard_only {
                            continue;
                        }
                        let fallback = self.shell.features.filelist.send_failure_commands();
                        self.dispatch_filelist_commands(fallback);
                    }
                }
                FileListCommand::App(FileListAppCommand::RequestIndexRefresh) => {
                    self.request_index_refresh();
                }
                FileListCommand::App(FileListAppCommand::RequestBackgroundIndexRefreshForTab(
                    tab_index,
                )) => {
                    self.request_background_index_refresh_for_tab(tab_index);
                }
                FileListCommand::App(FileListAppCommand::SetUseFileListForTab {
                    tab_index,
                    use_filelist,
                }) => {
                    if let Some(tab) = self.shell.tabs.get_mut(tab_index) {
                        tab.use_filelist = use_filelist;
                    }
                    if tab_index == self.shell.tabs.active_tab_index() {
                        self.shell.runtime.use_filelist = use_filelist;
                    }
                }
            }
        }
    }
}

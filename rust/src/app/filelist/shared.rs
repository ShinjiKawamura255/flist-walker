//! One worker and one in-flight operation. All path access and ownership
//! checks are on the worker, even when the server is unreachable.
use crate::app::{freshness::FileListChange, FlistWalkerApp, TabResourceLifecycle};
use crate::indexer::{
    auto::{self, Action, Info, Outcome},
    IndexSource,
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, PartialEq, Eq, Debug)]
struct Owner {
    tab: u64,
    generation: u64,
    root: PathBuf,
    path: PathBuf,
}
struct Job {
    #[cfg(test)]
    profile: Option<PathBuf>,
    owner: Owner,
    action: Action,
    cancel: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Result<Outcome, String>>,
}
struct Pending {
    owner: Owner,
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<Result<Outcome, String>>,
    updating: bool,
}
#[derive(Default)]
pub(in crate::app) struct Maintenance {
    tx: Option<mpsc::SyncSender<Job>>,
    pending: Option<Pending>,
    owner: Option<Owner>,
    info: Option<Info>,
    last_input: Option<Instant>,
    next: Option<Instant>,
    changed: bool,
    message: String,
    create: Option<(u64, PathBuf)>,
}

impl Maintenance {
    pub(in crate::app) fn clear_creation(&mut self) {
        self.create = None;
    }

    pub(in crate::app) fn take_creation(&mut self, tab: u64, root: &Path) -> bool {
        if self
            .create
            .as_ref()
            .is_some_and(|(t, r)| *t == tab && r == root)
        {
            self.create = None;
            true
        } else {
            false
        }
    }
    pub(in crate::app) fn running_for(&self, tab: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.owner.tab == tab && !p.cancel.load(Ordering::Acquire))
    }
    pub(in crate::app) fn cancel(&self, tab: u64) {
        if let Some(p) = self.pending.as_ref().filter(|p| p.owner.tab == tab) {
            p.cancel.store(true, Ordering::Release);
        }
    }
}

fn worker(rx: mpsc::Receiver<Job>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        let job = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(j) => j,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let stop = || shutdown.load(Ordering::Acquire) || job.cancel.load(Ordering::Acquire);
        let result = (|| -> anyhow::Result<_> {
            anyhow::ensure!(!stop(), "Canceled");
            #[cfg(test)]
            let profile = job
                .profile
                .ok_or_else(|| anyhow::anyhow!("No test profile"))?;
            #[cfg(not(test))]
            let profile = crate::runtime_config::settings_base_dir()
                .ok_or_else(|| anyhow::anyhow!("Settings unavailable"))?;
            anyhow::ensure!(
                job.owner
                    .path
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("Missing parent"))?
                    .canonicalize()?
                    == job.owner.root.canonicalize()?,
                "Not a root FileList"
            );
            auto::run(&job.owner.path, &profile, job.action, &stop)
        })();
        let _ = job.reply.try_send(result.map_err(|e| e.to_string()));
    }
}

impl FlistWalkerApp {
    fn shared_owner(&self) -> Option<Owner> {
        let tab = self.current_tab_id()?;
        let s = self.shell.runtime.freshness.as_ref()?;
        let IndexSource::FileList(path) = &s.source else {
            return None;
        };
        if !self.shell.runtime.use_filelist
            || s.root != self.shell.runtime.root
            || !self.shell.indexing.index_start_admitted(tab)
            || self.shell.indexing.lifecycle() != TabResourceLifecycle::Ready
            || self.shell.indexing.in_progress
            || self.shell.indexing.pending_finish.is_some()
            || self.can_cancel_create_filelist()
        {
            return None;
        }
        Some(Owner {
            tab,
            root: s.root.clone(),
            generation: s.request_id,
            path: path.clone(),
        })
    }

    fn start_shared(&mut self, action: Action) {
        let Some(owner) = self.shared_owner() else {
            return;
        };
        let shared = &mut self.shell.features.filelist.shared;
        if shared.pending.is_some() || shared.owner.as_ref() != Some(&owner) {
            return;
        }
        if shared.tx.is_none() {
            let Some(runtime) = self.shell.worker_runtime.as_mut() else {
                return;
            };
            let shutdown = runtime.shutdown_token();
            let (tx, rx) = mpsc::sync_channel(1);
            match std::thread::Builder::new()
                .name("flistwalker-shared-list".into())
                .spawn(move || worker(rx, shutdown))
            {
                Ok(handle) => runtime.push("shared-filelist", handle),
                Err(e) => {
                    shared.message = e.to_string();
                    shared.next = None;
                    return;
                }
            }
            shared.tx = Some(tx);
        }
        let (reply, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let updating = matches!(action, Action::Update { .. });
        shared.next = None;
        shared.message.clear();
        let job = Job {
            #[cfg(test)]
            profile: self
                .test_settings_paths
                .as_ref()
                .and_then(|s| s.ui_state.parent().map(Path::to_path_buf)),
            owner: owner.clone(),
            action,
            cancel: cancel.clone(),
            reply,
        };
        if shared.tx.as_ref().unwrap().try_send(job).is_err() {
            shared.message = "FileList worker unavailable".into();
            return;
        }
        shared.pending = Some(Pending {
            owner,
            cancel,
            reply: rx,
            updating,
        });
    }

    pub(in crate::app) fn tick_shared_filelist(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let owner = self.shared_owner();
        let changed = self
            .shell
            .runtime
            .freshness
            .as_ref()
            .is_some_and(|s| s.change == FileListChange::Changed);
        let active = ctx.input(|i| i.focused && !i.viewport().close_requested());
        let busy = self.shell.search.in_progress();
        let shared = &mut self.shell.features.filelist.shared;
        if shared.owner != owner {
            if let Some(p) = &shared.pending {
                p.cancel.store(true, Ordering::Release);
            }
            shared.owner = owner.clone();
            shared.info = None;
            shared.message.clear();
            shared.last_input = Some(now);
            shared.next = Some(now);
            shared.changed = false;
        }
        if ctx.input(|i| !i.events.is_empty()) || busy {
            shared.last_input = Some(now);
        }
        if let Some(p) = shared.pending.as_ref() {
            ctx.request_repaint_after(Duration::from_millis(100));
            let reply = match p.reply.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("FileList worker disconnected".into()),
            };
            let p = shared.pending.take().unwrap();
            if Some(p.owner) != owner || p.cancel.load(Ordering::Acquire) {
                return;
            }
            match reply {
                Err(error) => {
                    shared.message = format!("Automatic update paused — {error}");
                    shared.next = None;
                }
                Ok(out) => {
                    let reload = out.refresh || (changed && out.info.enabled && !out.info.paused);
                    shared.info = Some(out.info);
                    shared.message = out.message;
                    shared.next = Some(if p.updating {
                        now + Duration::from_secs(60)
                    } else {
                        now
                    });
                    if reload {
                        let notice = std::mem::take(&mut shared.message);
                        self.refresh_changed_filelist();
                        if !notice.is_empty() {
                            self.set_notice(notice);
                        }
                        return;
                    }
                }
            }
        }
        if owner.is_none() || !active || busy || !self.filelist_auto_check_enabled {
            return;
        }
        if changed && !shared.changed {
            shared.next = Some(now);
            shared.info = None;
        }
        shared.changed = changed;
        let Some(next) = shared.next else {
            return;
        };
        let idle = shared.last_input.unwrap_or(now) + Duration::from_secs(3);
        let due = idle.max(next);
        if now < due {
            ctx.request_repaint_after(due - now);
            return;
        }
        let action = match &shared.info {
            None => Action::Inspect,
            Some(info) if info.due() && !changed => Action::Update {
                now: false,
                expected: info.clone(),
            },
            Some(info) if info.approved && info.enabled && !info.paused => {
                ctx.request_repaint_after(Duration::from_secs(60));
                return;
            }
            _ => return,
        };
        self.start_shared(action);
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    pub(in crate::app) fn shared_creation_toggle(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.current_tab_id() else {
            return;
        };
        let root = &self.shell.runtime.root;
        let state = &mut self.shell.features.filelist.shared;
        let mut enabled = state
            .create
            .as_ref()
            .is_some_and(|(t, r)| *t == tab && r == root);
        if ui
            .checkbox(
                &mut enabled,
                "Enable shared auto-update on next Create File List",
            )
            .changed()
        {
            state.create = enabled.then(|| (tab, root.clone()));
        }
        if enabled {
            ui.label("Default interval: 24 h. Allow this PC separately after creation.");
        }
    }

    pub(in crate::app) fn shared_filelist_menu(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        ui.menu_button("Auto-update…", |ui| {
            ui.set_max_width(340.0);
            self.shared_creation_toggle(ui);
            ui.separator();
            if !self.filelist_auto_check_enabled {
                ui.label("Enable FileList change checks in Settings → Search to run scheduled updates.");
            }
            let state = &self.shell.features.filelist.shared;
            let Some(owner) = self.shared_owner().filter(|o| Some(o) == state.owner.as_ref()) else {
                ui.label("Load a FileList to manage shared updates.");
                return;
            };
            ui.label(format!("Shared settings for {}", owner.path.display()));
            if state.pending.is_some() {
                ui.spinner();
                return;
            }
            if let Some(info) = &state.info {
                ui.label(format!("Interval: {} h", info.hours));
                let mut enabled = info.enabled;
                if !enabled && info.reviewed.is_none() {
                    if ui.button("Review FileList before enabling updates").clicked() {
                        action = Some(Action::Review);
                    }
                } else if ui.checkbox(&mut enabled, "Enable automatic updates for everyone").changed() {
                    action = Some(Action::Configure {enable: enabled, reviewed: info.reviewed});
                }
                ui.label("Authorized PCs replace this list from a full scan. Only allow PCs with access to all entries.");
                let mut approved = info.approved;
                if ui.checkbox(&mut approved, "Allow this PC to update this folder").changed() {
                    action = Some(Action::Permit(approved));
                }
                if info.paused {
                    ui.label("External edit or invalid header. Review the text before resuming.");
                    if info.enabled && ui.button("Accept edits and resume").clicked() {
                        action = Some(Action::Configure {enable:true, reviewed: info.reviewed});
                    }
                }
                let ready = info.enabled && approved && !info.paused;
                if ui.add_enabled(ready, egui::Button::new("Update Now")).clicked() {
                    action = Some(Action::Update { now: true, expected: info.clone() });
                }
            }
            if ui.button("Check shared settings").clicked() {
                action = Some(Action::Inspect);
            }
            if action.is_some() {
                ui.close();
            }
        });
        if let Some(op) = action {
            self.start_shared(op);
            ui.ctx().request_repaint();
        }
    }
    pub(in crate::app) fn shared_filelist_status(&self, ui: &mut egui::Ui) {
        let state = &self.shell.features.filelist.shared;
        if let Some(job) = &state.pending {
            if Some(&job.owner) == state.owner.as_ref() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if job.updating {
                        "Updating FileList in background…"
                    } else {
                        "Checking shared FileList…"
                    });
                });
            }
        } else if !state.message.is_empty() {
            ui.label(&state.message);
        } else if let Some(info) = &state.info {
            if info.paused {
                ui.label("Auto-update paused — review edits in Auto-update…");
            } else if info.enabled {
                ui.label(format!(
                    "Shared auto-update · {} h · {}",
                    info.hours,
                    if info.approved {
                        "This PC can update"
                    } else {
                        "Read only on this PC"
                    }
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{test_root, test_settings_scope};
    use std::{fs, time::SystemTime};

    #[test]
    fn tc_238_gui_idle_refresh_and_stop_respect_the_loaded_generation() {
        let scope = test_settings_scope("shared-worker-settings");
        let root = test_root("shared-worker");
        fs::create_dir(&root).unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "one\n").unwrap();
        fs::write(root.join("one"), []).unwrap();
        fs::write(root.join("two"), []).unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let reviewed = auto::run(&list, profile, Action::Inspect, &|| false)
            .unwrap()
            .info
            .reviewed;
        auto::run(
            &list,
            profile,
            Action::Configure {
                enable: true,
                reviewed,
            },
            &|| false,
        )
        .unwrap();
        auto::run(&list, profile, Action::Permit(true), &|| false).unwrap();
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(90000))
            .unwrap();
        let mut app = scope.app(root.clone(), 50, String::new());
        app.filelist_auto_check_enabled = true;
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let frame = |app: &mut FlistWalkerApp, focused| {
            app.poll_index_response();
            app.poll_search_response();
            let _ = ctx.run_ui(
                egui::RawInput {
                    focused,
                    ..Default::default()
                },
                |_| app.tick_shared_filelist(&ctx),
            );
            assert!(
                Instant::now() < deadline,
                "{:?} {}",
                app.shared_owner(),
                app.shell.features.filelist.shared.message
            );
            std::thread::sleep(Duration::from_millis(2));
        };
        while app.shared_owner().is_none() || app.shell.search.in_progress() {
            frame(&mut app, true);
        }
        frame(&mut app, true);
        let before = app.shared_owner().unwrap();
        assert!(app.shell.features.filelist.shared.pending.is_none());
        app.shell.features.filelist.shared.last_input =
            Some(Instant::now() - Duration::from_secs(5));
        frame(&mut app, false);
        assert!(app.shell.features.filelist.shared.pending.is_none());
        while app
            .shared_owner()
            .is_none_or(|o| o.generation == before.generation)
        {
            app.shell.features.filelist.shared.last_input =
                Some(Instant::now() - Duration::from_secs(5));
            frame(&mut app, true);
        }
        assert!(fs::read_to_string(&list)
            .unwrap()
            .lines()
            .any(|s| s == "two"));
        app.start_shared(Action::Inspect);
        let cancel = app
            .shell
            .features
            .filelist
            .shared
            .pending
            .as_ref()
            .unwrap()
            .cancel
            .clone();
        app.stop_current_indexing();
        assert!(cancel.load(Ordering::Acquire));
        while app.shell.features.filelist.shared.pending.is_some() {
            frame(&mut app, true);
        }
        assert!(app.shell.features.filelist.shared.info.is_none());
        assert!(app.shared_owner().is_none());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

//! One worker and one in-flight operation. All path access and ownership
//! checks are on the worker, even when the server is unreachable.
use crate::app::{
    freshness::{FileListChange, FileObservation},
    render::{action_button, action_menu, baseline_control},
    render_panels::aligned_checkbox,
    FlistWalkerApp, TabResourceLifecycle,
};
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
    time::{Duration, Instant, SystemTime},
};

const FILELIST_BUSY: &str = "Wait for the current FileList operation to finish.";
const UPDATE_SCOPE: &str = "Auto-update and its interval are saved for all PCs using this list. Updates scan the whole folder and replace the FileList. Unreadable entries are retained.";
const UPDATE_HELP: &str = "Update Now scans this folder once, even when auto-update is off. It keeps old entries that cannot be verified.";

#[derive(Clone, PartialEq, Eq, Debug)]
struct Owner {
    tab: u64,
    generation: u64,
    root: PathBuf,
    path: PathBuf,
}

#[derive(Clone, Debug)]
pub(in crate::app) struct ScanStamp {
    path: PathBuf,
    modified: SystemTime,
    digest: String,
}

#[derive(Default)]
struct Schedule {
    checked: Option<String>,
    saved: Option<String>,
    next: Option<String>,
}

impl Schedule {
    // Local time conversion can read timezone files. Prepare labels on the worker.
    fn for_list(info: &Info) -> Self {
        use crate::ui_model::format_local_timestamp;
        let checked = info.checked;
        Self {
            checked: checked.and_then(format_local_timestamp),
            saved: info
                .modified
                .filter(|t| Some(*t) > checked)
                .and_then(format_local_timestamp),
            next: info.next_update_at().and_then(format_local_timestamp),
        }
    }

    fn apply_scan(
        &mut self,
        receipt: &mut Option<ScanStamp>,
        path: &Path,
        info: &Info,
        wrote: bool,
    ) {
        let (Some(modified), Some(digest)) = (info.modified, &info.digest) else {
            return;
        };
        if !info.warnings.is_empty() || (info.partial && info.checked < info.modified) {
            *receipt = None;
            return;
        }
        if wrote {
            *receipt = Some(ScanStamp {
                path: path.to_owned(),
                modified,
                digest: digest.clone(),
            });
        }
        if self.saved.is_some()
            && receipt
                .as_ref()
                .is_some_and(|s| s.path == path && s.modified == modified && s.digest == *digest)
        {
            self.checked = self.saved.take();
        }
    }
}

type Reply = Result<(Outcome, Schedule), String>;
enum Job {
    Work(Box<Operation>),
    Copy(auto::Warnings, mpsc::SyncSender<String>),
}
struct Operation {
    unsaved: Option<Info>,
    inspected: Option<PathBuf>,
    #[cfg(test)]
    profile: Option<PathBuf>,
    owner: Owner,
    action: Action,
    cancel: Arc<AtomicBool>,
    reply: mpsc::SyncSender<Reply>,
}
struct Pending {
    owner: Owner,
    cancel: Arc<AtomicBool>,
    reply: mpsc::Receiver<Reply>,
    updating: bool,
    scheduled: bool,
}
struct CreationUpdate {
    request_id: u64,
    initial: bool,
    enabled: bool,
}

#[derive(Default)]
pub(in crate::app) struct Maintenance {
    tx: Option<mpsc::SyncSender<Job>>,
    pending: Option<Pending>,
    owner: Option<Owner>,
    info: Option<Info>,
    // One accepted warning report can survive the refresh it triggered.
    unsaved: Option<(Owner, Info)>,
    schedule: Schedule,
    last_input: Option<Instant>,
    next: Option<Instant>,
    observed: Option<FileObservation>,
    interval_draft: u64,
    message: String,
    create: Option<CreationUpdate>,
    confirm_full: bool,
    copying: Option<(Owner, Option<SystemTime>, mpsc::Receiver<String>)>,
}

impl Maintenance {
    fn copy_details(&mut self, ctx: &egui::Context) {
        if self.copying.is_some() {
            return;
        }
        let (Some(worker), Some(owner), Some(info)) = (&self.tx, &self.owner, &self.info) else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        if worker
            .try_send(Job::Copy(info.warnings.clone(), tx))
            .is_ok()
        {
            self.copying = Some((owner.clone(), info.partial_at, rx));
            ctx.request_repaint();
        }
    }
    fn poll_copy(&mut self, ctx: &egui::Context) {
        let Some((owner, stamp, rx)) = &self.copying else {
            return;
        };
        if self.owner.as_ref() == Some(owner)
            && self.info.as_ref().is_some_and(|i| i.partial_at == *stamp)
        {
            match rx.try_recv() {
                Ok(text) => ctx.copy_text(text),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(20));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        self.copying = None;
    }

    pub(in crate::app) fn activity(&self) -> Option<&str> {
        if let Some(job) = &self.pending {
            if self.owner.as_ref() != Some(&job.owner) || job.cancel.load(Ordering::Acquire) {
                return None;
            }
            return Some(if job.updating {
                "Updating FileList in background..."
            } else {
                "Checking FileList..."
            });
        }
        (!self.message.is_empty()).then_some(self.message.as_str())
    }

    pub(in crate::app) fn clear_creation(&mut self) {
        self.create = None;
    }

    pub(super) fn prepare_creation(&mut self, request_id: u64, enabled: Option<bool>) {
        self.create = enabled.map(|initial| CreationUpdate {
            request_id,
            initial,
            enabled: initial,
        });
    }

    pub(in crate::app) fn can_choose_creation(&self, request_id: u64) -> bool {
        self.create
            .as_ref()
            .is_some_and(|c| c.request_id == request_id)
    }

    pub(in crate::app) fn toggle_creation(&mut self) {
        if let Some(choice) = &mut self.create {
            choice.enabled = !choice.enabled;
        }
    }

    pub(in crate::app) fn take_creation(&mut self, request_id: u64) -> Option<bool> {
        // Let the prepared write preserve the existing header unless explicitly changed.
        self.create
            .take()
            .filter(|c| c.request_id == request_id && c.enabled != c.initial)
            .map(|c| c.enabled)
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
            Ok(Job::Work(j)) => *j,
            Ok(Job::Copy(report, reply)) => {
                let _ = reply.try_send(report.copy_text());
                continue;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let stop = || shutdown.load(Ordering::Acquire) || job.cancel.load(Ordering::Acquire);
        let result = (|| -> anyhow::Result<_> {
            anyhow::ensure!(!stop(), "Canceled");
            #[cfg(test)]
            let profile = job.profile;
            #[cfg(not(test))]
            let profile = crate::runtime_config::settings_base_dir();
            anyhow::ensure!(
                job.owner
                    .path
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("Missing parent"))?
                    .canonicalize()?
                    == job.owner.root.canonicalize()?,
                "Not a root FileList"
            );
            let mut out = auto::run_inspected(
                &job.owner.path,
                profile.as_deref(),
                job.action,
                job.inspected.as_deref(),
                &stop,
            )?;
            if let Some(previous) = job.unsaved {
                out.info.restore_unsaved(&previous);
            }
            let schedule = Schedule::for_list(&out.info);
            Ok((out, schedule))
        })();
        let _ = job.reply.try_send(result.map_err(|e| e.to_string()));
    }
}

fn creation_toggle(
    ui: &mut egui::Ui,
    choice: &mut CreationUpdate,
    pending: &crate::app::PendingFileListConfirmation,
    selected: bool,
) {
    let label = if pending.dialog_kind() == crate::app::FileListDialogKind::Output {
        "Enable auto-update on creation"
    } else {
        "Enable auto-update"
    };
    let toggle = aligned_checkbox(ui, &mut choice.enabled, label).on_hover_text(UPDATE_SCOPE);
    if selected {
        ui.painter().rect_stroke(
            toggle.rect.expand(2.),
            3.,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Outside,
        );
    }
    if pending.existing_path.is_none() {
        if choice.enabled {
            ui.label(
                "All PCs using this list share the interval. It defaults to 1 h for local storage and 24 h otherwise.",
            );
        }
    } else {
        ui.label(match (choice.initial, choice.enabled) {
            (true, true) => "Auto-update stays on for all PCs using this list.",
            (true, false) => "Saving turns off auto-update for all PCs using this list.",
            (false, true) => "Saving turns on auto-update for all PCs using this list.",
            (false, false) => "Auto-update stays off for all PCs using this list.",
        });
    }
}

fn interval_editor(ui: &mut egui::Ui, draft: &mut u64, hours: u64) -> bool {
    let style = egui::TextStyle::Button;
    let height = ui
        .spacing()
        .interact_size
        .y
        .max(ui.text_style_height(&style) + 2. * ui.spacing().button_padding.y);
    ui.horizontal(|ui| {
        ui.style_mut().drag_value_text_style = style.clone();
        ui.spacing_mut().interact_size.y = height;
        let label = baseline_control(ui, |ui| {
            let caption = egui::RichText::new("Interval (hours)").text_style(style.clone());
            ui.add_sized([0., height], egui::Label::new(caption).extend())
        })
        .on_hover_text(UPDATE_SCOPE);
        let interval = egui::DragValue::new(&mut *draft).range(1..=8760);
        // While typing, let the editor position text, selection and caret together.
        let value = if ui.memory(|m| m.has_focus(ui.next_auto_id())) {
            ui.add(interval)
        } else {
            baseline_control(ui, |ui| ui.add(interval))
        };
        value.labelled_by(label.id).on_hover_text(UPDATE_SCOPE);
        let apply = ui.add_enabled(
            *draft != hours,
            action_button(egui::RichText::new("Apply").text_style(style)),
        );
        apply
            .on_hover_text(UPDATE_SCOPE)
            .on_disabled_hover_text(if ui.is_enabled() {
                "Change the interval before applying it."
            } else {
                FILELIST_BUSY
            })
            .clicked()
    })
    .inner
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
            || s.change == FileListChange::SelectionChanged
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

    fn shared_observation(&self) -> Option<FileObservation> {
        self.shell
            .runtime
            .freshness
            .as_ref()
            .filter(|s| s.change == FileListChange::Changed)
            .map(|s| s.latest.clone())
    }

    fn start_shared(&mut self, action: Action) {
        let Some(owner) = self.shared_owner() else {
            return;
        };
        let observation = self.shared_observation();
        let shared = &mut self.shell.features.filelist.shared;
        if shared.pending.is_some() || shared.owner.as_ref() != Some(&owner) {
            return;
        }
        if shared.tx.is_none() {
            let Some(runtime) = self.shell.worker_runtime.as_mut() else {
                return;
            };
            let shutdown = runtime.shutdown_token();
            // At most one operation and one copy. Copy must never consume
            // the only slot for a scheduled update.
            let (tx, rx) = mpsc::sync_channel(2);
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
        let scheduled = matches!(action, Action::Update { now: false, .. });
        let updating = matches!(action, Action::Update { .. } | Action::FullUpdate { .. });
        shared.confirm_full = false;
        shared.next = None;
        shared.message.clear();
        let unsaved = shared.unsaved.as_ref().and_then(|(prior, info)| {
            (!updating
                && prior.tab == owner.tab
                && prior.path == owner.path
                && prior.root == owner.root)
                .then(|| info.clone())
        });
        let job = Operation {
            unsaved,
            inspected: shared.info.as_ref().map(|i| i.resolved_root.clone()),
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
        if shared
            .tx
            .as_ref()
            .unwrap()
            .try_send(Job::Work(Box::new(job)))
            .is_err()
        {
            shared.message = "FileList worker unavailable".into();
            return;
        }
        // One in-flight request. Freeze its starting observation even for a
        // manual check on a tab where automatic checks are disabled.
        shared.observed = observation;
        shared.pending = Some(Pending {
            owner,
            cancel,
            reply: rx,
            updating,
            scheduled,
        });
    }

    pub(in crate::app) fn poll_hidden_filelist(&mut self, ctx: &egui::Context) {
        // A save can finish just after minimization, including when checks
        // were previously disabled. Settle it before deciding whether to run.
        self.poll_config_settings_response();
        if self.shell.worker_bus.config_settings.in_progress() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        if !self.shell.runtime.use_filelist {
            return;
        }
        // Let an in-flight load or automatic reload settle without painting
        // widgets or dispatching unrelated dialogs in a hidden window.
        self.poll_index_response();
        self.poll_search_response();
        self.poll_sort_response();
        self.poll_kind_response();
        self.poll_active_entry_filter();
        self.pump_kind_resolution_requests();
        self.poll_filelist_response();
        self.tick_shared_filelist(ctx);
        if self.shell.indexing.in_progress
            || self.shell.indexing.pending_finish.is_some()
            || self.shell.search.in_progress()
            || self.active_entry_filter_pending()
            || self.shell.features.filelist.workflow.in_progress
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub(in crate::app) fn tick_shared_filelist(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let owner = self.shared_owner();
        let observation = self.shared_observation();
        let changed = observation.is_some();
        let closing = ctx.input(|i| i.viewport().close_requested());
        let busy = self.shell.search.in_progress();
        let active = self.shell.tabs.active_tab_index();
        // Failed operations belong to the loaded list in this tab, across
        // switches and reloads. Stop Indexing has separate admission gates.
        let pause = self
            .shell
            .tabs
            .get(active)
            .and_then(|tab| tab.filelist_pause.as_ref())
            .filter(|(path, _)| owner.as_ref().is_some_and(|o| o.path == *path));
        let shared = &mut self.shell.features.filelist.shared;
        if shared.owner != owner {
            if let Some(p) = &shared.pending {
                p.cancel.store(true, Ordering::Release);
            }
            shared.owner = owner.clone();
            shared.confirm_full = false;
            shared.info = None;
            shared.message = pause
                .map(|(_, message)| message.clone())
                .unwrap_or_default();
            shared.last_input = Some(now);
            shared.next = (owner.is_some() && pause.is_none()).then_some(now);
            shared.observed = None;
        }
        let new_edit = observation != shared.observed;
        if closing || new_edit {
            shared.copying = None;
        } else {
            shared.poll_copy(ctx);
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
            if Some(&p.owner) != owner.as_ref() || p.cancel.load(Ordering::Acquire) {
                return;
            }
            if new_edit && reply.as_ref().is_ok_and(|(out, _)| !out.refresh) {
                shared.info = None;
                if let Some((_, message)) = pause {
                    shared.message.clone_from(message);
                    shared.next = None;
                } else {
                    shared.next = Some(now);
                }
                ctx.request_repaint();
                return;
            }
            match reply {
                Err(error)
                    if matches!(
                        error.as_str(),
                        "FileList selection changed" | "FileList removed" | "FileList was removed"
                    ) =>
                {
                    // Selection belongs to the loaded generation. Rechecking
                    // its settings cannot select a newly preferred sibling.
                    if let Some(snapshot) = self.shell.runtime.snapshot_freshness_mut() {
                        snapshot.change = FileListChange::SelectionChanged;
                    }
                    shared.info = None;
                    shared.next = None;
                    ctx.request_repaint();
                    return;
                }
                Err(error) => {
                    // The shared settings may have changed since the last inspection.
                    // Do not offer writes or resume scheduling until explicitly checked.
                    shared.info = None;
                    shared.message = format!(
                        "Automatic update paused — {error}. After fixing the problem, use Check FileList settings to resume."
                    );
                    if let Some(tab) = self.shell.tabs.get_mut(active) {
                        tab.filelist_pause = Some((p.owner.path, shared.message.clone()));
                    }
                    shared.next = None;
                    return;
                }
                Ok((out, mut schedule)) => {
                    // Only unchanged scans write a check marker. Remember a
                    // successful replacement with its tab across reloads.
                    let resume = pause.is_some();
                    if let Some(tab) = self.shell.tabs.get_mut(active) {
                        // While paused, only an explicit inspection can run.
                        if resume {
                            tab.filelist_pause = None;
                        }
                        schedule.apply_scan(
                            &mut tab.last_filelist_scan,
                            &p.owner.path,
                            &out.info,
                            p.updating && out.refresh && out.info.warnings.is_empty(),
                        );
                    }
                    let reload = out.refresh || (changed && out.info.enabled && !out.info.paused);
                    // A lock conflict returns the saved settings without writing.
                    // Keep an unsaved value only for this same, unchanged list.
                    let retain_draft = !out.refresh
                        && out.info.enabled
                        && !out.info.paused
                        && shared.info.as_ref().is_some_and(|previous| {
                            previous.enabled
                                && !previous.paused
                                && previous.hours != shared.interval_draft
                                && previous.resolved_root == out.info.resolved_root
                                && previous.hours == out.info.hours
                                && previous.modified == out.info.modified
                                && previous.digest == out.info.digest
                        });
                    if !retain_draft {
                        shared.interval_draft = out.info.hours;
                    }
                    shared.schedule = schedule;
                    let retry = p.updating && out.info.due();
                    shared.unsaved = out
                        .info
                        .saved_report
                        .is_some()
                        .then(|| (p.owner.clone(), out.info.clone()));
                    shared.info = Some(out.info);
                    shared.message = out.message;
                    shared.next = Some(if retry {
                        now + Duration::from_secs(60)
                    } else {
                        now
                    });
                    if reload {
                        shared.info = None;
                        let notice = std::mem::take(&mut shared.message);
                        if p.scheduled || (changed && !out.refresh) {
                            self.reload_filelist_in_background();
                        } else {
                            self.reload_written_filelist();
                        }
                        if !notice.is_empty() {
                            self.set_notice(notice);
                        }
                        return;
                    }
                }
            }
        }
        if owner.is_none() || closing || busy {
            return;
        }
        if new_edit && shared.next.is_some() {
            shared.next = Some(now);
            shared.info = None;
            shared.message.clear();
            shared.observed = observation;
        }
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
            Some(info) if info.enabled && !info.paused => {
                let delay = info
                    .next_update_at()
                    .and_then(|t| t.duration_since(SystemTime::now()).ok())
                    .unwrap_or(Duration::from_secs(60));
                ctx.request_repaint_after(delay.min(Duration::from_secs(60)));
                return;
            }
            _ => return,
        };
        self.start_shared(action);
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    pub(in crate::app) fn shared_creation_toggle(&mut self, ui: &mut egui::Ui) {
        let selected = self.creation_toggle_selected();
        let filelist = &mut self.shell.features.filelist;
        let Some(pending) = &filelist.workflow.pending_confirmation else {
            return;
        };
        let Some(choice) = filelist
            .shared
            .create
            .as_mut()
            .filter(|c| c.request_id == pending.prepared_request_id)
        else {
            ui.label("Could not verify the FileList auto-update settings.");
            return;
        };
        creation_toggle(ui, choice, pending, selected);
    }

    pub(in crate::app) fn shared_filelist_menu(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        let button = ui.add(action_button("File List..."));
        let menu = action_menu(&button).layout(egui::Layout::top_down(egui::Align::Min));
        menu.show(|ui| {
            ui.set_max_width(340.0);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.set_max_height((ui.ctx().content_rect().height() - 24.).max(100.));
            action = egui::ScrollArea::vertical()
                .show(ui, |ui| self.filelist_menu_contents(ui, button.clicked()))
                .inner;
        });
        if let Some(op) = action {
            self.start_shared(op);
            ui.ctx().request_repaint();
        }
    }

    fn filelist_menu_contents(&mut self, ui: &mut egui::Ui, opened: bool) -> Option<Action> {
        let mut action = None;
        let create = self.create_filelist_label();
        if ui.add(action_button(create)).clicked() {
            self.queue_top_action(create);
            ui.close();
            return None;
        }
        ui.separator();
        ui.strong("Auto-update");
        let Some(owner) = self.shared_owner() else {
            if self
                .shell
                .runtime
                .freshness
                .as_ref()
                .is_some_and(|snapshot| snapshot.change == FileListChange::SelectionChanged)
            {
                ui.label("FileList selection changed. Updates paused.");
                if ui.add(action_button("Refresh Index")).clicked() {
                    self.refresh_changed_filelist();
                    ui.close();
                }
            } else if self.filelist_source_selected() {
                ui.label("Wait for indexing to finish or use Index... → Refresh Index.");
            } else {
                ui.label("Choose auto-update when creating a FileList.");
                ui.label("To manage an existing list, turn on Use FileList and load it.");
            }
            return None;
        };
        let state = &mut self.shell.features.filelist.shared;
        if state.owner.as_ref() != Some(&owner) {
            return None;
        }
        ui.label("All PCs using this FileList share the auto-update setting and interval.");
        ui.label(UPDATE_HELP);
        ui.label(format!("FileList settings for {}", owner.path.display()))
            .on_hover_text(UPDATE_SCOPE);
        if opened {
            state.confirm_full = false;
        }
        let pending = state.pending.is_some();
        if !pending && state.info.is_none() && state.next.is_none() && !state.message.is_empty() {
            ui.label("Next update: Paused");
        }
        if let Some(info) = &state.info {
            if info.enabled {
                let schedule = &state.schedule;
                ui.label(format!(
                    "Last checked: {}",
                    schedule
                        .checked
                        .as_deref()
                        .unwrap_or(if info.check_error.is_none() {
                            "No record"
                        } else {
                            "Unavailable"
                        })
                ));
                if let Some(saved) = &schedule.saved {
                    ui.label(format!("Last saved: {saved}"));
                }
                let next = if info.paused || (!pending && state.next.is_none()) {
                    "Paused"
                } else if state.pending.as_ref().is_some_and(|p| p.updating) {
                    "Updating..."
                } else if info.due() {
                    "Due"
                } else {
                    schedule.next.as_deref().unwrap_or("Unavailable")
                };
                ui.label(format!("Next update: {next}"));
            } else if !info.paused {
                ui.label("Next update: Off");
            }
            ui.add_enabled_ui(!pending, |ui| {
                if info.enabled && !info.paused {
                    if interval_editor(ui, &mut state.interval_draft, info.hours) {
                        action = Some(Action::SetInterval {
                            hours: state.interval_draft,
                            expected: info.clone(),
                        });
                    }
                } else if !info.paused {
                    ui.label(format!("Interval: {} h", info.hours))
                        .on_hover_text(UPDATE_SCOPE);
                }
                if !info.enabled && info.stale_cache() {
                    ui.label("Auto-update is off.");
                } else if !info.enabled && info.paused {
                    ui.label("Fix the FileList settings before enabling updates.");
                } else if !info.enabled && info.reviewed.is_none() {
                    if ui
                        .add(action_button("Review FileList before enabling updates"))
                        .clicked()
                    {
                        action = Some(Action::Review);
                    }
                } else {
                    let mut enabled = info.enabled;
                    let toggle = aligned_checkbox(ui, &mut enabled, "Enable auto-update");
                    // Let pointer movement dismiss keyboard help without moving focus.
                    let keyboard_help = toggle.enabled()
                        && toggle.has_focus()
                        && (toggle.gained_focus() || toggle.is_tooltip_open())
                        && !ui.input(|i| {
                            i.events
                                .iter()
                                .any(|e| matches!(e, egui::Event::PointerMoved(_)))
                        });
                    let tooltip = if keyboard_help {
                        egui::Tooltip::for_widget(&toggle)
                    } else {
                        egui::Tooltip::for_enabled(&toggle)
                    };
                    tooltip.show(|ui| ui.label(UPDATE_SCOPE));
                    if toggle.changed() {
                        action = Some(if info.enabled {
                            Action::Disable { expected: info.clone() }
                        } else {
                            Action::Enable {
                                reviewed: info.reviewed,
                            }
                        });
                    }
                }
                if info.paused {
                    if let Some(reason) = info.check_error {
                        ui.label(reason);
                    }
                    ui.label("Select the icon beside Source for details.");
                    if info.stale_cache() {
                        ui.label("FileList.cache may be out of date. Restore FileList.txt to keep its edits, then choose Refresh Index.");
                        let label = if info.enabled {
                            "Use cached FileList and resume"
                        } else {
                            "Use cached FileList"
                        };
                        if info.check_error.is_none() && info.reviewed.is_some()
                            && ui.add(action_button(label)).clicked() {
                            action = Some(Action::AcceptCache { reviewed: info.reviewed });
                        }
                    } else if info.enabled
                        && info.check_error.is_none()
                        && info.reviewed.is_some()
                        && ui.add(action_button("Accept edits and resume")).clicked()
                    {
                        action = Some(Action::Enable {
                            reviewed: info.reviewed,
                        });
                    }
                }
                let ready = !info.paused && (info.enabled || info.reviewed.is_some());
                if ready && !info.enabled && !pending {
                    ui.label("Choose Update Now to replace this list with a folder scan. Auto-update stays off.");
                }
                let update = ui.horizontal_wrapped(|ui| {
                    let partial = ui.add_enabled(!info.paused, action_button("Update Now"));
                    if ui.add_enabled(ready, action_button("Full update..."))
                        .on_hover_text("Omit old rows that cannot be verified during this scan.").clicked() {
                        state.confirm_full = true;
                    }
                    partial
                }).inner;
                if !update.enabled() {
                    let reason = if pending {
                        FILELIST_BUSY
                    } else {
                        "Resolve the issue shown beside Source first."
                    };
                    update.on_disabled_hover_text(reason);
                } else if !ready {
                    // Checking the original never queues a write. A second click
                    // supplies the reviewed snapshot for the worker to revalidate.
                    if update.on_hover_text("Check this FileList first. Choose Update Now again to scan the folder once.").clicked() {
                        action = Some(Action::Review);
                    }
                } else if update.on_hover_text(UPDATE_HELP).clicked() {
                    action = Some(Action::Update {
                        now: true,
                        expected: info.clone(),
                    });
                }
                if state.confirm_full && ready {
                    ui.label("Full update removes unverified entries from this FileList, including paths you cannot access. Other users of this list will see the change. Files on disk are untouched.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(action_button("Cancel")).clicked() {
                            state.confirm_full = false;
                        }
                        if ui.add(action_button("Confirm full update")).clicked() {
                            action = Some(Action::FullUpdate { expected: info.clone() });
                        }
                    });
                }
            });
        }
        if pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    state
                        .activity()
                        .unwrap_or("Waiting for the previous FileList operation to stop..."),
                );
            });
        } else if (opened && state.info.is_none() && state.next.is_some())
            || ui.add(action_button("Check FileList settings")).clicked()
        {
            action = Some(Action::Inspect);
        }
        if !state.message.is_empty() {
            ui.label(&state.message);
        }
        if let Some(info) = &state.info {
            if !info.warnings.is_empty() {
                ui.label(format!(
                    "{} scan warnings · {}",
                    info.warnings.len(),
                    info.warnings.summary(info.full_scan)
                ));
                let copy = ui
                    .collapsing("View details", |ui| super::issues::scan_details(ui, info))
                    .body_returned
                    .unwrap_or(false);
                if copy {
                    state.copy_details(ui.ctx());
                }
            } else if info.partial && info.checked < info.modified {
                ui.label("Partial scan on another PC. A full check is due.");
            }
        }
        if action.is_some()
            && !matches!(
                action,
                Some(Action::Inspect | Action::Review | Action::AcceptCache { .. })
            )
        {
            ui.close();
        }
        action
    }

    pub(in crate::app) fn shared_settings_problem(&mut self, ui: &mut egui::Ui) -> bool {
        let state = &self.shell.features.filelist.shared;
        let (Some(owner), Some(info)) = (state.owner.as_ref(), state.info.as_ref()) else {
            return false;
        };
        let changed = self
            .shell
            .runtime
            .freshness
            .as_ref()
            .is_some_and(|s| s.change == FileListChange::Changed);
        let paused = info.paused;
        let id = egui::Id::new(("filelist-settings-issues", owner.tab, owner.generation));
        match super::issues::show(ui, id, &owner.path, info, changed) {
            Some(super::issues::Choice::Copy) => {
                self.shell.features.filelist.shared.copy_details(ui.ctx())
            }
            Some(super::issues::Choice::Recheck) => self.start_shared(Action::Inspect),
            Some(super::issues::Choice::Refresh) => self.refresh_changed_filelist(),
            None => (),
        }
        paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{test_root, test_settings_scope};
    use std::{fs, time::SystemTime};

    fn pending_creation(name: Option<&str>) -> crate::app::PendingFileListConfirmation {
        crate::app::PendingFileListConfirmation {
            tab_id: 1,
            root: PathBuf::new(),
            prepared_request_id: 1,
            existing_path: name.map(PathBuf::from),
            ancestor_confirmation_needed: false,
        }
    }

    #[test]
    fn tc_238_overwrite_explains_the_shared_setting_before_and_after_toggling() {
        use super::super::issues::tests::text_rect;
        let ctx = egui::Context::default();
        for (initial, unchanged, changed) in [
            (true, "stays on", "Saving turns off"),
            (false, "stays off", "Saving turns on"),
        ] {
            let mut choice = CreationUpdate {
                request_id: 1,
                initial,
                enabled: initial,
            };
            for expected in [unchanged, changed] {
                for name in ["FileList.txt", "FileList.cache"] {
                    let pending = pending_creation(Some(name));
                    let output = ctx.run_ui(Default::default(), |ui| {
                        creation_toggle(ui, &mut choice, &pending, false);
                    });
                    assert!(text_rect(&output.shapes, expected).is_some());
                    assert!(text_rect(&output.shapes, "for all PCs using this list").is_some());
                    assert!(text_rect(&output.shapes, "It defaults to").is_none());
                }
                choice.enabled = !choice.enabled;
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn tc_241_unsaved_warnings_survive_only_the_updated_list_reload() {
        use std::os::unix::fs::PermissionsExt;
        let scope = test_settings_scope("volatile-warnings");
        let root = test_root("volatile-warnings");
        let private = root.join("restricted");
        fs::create_dir_all(&private).unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "restricted\nrestricted/old\n").unwrap();
        fs::write(root.join("new"), []).unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let run = |action| auto::run(&list, profile, action, &|| false).unwrap().info;
        run(Action::Enable {
            reviewed: run(Action::Review).reviewed,
        });
        let receipt =
            auto::receipt_path(profile, &root.canonicalize().unwrap()).with_extension("partial");
        fs::create_dir_all(receipt).unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(15);
        let settle = |app: &mut FlistWalkerApp| loop {
            assert!(
                Instant::now() < deadline,
                "{}",
                app.shell.features.filelist.shared.message
            );
            app.poll_index_response();
            app.poll_search_response();
            app.tick_shared_filelist(&ctx);
            let state = &app.shell.features.filelist.shared;
            if state.owner.is_some() && state.pending.is_none() && !app.shell.indexing.in_progress {
                break;
            }
            std::thread::yield_now();
        };
        settle(&mut app);
        app.start_shared(Action::Inspect);
        settle(&mut app);
        let before = app.shared_owner().unwrap();
        let expected = app.shell.features.filelist.shared.info.clone().unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        let inaccessible = fs::read_dir(&private).is_err();
        app.start_shared(Action::Update {
            now: true,
            expected,
        });
        settle(&mut app);
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        assert_ne!(before.generation, app.shared_owner().unwrap().generation);
        assert!(fs::read_to_string(&list)
            .unwrap()
            .lines()
            .any(|p| p == "new"));
        if inaccessible {
            assert!(run(Action::Inspect).due());
            app.start_shared(Action::Inspect);
            settle(&mut app);
            let info = app.shell.features.filelist.shared.info.clone().unwrap();
            assert_eq!(info.warnings.len(), 1);
            assert!(!info.due());
            assert!(
                info.next_update_at().unwrap()
                    >= info.partial_at.unwrap() + Duration::from_secs(3600)
            );
            app.start_shared(Action::Update {
                now: true,
                expected: info,
            });
            settle(&mut app);
            app.start_shared(Action::Inspect);
            settle(&mut app);
            let after = app.shell.features.filelist.shared.info.as_ref().unwrap();
            assert!(after.warnings.is_empty() && !after.partial);
        }
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_bad_check_record_shows_pause_and_allows_disabling_updates() {
        use super::super::issues::tests::{click, text_rect};
        let scope = test_settings_scope("bad-check-record");
        let root = test_root("bad-check-record");
        fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "file\n").unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let run = |action| auto::run(&list, profile, action, &|| false).unwrap().info;
        run(Action::Enable {
            reviewed: run(Action::Review).reviewed,
        });
        let marker = root.join(".filelist-auto.checked");
        fs::write(&marker, "bad").unwrap();
        let before = fs::read(&list).unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        app.filelist_auto_check_enabled = true;
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let settle = |app: &mut FlistWalkerApp| loop {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            app.poll_search_response();
            app.tick_shared_filelist(&ctx);
            let state = &app.shell.features.filelist.shared;
            // Saving the header starts a reload in the same tick that clears
            // pending. The previous owner remains visible until the next tick.
            if state.pending.is_none() && state.owner.is_some() && state.owner == app.shared_owner()
            {
                break;
            }
            std::thread::yield_now();
        };
        settle(&mut app);
        app.start_shared(Action::Inspect);
        settle(&mut app);
        let menu = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    if let Some(action) = app.filelist_menu_contents(ui, true) {
                        app.start_shared(action);
                    }
                },
            )
            .shapes
        };
        let paused = menu(&mut app, vec![]);
        assert!(text_rect(&paused, "Next update: Paused").is_some());
        assert!(text_rect(&paused, "Last checked: Unavailable").is_some());
        assert!(text_rect(&paused, ".filelist-auto.checked").is_some());
        let toggle = text_rect(&paused, "Enable auto-update").unwrap();
        let generation = app.shared_owner().unwrap().generation;
        menu(&mut app, click(toggle.center()));
        settle(&mut app);
        assert_ne!(app.shared_owner().unwrap().generation, generation);
        app.start_shared(Action::Inspect);
        settle(&mut app);
        let off = menu(&mut app, vec![]);
        assert!(text_rect(&off, "Next update: Off").is_some());
        assert!(!run(Action::Inspect).enabled);
        let saved = fs::read_to_string(&list).unwrap();
        assert!(saved.starts_with("#@FlistWalker AutoUpdate=false\n"));
        assert!(saved.ends_with("file\n"));
        assert_ne!(saved.as_bytes(), before);
        assert_eq!(fs::read(&marker).unwrap(), b"bad");
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_interval_draft_survives_lock_contention_until_retry() {
        let scope = test_settings_scope("interval-retry");
        let root = test_root("interval-retry");
        fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "file\n").unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let run = |action| auto::run(&list, profile, action, &|| false).unwrap().info;
        run(Action::Enable {
            reviewed: run(Action::Review).reviewed,
        });
        let before = fs::read(&list).unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        app.filelist_auto_check_enabled = false;
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let settle = |app: &mut FlistWalkerApp| loop {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            app.poll_search_response();
            app.tick_shared_filelist(&ctx);
            let state = &app.shell.features.filelist.shared;
            if state.owner.is_some() && state.pending.is_none() {
                break;
            }
            std::thread::yield_now();
        };
        settle(&mut app);
        app.start_shared(Action::Inspect);
        settle(&mut app);
        let apply = |app: &mut FlistWalkerApp| {
            let state = &app.shell.features.filelist.shared;
            app.start_shared(Action::SetInterval {
                hours: state.interval_draft,
                expected: state.info.clone().unwrap(),
            });
            settle(app);
        };
        let lock = root.join(".filelist-auto.lock");
        fs::write(&lock, b"held").unwrap();
        app.shell.features.filelist.shared.interval_draft = 37;
        apply(&mut app);
        let state = &app.shell.features.filelist.shared;
        assert!(state.message.contains("lock"), "{}", state.message);
        assert_eq!(fs::read(&list).unwrap(), before);
        assert_eq!(state.info.as_ref().unwrap().hours, 1);
        assert_eq!(state.interval_draft, 37);
        fs::remove_file(lock).unwrap();
        apply(&mut app);
        assert_eq!(run(Action::Inspect).hours, 37);
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_failed_child_scan_pauses_until_explicit_check_then_resumes() {
        use super::super::issues::tests::{click, text_rect};
        let scope = test_settings_scope("paused-shared");
        let root = test_root("paused-shared");
        let child = root.join("private");
        fs::create_dir_all(&child).unwrap();
        let list = root.join("FileList.txt");
        // Nested lists are allowed. Exercise a non-recoverable scan error:
        // an unrepresentable row on Unix, or the deletion guard on Windows.
        #[cfg(unix)]
        let failure = "private/";
        #[cfg(unix)]
        {
            fs::write(&list, "private\n").unwrap();
            fs::write(child.join("invalid\nname"), []).unwrap();
        }
        #[cfg(not(unix))]
        let failure = "Large deletion detected";
        #[cfg(not(unix))]
        fs::write(
            &list,
            (0..100)
                .map(|i| format!("private/{i}\n"))
                .collect::<String>(),
        )
        .unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let run = |action| auto::run(&list, profile, action, &|| false).unwrap().info;
        let reviewed = run(Action::Review).reviewed;
        run(Action::Enable { reviewed });
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(90000))
            .unwrap();
        let before = fs::read(&list).unwrap();
        let mut app = scope.app(root.clone(), 30, "new".into());
        app.filelist_auto_check_enabled = true;
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let tick = |app: &mut FlistWalkerApp| {
            assert!(
                Instant::now() < deadline,
                "{}",
                app.shell.features.filelist.shared.message
            );
            app.poll_index_response();
            app.poll_search_response();
            app.shell.features.filelist.shared.last_input =
                Some(Instant::now() - Duration::from_secs(5));
            let _ = ctx.run_ui(egui::RawInput::default(), |_| {
                app.tick_shared_filelist(&ctx)
            });
            std::thread::yield_now();
        };
        while app.shell.features.filelist.shared.message.is_empty() {
            tick(&mut app);
        }
        assert_eq!(fs::read(&list).unwrap(), before);
        let original = app.shared_owner().unwrap();
        #[cfg(unix)]
        fs::remove_file(child.join("invalid\nname")).unwrap();
        #[cfg(not(unix))]
        for i in 0..100 {
            fs::write(child.join(i.to_string()), []).unwrap();
        }
        fs::write(child.join("new"), []).unwrap();
        app.create_new_tab();
        tick(&mut app);
        assert!(!app.shell.features.filelist.shared.message.contains(failure));
        app.switch_to_tab_index(0);
        tick(&mut app);
        assert_eq!(app.current_tab_id(), Some(original.tab));
        for _ in 0..4 {
            tick(&mut app);
            assert!(app.shell.features.filelist.shared.pending.is_none());
        }
        // Refresh Index resumes a user stop but does not clear a scan failure.
        app.stop_current_indexing();
        tick(&mut app);
        assert!(app.shared_owner().is_none());
        app.restart_current_index();
        while app.shared_owner().is_none() || app.shell.search.in_progress() {
            tick(&mut app);
        }
        let reloaded = app.shared_owner().unwrap();
        assert_ne!(reloaded.generation, original.generation);
        tick(&mut app);
        assert!(app.shell.features.filelist.shared.pending.is_none());
        assert_eq!(fs::read(&list).unwrap(), before);
        let menu = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    if let Some(action) = app.filelist_menu_contents(ui, true) {
                        app.start_shared(action);
                    }
                },
            )
            .shapes
        };
        let paused = menu(&mut app, vec![]);
        assert!(text_rect(&paused, "Next update: Paused").is_some());
        assert!(
            text_rect(&paused, failure).is_some(),
            "{}",
            app.shell.features.filelist.shared.message
        );
        assert!(text_rect(&paused, "Check FileList settings to resume").is_some());
        let button = text_rect(&paused, "Check FileList settings")
            .unwrap()
            .center();
        menu(&mut app, click(button));
        assert!(app.shell.features.filelist.shared.pending.is_some());
        while app
            .shared_owner()
            .is_none_or(|o| o.generation == reloaded.generation)
            || app.shell.search.in_progress()
        {
            tick(&mut app);
        }
        assert_eq!(app.current_tab_id(), Some(original.tab));
        assert!(app
            .shell
            .runtime
            .results
            .iter()
            .any(|r| r.0 == child.join("new")));
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_gui_idle_refresh_and_stop_respect_the_loaded_generation() {
        check_idle_refresh_and_stop(false);
    }

    #[test]
    fn tc_238_cache_only_menu_and_idle_refresh_work_without_text() {
        check_idle_refresh_and_stop(true);
    }

    fn standalone_list(root: &Path) -> PathBuf {
        use crate::indexer::{plan_filelist_write, FileListWriteOptions};
        plan_filelist_write(
            root,
            &[root.join("one")],
            FileListWriteOptions {
                allow_root_overwrite: false,
                propagate_to_ancestors: false,
            },
        )
        .unwrap()
        .write_standalone(&|| false)
        .unwrap();
        root.join("FileList.cache")
    }

    fn settle_shared(app: &mut FlistWalkerApp, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            app.poll_index_response();
            app.poll_search_response();
            app.tick_shared_filelist(ctx);
            let state = &app.shell.features.filelist.shared;
            if state.pending.is_none()
                && !app.shell.indexing.in_progress
                && app.shell.indexing.pending_finish.is_none()
                && state.owner == app.shared_owner()
            {
                break;
            }
            assert!(Instant::now() < deadline, "{}", state.message);
            std::thread::yield_now();
        }
    }

    #[test]
    fn tc_238_higher_priority_text_stops_cache_updates_until_refresh() {
        use super::super::issues::tests::text_rect;
        for monitor in [true, false] {
            let scope = test_settings_scope("promote-text");
            let root = test_root("promote-text");
            fs::create_dir_all(&root).unwrap();
            let cache = standalone_list(&root);
            let settings = scope.saved_roots_path();
            let run = |action| {
                auto::run(&cache, settings.parent().unwrap(), action, &|| false)
                    .unwrap()
                    .info
            };
            run(Action::Enable {
                reviewed: run(Action::Review).reviewed,
            });
            let original = fs::read(&cache).unwrap();
            let mut app = scope.app(root.clone(), 30, String::new());
            app.filelist_auto_check_enabled = monitor;
            let ctx = egui::Context::default();
            settle_shared(&mut app, &ctx);
            app.start_shared(Action::Inspect);
            settle_shared(&mut app, &ctx);
            let expected = app.shell.features.filelist.shared.info.clone().unwrap();
            assert!(expected.enabled && !expected.paused);
            let text = root.join("FileList.txt");
            fs::write(&text, "two\n").unwrap();
            if monitor {
                app.shell
                    .runtime
                    .snapshot_freshness_mut()
                    .unwrap()
                    .last_checked_at = Instant::now() - Duration::from_secs(6);
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    let _ = ctx.run_ui(
                        egui::RawInput {
                            focused: true,
                            ..Default::default()
                        },
                        |_| {
                            app.tick_freshness(&ctx);
                            app.tick_shared_filelist(&ctx);
                        },
                    );
                    if !app.freshness_monitor.in_progress() {
                        break;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
            } else {
                app.start_shared(Action::Disable { expected });
                settle_shared(&mut app, &ctx);
            }
            let output = ctx.run_ui(Default::default(), |ui| {
                assert!(app.filelist_menu_contents(ui, true).is_none());
            });
            assert!(
                text_rect(&output.shapes, "FileList selection changed").is_some(),
                "monitor={monitor}"
            );
            assert!(
                text_rect(&output.shapes, "Refresh Index").is_some(),
                "monitor={monitor}"
            );
            assert!(text_rect(&output.shapes, "Enable auto-update").is_none());
            assert!(app.shell.features.filelist.shared.next.is_none());
            assert_eq!(fs::read(&cache).unwrap(), original);
            assert_eq!(fs::read_to_string(&text).unwrap(), "two\n");
            assert!(app
                .source_text()
                .starts_with("Source: FileList.cache · Loaded"));
            app.refresh_changed_filelist();
            settle_shared(&mut app, &ctx);
            assert_eq!(app.shared_owner().unwrap().path, text);
            assert!(app
                .shell
                .runtime
                .entries
                .iter()
                .any(|entry| entry.path.ends_with("two")));
            drop(app);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn tc_238_stale_cache_warns_before_resuming_or_updating_once() {
        use super::super::issues::tests::{click, text_rect};
        for enabled in [false, true] {
            let scope = test_settings_scope("stale-cache");
            let root = test_root("stale-cache");
            fs::create_dir_all(&root).unwrap();
            let cache = standalone_list(&root);
            let settings = scope.saved_roots_path();
            let run = |path: &Path, action| {
                auto::run(path, settings.parent().unwrap(), action, &|| false)
                    .unwrap()
                    .info
            };
            if enabled {
                run(
                    &cache,
                    Action::Enable {
                        reviewed: run(&cache, Action::Review).reviewed,
                    },
                );
            }
            let original = fs::read(&cache).unwrap();
            let text = root.join("FileList.txt");
            fs::write(&text, "other\n").unwrap();
            run(&text, Action::Inspect);
            fs::remove_file(&text).unwrap();
            let mut app = scope.app(root.clone(), 30, String::new());
            let ctx = egui::Context::default();
            settle_shared(&mut app, &ctx);
            app.start_shared(Action::Inspect);
            settle_shared(&mut app, &ctx);
            let menu = |app: &mut FlistWalkerApp, events| {
                ctx.run_ui(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        if let Some(action) = app.filelist_menu_contents(ui, true) {
                            app.start_shared(action);
                        }
                    },
                )
                .shapes
            };
            let paused = menu(&mut app, vec![]);
            assert!(text_rect(&paused, "Restore FileList.txt").is_some());
            assert_eq!(fs::read(&cache).unwrap(), original);
            let label = if enabled {
                "Use cached FileList and resume"
            } else {
                "Use cached FileList"
            };
            let button = text_rect(&paused, label).unwrap().center();
            menu(&mut app, click(button));
            settle_shared(&mut app, &ctx);
            if app.shell.features.filelist.shared.info.is_none() {
                app.start_shared(Action::Inspect);
                settle_shared(&mut app, &ctx);
            }
            let info = app.shell.features.filelist.shared.info.as_ref().unwrap();
            assert_eq!(info.enabled, enabled);
            assert!(!info.paused);
            assert!(enabled || info.reviewed.is_some());
            assert!(!text.exists());
            drop(app);
            fs::remove_dir_all(root).unwrap();
        }
    }

    fn check_idle_refresh_and_stop(cache_only: bool) {
        use super::super::issues::tests::text_rect;
        let scope = test_settings_scope("shared-worker-settings");
        let root = test_root("shared-worker");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("one"), []).unwrap();
        let list = if cache_only {
            standalone_list(&root)
        } else {
            fs::write(root.join("FileList.txt"), "one\n").unwrap();
            root.join("FileList.txt")
        };
        fs::write(root.join("two"), []).unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let inspection = if cache_only {
            Action::Review
        } else {
            Action::Inspect
        };
        let reviewed = auto::run(&list, profile, inspection, &|| false)
            .unwrap()
            .info
            .reviewed;
        auto::run(&list, profile, Action::Enable { reviewed }, &|| false).unwrap();
        fs::File::options()
            .write(true)
            .open(&list)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(90000))
            .unwrap();
        let mut app = scope.app(root.clone(), 50, "two".into());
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
        app.filelist_auto_check_enabled = false;
        frame(&mut app, false);
        assert!(app.shell.features.filelist.shared.pending.is_some());
        let hidden = |app: &mut FlistWalkerApp| {
            app.shell.features.filelist.shared.last_input =
                Some(Instant::now() - Duration::from_secs(5));
            let mut input = egui::RawInput {
                focused: false,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(true);
            let _ = ctx.run_ui(input, |_| {
                eframe::App::logic(app, &ctx, &mut eframe::Frame::_new_kittest());
            });
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        };
        let mut saw_reload = false;
        while app
            .shared_owner()
            .is_none_or(|o| o.generation == before.generation)
            || app.shell.features.filelist.shared.info.is_none()
            || app.shell.search.in_progress()
        {
            hidden(&mut app);
            if app.shell.indexing.pending_request_id.is_some() {
                saw_reload = true;
                let status = app.status_line_text();
                assert!(
                    status.contains("Reloading FileList in background"),
                    "{status}"
                );
                assert!(!status.contains("Indexing..."), "{status}");
            }
        }
        assert!(saw_reload);
        assert_eq!(app.shell.runtime.query_state.query, "two");
        assert_eq!(app.shell.runtime.results.len(), 1);
        assert_eq!(app.shell.runtime.results[0].0, root.join("two"));
        if cache_only {
            assert!(!root.join("FileList.txt").exists());
        } else {
            assert!(fs::read_to_string(&list)
                .unwrap()
                .lines()
                .any(|s| s == "two"));
        }
        assert_eq!(app.shared_owner().unwrap().path, list);
        let menu = ctx.run_ui(Default::default(), |ui| {
            assert!(app.filelist_menu_contents(ui, true).is_none());
        });
        for caption in [
            "Enable auto-update",
            "Interval (hours)",
            "Update Now",
            "Full update...",
        ] {
            assert!(text_rect(&menu.shapes, caption).is_some(), "{caption}");
        }
        let state = &app.shell.features.filelist.shared;
        let info = state.info.as_ref().unwrap();
        assert!(info.checked.is_none());
        assert_eq!(
            state.schedule.checked,
            info.modified
                .and_then(crate::ui_model::format_local_timestamp)
        );
        assert!(state.schedule.saved.is_none());
        assert!(state.schedule.next.is_some());
        let stamp = info.modified.unwrap();
        app.start_shared(Action::Update {
            now: true,
            expected: info.clone(),
        });
        while app.shell.features.filelist.shared.pending.is_some() {
            hidden(&mut app);
        }
        let state = &app.shell.features.filelist.shared;
        let info = state.info.as_ref().unwrap();
        assert_eq!(info.modified, Some(stamp));
        assert!(info.checked.is_some());
        assert_eq!(
            state.schedule.checked,
            info.checked
                .and_then(crate::ui_model::format_local_timestamp)
        );
        assert_eq!(
            state.schedule.next,
            info.next_update_at()
                .and_then(crate::ui_model::format_local_timestamp)
        );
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

    #[test]
    fn tc_239_active_tab_observes_repeated_header_edits_and_fix() {
        let scope = test_settings_scope("shared-live-policy");
        let root = test_root("shared-live-list");
        fs::create_dir(&root).unwrap();
        let list = root.join("FileList.txt");
        fs::write(&list, "資料.txt\n").unwrap();
        fs::write(root.join("資料.txt"), []).unwrap();
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let reviewed = auto::run(&list, profile, Action::Review, &|| false)
            .unwrap()
            .info
            .reviewed;
        auto::run(&list, profile, Action::Enable { reviewed }, &|| false).unwrap();
        let good = fs::read_to_string(&list).unwrap();
        let mut app = scope.app(root.clone(), 50, String::new());
        app.filelist_auto_check_enabled = true;
        let ctx = egui::Context::default();
        let until = |app: &mut FlistWalkerApp, predicate: fn(&Info) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                app.poll_index_response();
                app.poll_search_response();
                app.shell.features.filelist.shared.last_input =
                    Some(Instant::now() - Duration::from_secs(4));
                let _ = ctx.run_ui(
                    egui::RawInput {
                        focused: true,
                        ..Default::default()
                    },
                    |_| {
                        app.tick_freshness(&ctx);
                        app.tick_shared_filelist(&ctx);
                    },
                );
                let shared = &app.shell.features.filelist.shared;
                if app.shared_owner().is_some()
                    && shared.pending.is_none()
                    && shared.info.as_ref().is_some_and(predicate)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{:?} {:?} {}",
                    app.shared_owner(),
                    shared.info,
                    shared.message
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        until(&mut app, |i| i.enabled && !i.paused);
        let generation = app.shared_owner().unwrap().generation;
        let edit = |app: &mut FlistWalkerApp, text: String| {
            crate::fs_atomic::write_bytes_atomic(&list, text.as_bytes()).unwrap();
            app.shell
                .runtime
                .snapshot_freshness_mut()
                .unwrap()
                .last_checked_at = Instant::now() - Duration::from_secs(6);
        };
        edit(
            &mut app,
            good.replace("AutoUpdate=true", "AutoUpdate=false"),
        );
        until(&mut app, |i| !i.enabled && i.problems.is_empty());
        edit(
            &mut app,
            good.replace("UpdateInterval=1h", "UpdateInterval=0h"),
        );
        until(&mut app, |i| i.paused && i.problems[0].line == Some(2));
        // Return to a tab with a latched change notice. Manual inspection must
        // still work when no automatic checks are scheduled.
        app.filelist_auto_check_enabled = false;
        app.create_new_tab();
        let _ = ctx.run_ui(Default::default(), |_| app.tick_shared_filelist(&ctx));
        app.switch_to_tab_index(0);
        let _ = ctx.run_ui(Default::default(), |_| app.tick_shared_filelist(&ctx));
        assert_eq!(
            app.shell.runtime.freshness.as_ref().unwrap().change,
            FileListChange::Changed
        );
        assert!(app.shell.features.filelist.shared.info.is_none());
        app.start_shared(Action::Inspect);
        assert!(app.shell.features.filelist.shared.pending.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.shell.features.filelist.shared.pending.is_some() {
            let _ = ctx.run_ui(Default::default(), |_| app.tick_shared_filelist(&ctx));
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(app
            .shell
            .features
            .filelist
            .shared
            .info
            .as_ref()
            .is_some_and(|i| i.paused && i.problems[0].line == Some(2)));
        app.filelist_auto_check_enabled = true;
        edit(&mut app, good.replace("資料.txt", "編集.txt"));
        until(&mut app, |i| {
            i.enabled && i.paused && i.problems[0].line.is_none()
        });
        assert_eq!(app.shared_owner().unwrap().generation, generation);
        edit(
            &mut app,
            good.replace("UpdateInterval=1h", "UpdateInterval = 6H"),
        );
        until(&mut app, |i| {
            i.enabled && i.hours == 6 && i.problems.is_empty()
        });
        assert_ne!(app.shared_owner().unwrap().generation, generation);
        assert!(fs::read_to_string(&list)
            .unwrap()
            .contains("UpdateInterval = 6H"));
        // Exercise the actual menu and its asynchronous save after the edit.
        use super::super::issues::tests::{click, text_rect};
        let menu = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| app.shared_filelist_menu(ui),
            )
            .shapes
        };
        assert_eq!(app.shell.features.filelist.shared.interval_draft, 6);
        let button = text_rect(&menu(&mut app, vec![]), "File List...")
            .unwrap()
            .center();
        menu(&mut app, vec![egui::Event::PointerMoved(button)]);
        menu(&mut app, click(button));
        menu(&mut app, vec![]);
        let shown = menu(&mut app, vec![]);
        let value = shown
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "6" => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .unwrap();
        menu(&mut app, vec![egui::Event::PointerMoved(value)]);
        menu(&mut app, click(value));
        menu(&mut app, vec![egui::Event::Text("8".into())]);
        menu(
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert_eq!(app.shell.features.filelist.shared.interval_draft, 8);
        let apply = text_rect(&menu(&mut app, vec![]), "Apply")
            .unwrap()
            .center();
        menu(&mut app, vec![egui::Event::PointerMoved(apply)]);
        menu(&mut app, click(apply));
        assert!(app.shell.features.filelist.shared.pending.is_some());
        until(&mut app, |i| i.hours == 8 && !i.paused && i.enabled);
        let written = fs::read_to_string(&list).unwrap();
        assert!(written.contains("UpdateInterval=8h") && written.ends_with("資料.txt\n"));
        assert_eq!(
            auto::run(&list, &profile.join("peer"), Action::Inspect, &|| false)
                .unwrap()
                .info
                .hours,
            8
        );
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_update_now_reviews_before_replacing_an_inactive_list() {
        use super::super::issues::tests::{click, text_rect};
        let scope = test_settings_scope("review-once");
        let root = test_root("review-once");
        fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        let original = "# curated comment\n".repeat(256) + "original.txt\n";
        fs::write(&list, &original).unwrap();
        fs::write(root.join("original.txt"), []).unwrap();
        fs::write(root.join("new.txt"), []).unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        let frame = |app: &mut FlistWalkerApp, events| {
            assert!(
                Instant::now() < deadline,
                "{}",
                app.shell.features.filelist.shared.message
            );
            app.poll_index_response();
            app.poll_search_response();
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    app.tick_shared_filelist(&ctx);
                    app.shared_filelist_menu(ui);
                },
            )
            .shapes
        };
        while app.shared_owner().is_none() {
            frame(&mut app, vec![]);
        }
        let press = |app: &mut FlistWalkerApp, label: &str| {
            let pos = loop {
                let shapes = frame(app, vec![]);
                let Some(rect) = shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect())
                    }
                    _ => None,
                }) else {
                    continue;
                };
                break rect.center();
            };
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            frame(app, click(pos));
        };
        press(&mut app, "File List...");
        while app.shell.features.filelist.shared.info.is_none() {
            frame(&mut app, vec![]);
        }
        assert!(app
            .shell
            .features
            .filelist
            .shared
            .info
            .as_ref()
            .unwrap()
            .reviewed
            .is_none());
        press(&mut app, "Update Now");
        assert!(app
            .shell
            .features
            .filelist
            .shared
            .pending
            .as_ref()
            .is_some_and(|p| !p.updating));
        while app.shell.features.filelist.shared.pending.is_some() {
            frame(&mut app, vec![]);
        }
        let reviewed = frame(&mut app, vec![]);
        assert!(text_rect(&reviewed, "Auto-update stays off").is_some());
        assert_eq!(fs::read_to_string(&list).unwrap(), original);
        press(&mut app, "Update Now");
        assert!(app
            .shell
            .features
            .filelist
            .shared
            .pending
            .as_ref()
            .is_some_and(|p| p.updating && !p.scheduled));
        while app.shell.features.filelist.shared.pending.is_some() {
            frame(&mut app, vec![]);
        }
        let written = fs::read_to_string(&list).unwrap();
        assert!(written.lines().any(|s| s == "new.txt"), "{written}");
        let settings = scope.saved_roots_path();
        assert!(
            !auto::run(&list, settings.parent().unwrap(), Action::Inspect, &|| {
                false
            })
            .unwrap()
            .info
            .enabled
        );
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_review_then_enable_in_place_keeps_the_existing_body() {
        use super::super::issues::tests::{click, text_rect};
        let scope = test_settings_scope("review-enable");
        let root = test_root("review-enable");
        fs::create_dir_all(&root).unwrap();
        let list = root.join("FileList.txt");
        let body = "# curated comment\r\n".repeat(256) + "original.txt\r\n";
        fs::write(&list, &body).unwrap();
        fs::write(root.join("unlisted.txt"), []).unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.shared_owner().is_none() {
            app.poll_index_response();
            app.poll_search_response();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        app.filelist_auto_check_enabled = true;
        let mut frame = |events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    app.tick_shared_filelist(&ctx);
                    app.shared_filelist_menu(ui);
                },
            )
            .shapes
        };
        for caption in [
            "File List...",
            "Review FileList before enabling updates",
            "Enable auto-update",
        ] {
            let pos = loop {
                let output = frame(vec![]);
                if text_rect(&output, caption).is_some() {
                    if let Some(rect) = text_rect(&frame(vec![]), caption) {
                        break rect.center();
                    }
                }
                assert!(Instant::now() < deadline, "missing {caption}");
                std::thread::yield_now();
            };
            frame(vec![egui::Event::PointerMoved(pos)]);
            frame(click(pos));
        }
        assert!(app.shell.features.filelist.shared.pending.is_some());
        while app.shell.features.filelist.shared.pending.is_some() {
            app.tick_shared_filelist(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let written = fs::read_to_string(&list).unwrap();
        assert!(written.starts_with("#@FlistWalker AutoUpdate=true\n"));
        assert!(written.ends_with(&body));
        assert!(!written.contains("unlisted.txt"));
        assert!(!app.can_cancel_create_filelist());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn tc_238_check_keeps_menu_open_and_update_keeps_panel_height() {
        use super::super::issues::tests::{click, text_rect};
        use crate::app::render_panels::{render_status_panel, render_top_panel};
        let scope = test_settings_scope("check-open");
        let root = test_root("check-open");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("FileList.txt"), "one.txt\n").unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        app.filelist_auto_check_enabled = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.shared_owner().is_none() {
            app.poll_index_response();
            app.poll_search_response();
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        app.shell.features.filelist.shared.owner = app.shared_owner();
        let ctx = egui::Context::default();
        let frame = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(920., 720.),
                    )),
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    render_top_panel(app, ui);
                    render_status_panel(app, ui);
                },
            )
            .shapes
        };
        frame(&mut app, vec![]);
        let button = text_rect(&frame(&mut app, vec![]), "File List...")
            .unwrap()
            .center();
        frame(&mut app, vec![egui::Event::PointerMoved(button)]);
        frame(&mut app, click(button));
        frame(&mut app, vec![]);
        let check = text_rect(&frame(&mut app, vec![]), "Check FileList settings")
            .unwrap()
            .center();
        frame(&mut app, vec![egui::Event::PointerMoved(check)]);
        frame(&mut app, click(check));
        assert!(app.shell.features.filelist.shared.pending.is_some());
        let during = frame(&mut app, vec![]);
        assert!(
            text_rect(&during, "FileList settings for").is_some(),
            "Check closed the menu"
        );
        assert_eq!(text_rect(&during, "File List...").unwrap().center(), button);
        // The progress label inside the popup must stay as legible as its
        // heading, even when the settings below it cannot be edited.
        let opacity = |prefix: &str| {
            during
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t)
                        if t.galley.text().starts_with(prefix) && t.pos.y < 650. =>
                    {
                        Some(t.fallback_color.a())
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(
            opacity("Checking FileList"),
            opacity("FileList settings for")
        );
        assert!(during.iter().any(|s| matches!(&s.shape,
            egui::Shape::Text(t) if t.pos.y > 650. && t.galley.text().starts_with("Checking FileList")
        )));
        while app.shell.features.filelist.shared.pending.is_some() {
            app.tick_shared_filelist(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        frame(&mut app, vec![]);
        let after = frame(&mut app, vec![]);
        assert!(text_rect(&after, "Create File List").is_some());
        assert!(text_rect(&after, "Enable auto-update on creation").is_none());
        assert!(text_rect(&after, "Enable auto-update").is_some());
        assert!(text_rect(&after, "Let this PC update the FileList").is_none());
        assert!(text_rect(&after, "Check FileList settings").is_some());
        let full = text_rect(&after, "Full update...").unwrap().center();
        frame(&mut app, click(full));
        let confirm = frame(&mut app, vec![]);
        assert!(text_rect(&confirm, "Confirm full update").is_some());
        assert!(app.shell.features.filelist.shared.pending.is_none());
        let cancel = text_rect(&confirm, "Cancel").unwrap().center();
        frame(&mut app, click(cancel));
        assert!(text_rect(&frame(&mut app, vec![]), "Confirm full update").is_none());
        assert!(app.shell.features.filelist.shared.pending.is_none());
        let state = &mut app.shell.features.filelist.shared;
        let info = state.info.as_mut().unwrap();
        info.enabled = true;
        state.schedule = Schedule::for_list(info);
        let scheduled_without_monitor = state.schedule.next.clone().unwrap();
        let disabled = frame(&mut app, vec![]);
        assert!(text_rect(
            &disabled,
            &format!("Next update: {scheduled_without_monitor}")
        )
        .is_some());
        assert!(text_rect(&disabled, "Last checked: No record").is_some());
        assert!(text_rect(&disabled, "Last saved: ").is_some());
        app.filelist_auto_check_enabled = true;
        let state = &mut app.shell.features.filelist.shared;
        let info = state.info.as_mut().unwrap();
        info.checked = Some(SystemTime::now());
        state.schedule = Schedule::for_list(info);
        let checked = state.schedule.checked.clone().unwrap();
        let next = state.schedule.next.clone().unwrap();
        let scheduled = frame(&mut app, vec![]);
        assert!(text_rect(&scheduled, &format!("Last checked: {checked}")).is_some());
        assert!(text_rect(&scheduled, &format!("Next update: {next}")).is_some());
        let state = &mut app.shell.features.filelist.shared;
        let info = state.info.as_mut().unwrap();
        info.enabled = false;
        info.checked = None;
        state.schedule = Schedule::for_list(info);
        let off = frame(&mut app, vec![]);
        assert!(text_rect(&off, "Next update: Off").is_some());
        assert!(text_rect(&off, "Last checked:").is_none());
        frame(&mut app, click(button));
        let state = &mut app.shell.features.filelist.shared;
        let (tx, rx) = mpsc::sync_channel(1);
        state.pending = Some(Pending {
            owner: state.owner.clone().unwrap(),
            cancel: Arc::new(AtomicBool::new(false)),
            reply: rx,
            updating: true,
            scheduled: true,
        });
        let updating = frame(&mut app, vec![]);
        assert_eq!(
            text_rect(&updating, "File List...").unwrap().center(),
            button
        );
        assert!(text_rect(&updating, "Updating FileList").unwrap().top() > 650.);
        drop(tx);
        app.tick_shared_filelist(&ctx);
        let failed = frame(&mut app, vec![]);
        assert_eq!(text_rect(&failed, "File List...").unwrap().center(), button);
        assert!(text_rect(&failed, "Automatic update paused").unwrap().top() > 650.);
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn auto_update_menu_keeps_wrapped_text_and_actions_left_aligned() {
        use crate::runtime_config::ThemeMode;
        let scope = test_settings_scope("auto-menu-layout");
        let root = test_root("auto-menu-layout");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("FileList.txt"), "entry.txt\n").unwrap();
        let mut app = scope.app(root.clone(), 30, String::new());
        app.filelist_auto_check_enabled = false;
        let end = Instant::now() + Duration::from_secs(5);
        while app.shared_owner().is_none() {
            app.poll_index_response();
            app.poll_search_response();
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        app.shell.features.filelist.shared.owner = app.shared_owner();
        for (scale, enabled, offset, hours, theme) in [
            (1.0, false, 0., 1, ThemeMode::Dark),
            (1., false, 0., 1, ThemeMode::Light),
            (1., true, 0., 24, ThemeMode::Dark),
            (1., true, 0., 1, ThemeMode::Light),
            (1., true, -3., 1, ThemeMode::Dark),
            (1.25, true, 3., 8760, ThemeMode::Dark),
            (2.0, true, 0., 1, ThemeMode::Dark),
            (2.0, true, 0., 1, ThemeMode::Light),
        ] {
            app.shell.features.filelist.shared.interval_draft = hours;
            app.shell.features.filelist.shared.info = Some(Info {
                enabled,
                hours: 1,
                ..Default::default()
            });
            let ctx = egui::Context::default();
            crate::app::render_theme::apply_theme(&ctx, theme);
            ctx.set_pixels_per_point(scale);
            let mut fonts = egui::FontDefinitions::default();
            for font in fonts.font_data.values_mut() {
                Arc::make_mut(font).tweak.y_offset = offset;
            }
            ctx.set_fonts(fonts);
            ctx.all_styles_mut(|style| {
                // Keep a wrapped first line even with the shorter creation label.
                let size = if offset == 0. { 16. } else { 24. };
                style
                    .text_styles
                    .insert(egui::TextStyle::Button, egui::FontId::proportional(size));
            });
            // Let the click suppression and hover delay expire without sleeping.
            let mut time = 0.0;
            let creation = std::cell::Cell::new(false);
            let mut choice = CreationUpdate {
                request_id: 1,
                initial: false,
                enabled: false,
            };
            let mut frame = |events| {
                time += 0.4;
                ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(640.0, 620.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        if creation.get() {
                            ui.set_max_width(340.);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            creation_toggle(ui, &mut choice, &pending_creation(None), false);
                        } else {
                            app.shared_filelist_menu(ui);
                        }
                    },
                )
            };
            let text = |output: &egui::FullOutput, label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some((t.clone(), s.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label}"))
            };
            let click = |pos, pressed| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            frame(vec![]);
            let open = text(&frame(vec![]), "File List...")
                .0
                .visual_bounding_rect()
                .center();
            frame(click(open, true));
            frame(click(open, false));
            frame(vec![]);
            let output = frame(vec![]);
            let check = |caption, enabled| {
                crate::app::tests::assert_menu_item_paint(&ctx, &output, caption, enabled);
            };
            check("Auto-update", None);
            check("Create File List", Some(true));
            check("Check FileList settings", Some(true));
            check("Update Now", Some(true));
            check("Full update...", Some(enabled));
            if enabled {
                check("Apply", Some(hours != 1));
            } else {
                check("Review FileList before enabling updates", Some(true));
            }
            if enabled {
                let baseline = |caption: &str| {
                    let (shape, clip) = text(&output, caption);
                    let row = &shape.galley.rows[0];
                    assert_eq!(shape.galley.rows.len(), 1);
                    assert!(
                        clip.contains_rect(shape.visual_bounding_rect()),
                        "{caption}"
                    );
                    shape.pos.y + row.pos.y + row.glyphs[0].pos.y
                };
                let reference = baseline("Apply");
                for caption in ["Interval (hours)", &hours.to_string()] {
                    let delta = (baseline(caption) - reference) * scale;
                    assert!(
                        delta.abs() <= 1.,
                        "{caption} vs Apply: {delta}px at {scale}x, offset={offset}"
                    );
                }
            }
            let (hint, clip) = text(&output, UPDATE_HELP);
            assert!(clip.contains_rect(hint.visual_bounding_rect()));
            assert!(hint.galley.rows.len() > 1);
            assert!(
                !hint.galley.job.justify,
                "wrapped menu text stretches between the edges"
            );
            assert!(
                !output.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text().contains("whole folder")
                )),
                "the scan explanation belongs in the tooltip"
            );
            for caption in ["Update Now", "Check FileList settings"] {
                let (label, clip) = text(&output, caption);
                assert!(
                    (hint.pos.x - label.pos.x).abs() <= 5.0,
                    "{}: {:?} vs {:?}",
                    caption,
                    label.pos,
                    hint.pos
                );
                assert!(clip.contains_rect(label.visual_bounding_rect()));
            }
            let checkbox = |output: &egui::FullOutput, caption: &str| {
                let (label, clip) = text(output, caption);
                let row = &label.galley.rows[0];
                let ink = row
                    .visuals
                    .mesh_bounds
                    .translate(label.pos.to_vec2() + row.pos.to_vec2());
                let icon = output
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(r)
                            if r.rect.width() < 22.
                                && r.rect.height() < 22.
                                && r.rect.right() <= ink.left()
                                && ink.left() - r.rect.right() < 20. =>
                        {
                            Some(r.rect)
                        }
                        _ => None,
                    })
                    .min_by(|a, b| {
                        (a.center().y - ink.center().y)
                            .abs()
                            .total_cmp(&(b.center().y - ink.center().y).abs())
                    })
                    .unwrap_or_else(|| panic!("missing checkbox for {caption}"));
                assert!(
                    clip.contains_rect(label.visual_bounding_rect()) && clip.contains_rect(icon)
                );
                assert!(
                    (icon.center().y - ink.center().y).abs() * scale <= 1.,
                    "{caption} {scale}x, offset={offset}, icon={icon:?} ink={ink:?}"
                );
                (icon.center(), label)
            };
            let hover = |frame: &mut dyn FnMut(Vec<egui::Event>) -> egui::FullOutput,
                         pos,
                         expected: &str| {
                frame(vec![egui::Event::PointerMoved(pos)]);
                frame(vec![]);
                frame(vec![]);
                let tooltip = frame(vec![]);
                assert!(
                    tooltip.shapes.iter().any(|s| matches!(&s.shape,
                        egui::Shape::Text(t) if t.galley.text().contains(expected)
                    )),
                    "missing tooltip: {expected} at {scale}x, offset={offset}"
                );
            };
            if enabled && scale == 1. && offset == 0. {
                frame(vec![egui::Event::PointerGone]);
                let saw_scope_help = (0..12).any(|_| {
                    frame(vec![egui::Event::Key {
                        key: egui::Key::Tab,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]);
                    let focused = frame(vec![]);
                    focused.shapes.iter().any(|s| {
                        matches!(&s.shape,
                            egui::Shape::Text(t) if t.galley.text().contains("Unreadable entries")
                        )
                    })
                });
                assert!(saw_scope_help, "missing keyboard scope tooltip");
            }
            let scope = "for all PCs using this list";
            let center = |caption| text(&output, caption).0.visual_bounding_rect().center();
            if !enabled {
                let reason = "Check this FileList";
                let pos = center("Update Now");
                hover(&mut frame, pos, reason);
                let full = center("Full update...");
                frame(click(full, true));
                frame(click(full, false));
                // A disabled action must leave the menu open and idle.
                text(&frame(vec![]), "Check FileList settings");
            }
            if enabled && hours == 1 {
                hover(&mut frame, center("Apply"), "Change the interval");
            }
            if enabled {
                let toggle = checkbox(&output, "Enable auto-update").0;
                hover(&mut frame, center("Interval (hours)"), scope);
                hover(&mut frame, toggle, scope);
                hover(&mut frame, toggle, "whole folder");
                hover(&mut frame, toggle, "Unreadable entries");
                hover(
                    &mut frame,
                    center("Update Now"),
                    "even when auto-update is off",
                );
            }
            creation.set(true);
            frame(vec![]);
            let creation_output = frame(vec![]);
            let (icon, toggle) = checkbox(&creation_output, "Enable auto-update on creation");
            hover(&mut frame, icon, scope);
            if offset != 0. {
                assert!(toggle.galley.rows.len() > 1);
            }
            let pos = if enabled {
                icon
            } else {
                toggle.pos + toggle.galley.rows.last().unwrap().rect().center().to_vec2()
            };
            frame(click(pos, true));
            frame(click(pos, false));
            assert!(choice.enabled);
            app.shell.runtime.use_filelist = false;
            let walker = ctx.run_ui(Default::default(), |ui| {
                app.filelist_menu_contents(ui, true);
            });
            text(&walker, "Choose auto-update when creating a FileList.");
            assert!(!walker.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Text(t) if t.galley.text().starts_with("Enable auto-update")
            )));
            app.shell.runtime.use_filelist = true;
        }
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(all(test, unix))]
#[test]
fn tc_238_settings_must_stay_bound_to_inspected_root() {
    use super::issues::tests::{click, text_rect};
    use crate::app::tests::{test_root, test_settings_scope};
    use std::{fs, os::unix::fs::symlink};
    for (redirect, enabled) in [(false, false), (false, true), (true, false), (true, true)] {
        let scope = test_settings_scope("settings-root-binding");
        let settings = scope.saved_roots_path();
        let profile = settings.parent().unwrap();
        let base = test_root("settings-root-binding");
        let (a, b, link) = (base.join("a"), base.join("b"), base.join("link"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        symlink(&a, &link).unwrap();
        let get = |r: &Path, action: Action| {
            auto::run(&r.join("FileList.txt"), profile, action, &|| false)
                .unwrap()
                .info
        };
        for root in [&a, &b] {
            fs::write(root.join("FileList.txt"), "one\n").unwrap();
            if enabled {
                get(
                    root,
                    Action::Enable {
                        reviewed: get(root, Action::Review).reviewed,
                    },
                );
            }
        }
        let mut app = scope.app(link.clone(), 30, String::new());
        app.filelist_auto_check_enabled = false;
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        let settle = |app: &mut FlistWalkerApp| loop {
            assert!(Instant::now() < deadline);
            app.poll_index_response();
            app.poll_search_response();
            app.tick_shared_filelist(&ctx);
            let state = &app.shell.features.filelist.shared;
            if state.owner.is_some() && state.pending.is_none() {
                break;
            }
            std::thread::yield_now();
        };
        let menu = |app: &mut FlistWalkerApp, events| {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    focused: true,
                    ..Default::default()
                },
                |ui| {
                    if let Some(action) = app.filelist_menu_contents(ui, true) {
                        app.start_shared(action)
                    }
                },
            )
            .shapes
        };
        settle(&mut app);
        app.start_shared(Action::Inspect);
        settle(&mut app);
        let checkbox = text_rect(&menu(&mut app, vec![]), "Enable auto-update").unwrap();
        if redirect {
            fs::remove_file(&link).unwrap();
            symlink(&b, &link).unwrap();
        }
        menu(&mut app, click(checkbox.center()));
        settle(&mut app);
        assert_eq!(
            get(&a, Action::Inspect).enabled,
            if redirect { enabled } else { !enabled }
        );
        assert_eq!(get(&b, Action::Inspect).enabled, enabled);
        if redirect {
            assert!(app
                .shell
                .features
                .filelist
                .shared
                .message
                .contains("changed"));
        }
        drop(app);
        fs::remove_dir_all(base).unwrap();
    }
}

#[cfg(test)]
#[test]
fn cancelled_worker_explains_wait_until_settings_return() {
    use crate::app::filelist::issues::tests::text_rect;
    use crate::app::tests::{test_root, test_settings_scope};
    use std::fs;
    let scope = test_settings_scope("deep_busy");
    let root = test_root("deep_busy");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("FileList.txt");
    fs::write(&list, "one\n").unwrap();
    let mut app = scope.app(root.clone(), 30, String::new());
    app.filelist_auto_check_enabled = false;
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let frame = |app: &mut FlistWalkerApp| {
        app.poll_index_response();
        app.poll_search_response();
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.tick_shared_filelist(&ctx);
            app.filelist_menu_contents(ui, false);
        });
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
        out.shapes
    };
    while app.shared_owner().is_none() {
        frame(&mut app);
    }
    let original = app.shared_owner().unwrap();
    assert!(text_rect(&frame(&mut app), "Check FileList settings").is_some());
    let (tx, rx) = mpsc::sync_channel(1);
    app.shell.features.filelist.shared.tx = Some(tx);
    app.start_shared(Action::Inspect);
    let Job::Work(blocked) = rx.try_recv().unwrap() else {
        panic!("expected inspection")
    };
    app.stop_current_indexing();
    frame(&mut app);
    assert!(blocked.cancel.load(Ordering::Acquire));
    app.restart_current_index();
    while app.shared_owner().is_none() {
        frame(&mut app);
    }
    assert_ne!(original.generation, app.shared_owner().unwrap().generation);

    let output = frame(&mut app);
    assert!(text_rect(&output, "Check FileList settings").is_none());
    assert!(text_rect(
        &output,
        "Waiting for the previous FileList operation to stop..."
    )
    .is_some());
    assert!(rx.try_recv().is_err());
    drop(blocked);
    assert!(text_rect(&frame(&mut app), "Check FileList settings").is_some());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn tc_241_update_now_reloads_cache_kinds_without_refresh() {
    use crate::app::tests::{test_root, test_settings_scope};
    use std::fs;
    let scope = test_settings_scope("kind-probe");
    let root = test_root("kind-probe");
    fs::create_dir_all(&root).unwrap();
    let list = root.join("FileList.txt");
    fs::write(root.join("aaa.txt"), "").unwrap();
    fs::create_dir(root.join("bbb")).unwrap();
    std::os::unix::fs::symlink("aaa.txt", root.join("ccc")).unwrap();
    let mut text = "aaa.txt\nbbb\nccc\n".to_owned();
    for i in 0..1300 {
        let p = format!("zzz_{i}_{}.txt", "x".repeat(202));
        fs::write(root.join(&p), "").unwrap();
        text.push_str(&p);
        text.push('\n');
    }
    fs::write(&list, &text).unwrap();
    let settings = scope.saved_roots_path();
    let profile = settings.parent().unwrap();
    let run = |act| auto::run(&list, profile, act, &|| false).unwrap().info;
    run(Action::Enable {
        reviewed: run(Action::Review).reviewed,
    });
    run(Action::Disable {
        expected: run(Action::Inspect),
    });
    let before = fs::read(&list).unwrap();
    let mut app = scope.app(root.clone(), 30, String::new());
    app.filelist_auto_check_enabled = false;
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(15);
    let settle = |app: &mut FlistWalkerApp| loop {
        assert!(
            Instant::now() < deadline,
            "{}",
            app.shell.features.filelist.shared.message
        );
        app.poll_index_response();
        app.poll_search_response();
        app.poll_active_entry_filter();
        app.tick_shared_filelist(&ctx);
        let state = &app.shell.features.filelist.shared;
        if state.owner.is_some()
            && state.pending.is_none()
            && !app.shell.runtime.results.is_empty()
            && !app.active_entry_filter_pending()
            && app.shell.indexing.pending_finish.is_none()
            && !app.shell.indexing.in_progress
        {
            break;
        }
        std::thread::yield_now();
    };
    let paint = |app: &mut FlistWalkerApp| {
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::app::render_panels::render_results_list(app, ui)
        });
        out.shapes
            .into_iter()
            .filter_map(|s| {
                if let egui::Shape::Text(t) = s.shape {
                    Some(t.galley.text().to_owned())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    settle(&mut app);
    app.start_shared(Action::Review);
    settle(&mut app);

    let expected = app.shell.features.filelist.shared.info.clone().unwrap();
    app.start_shared(Action::Update {
        now: true,
        expected,
    });
    settle(&mut app);
    assert_eq!(fs::read(&list).unwrap(), before);
    assert!(root.join("FileList.cache").is_file());
    assert!(!app.use_filelist_requires_locked_filters());
    let epoch = app.shell.indexing.next_request_id;
    let all = Arc::clone(&app.shell.runtime.all_entries);
    // The target now differs from the snapshot. The filter must not probe it.
    fs::remove_file(root.join("ccc")).unwrap();
    std::os::unix::fs::symlink("bbb", root.join("ccc")).unwrap();
    for (files, dirs, n) in [(false, true, 1), (true, false, 1302), (true, true, 1303)] {
        app.shell.runtime.include_files = files;
        app.shell.runtime.include_dirs = dirs;
        app.maybe_reindex_from_filter_toggles(false, true, true, false);
        while app.active_entry_filter_pending() {
            assert!(Instant::now() < deadline);
            app.poll_active_entry_filter();
        }
        assert_eq!(app.shell.indexing.next_request_id, epoch);
        assert!(Arc::ptr_eq(&all, &app.shell.runtime.all_entries));
        assert_eq!(app.shell.runtime.entries.len(), n);
        assert_eq!(
            app.shell
                .runtime
                .entries
                .iter()
                .any(|e| e.path.ends_with("ccc")),
            files
        );
        assert!(app.shell.indexing.build.pending_kind_paths.is_empty());
    }
    let after = paint(&mut app);
    assert!(
        after.contains("FILE aaa.txt") && after.contains("DIR  bbb") && after.contains("LINK ccc"),
        "{after}"
    );
    use super::issues::tests::{click, text_rect};
    let frame = |app: &mut FlistWalkerApp, events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 760.),
                )),
                events,
                focused: true,
                ..Default::default()
            },
            |ui| {
                crate::app::render_panels::render_top_panel(app, ui);
            },
        )
        .shapes
    };
    frame(&mut app, vec![]);
    let files = text_rect(&frame(&mut app, vec![]), "Files")
        .unwrap()
        .center();
    frame(&mut app, vec![egui::Event::PointerMoved(files)]);
    frame(&mut app, click(files));
    settle(&mut app);
    assert!(!app.shell.runtime.include_files);
    assert_eq!(app.shell.runtime.entries.len(), 1);
    assert_eq!(app.shell.indexing.next_request_id, epoch);
    app.request_index_refresh();
    settle(&mut app);
    assert_eq!(app.shell.runtime.all_entries.len(), 1303);
    assert_eq!(app.shell.runtime.entries.len(), 1);
    assert!(!app.shell.runtime.include_files);

    // An update refreshes LINK membership even when the text has not changed.
    app.start_shared(Action::Review);
    settle(&mut app);
    let expected = app.shell.features.filelist.shared.info.clone().unwrap();
    app.start_shared(Action::Update {
        now: true,
        expected,
    });
    settle(&mut app);
    assert_eq!(fs::read(&list).unwrap(), before);
    assert_eq!(app.shell.runtime.entries.len(), 2);
    assert!(app
        .shell
        .runtime
        .entries
        .iter()
        .any(|e| e.path.ends_with("ccc")));
    assert!(!app.shell.runtime.include_files);
    app.create_new_tab();
    app.maybe_reindex_from_filter_toggles(false, false, false, false);
    assert!(app.cached_filelist_filters_available(), "shared tab");
    assert!(!app.shell.runtime.include_files);
    app.switch_to_tab_index(0);
    app.create_filelist();
    app.confirm_pending_filelist_use_walker();
    while app
        .shell
        .features
        .filelist
        .workflow
        .pending_confirmation
        .is_none()
    {
        assert!(Instant::now() < deadline, "{}", app.shell.runtime.notice);
        app.poll_index_response();
        app.try_finish_active_index_after_pending_drain();
        app.poll_filelist_response();
        app.poll_search_response();
        std::thread::yield_now();
    }
    app.cancel_pending_filelist_overwrite();
    app.maybe_reindex_from_filter_toggles(false, false, false, false);
    assert!(
        app.cached_filelist_filters_available(),
        "overwrite cancellation"
    );
    assert!(!app.shell.runtime.include_files);
    assert_eq!(app.shell.runtime.entries.len(), 2);

    // A failed refresh must leave the previous complete snapshot usable.
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::mem::replace(&mut app.shell.indexing.rx, rx);
    let (requests, queued) = crate::app::worker::channel::bounded_request_channel(2);
    let dispatcher = std::mem::replace(&mut app.shell.indexing.tx, requests);
    app.request_index_refresh();
    let req = queued.try_recv().unwrap();
    tx.send(crate::app::IndexResponse::Failed {
        request_id: req.request_id,
        error: "fixture error".into(),
    })
    .unwrap();
    app.poll_index_response();
    app.maybe_reindex_from_filter_toggles(false, false, false, false);
    assert!(app.cached_filelist_filters_available(), "refresh failure");
    assert!(!app.shell.runtime.include_files);
    // Both off defaults to Files, even with the index worker suspended.
    app.shell.runtime.include_dirs = false;
    app.maybe_reindex_from_filter_toggles(false, false, true, false);
    while app.active_entry_filter_pending() {
        assert!(Instant::now() < deadline);
        app.poll_active_entry_filter();
    }
    assert!(app.shell.runtime.include_files && !app.shell.runtime.include_dirs);
    assert_eq!(app.shell.runtime.entries.len(), 1301);
    assert!(queued.try_recv().is_err());
    app.shell.indexing.rx = worker;
    app.shell.indexing.tx = dispatcher;

    // An external text edit invalidates the hint cache.
    fs::write(&list, "aaa.txt\nbbb\n").unwrap();
    app.restart_current_index();
    settle(&mut app);
    assert!(app.use_filelist_requires_locked_filters());
    assert!(app.shell.runtime.include_files && app.shell.runtime.include_dirs);
    assert_eq!(app.shell.runtime.entries.len(), 2);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

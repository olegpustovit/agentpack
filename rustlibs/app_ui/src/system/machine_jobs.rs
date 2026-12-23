use app_core::readers::machines::{UpdateStatus, Worktree, WorktreeAction, WorktreeSettings};
use pxui::geom::{Edges, Rect};
use pxui::ui::{Align, key_of, Node, Size};
use pxui::{KeyCode, MenuItem, Mods, Ui};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::ledger::{self, Line};
use super::Machine;
use crate::kit::{self, Level, Tone, BODY, CTL, S};

pub enum MachineAction {
    ReadDetails(Box<str>),
    Update(Box<str>),
    Worktrees(Box<str>, WorktreeAction),
    /// Ask a mesh machine to sync now.
    Sync(Box<str>),
    /// Run every CLI's own account check on the machine.
    CheckAccounts(Box<str>),
    /// Sign a CLI out on a machine.
    SignOut(Box<str>, Box<str>),
    StopChats,
    StopGateway,
}

/// Agentpack's worktrees on one machine, in the order they are shown.
pub struct Worktrees {
    pub summary: Box<str>,
    pub rows: Vec<WorktreeRow>,
}

pub struct WorktreeRow {
    pub name: Box<str>,
    pub note: Box<str>,
    /// The question before it is removed: title and sentence.
    pub confirm: (Box<str>, Box<str>),
    pub tree: Worktree,
}

#[derive(Default)]
pub struct Maintenance {
    pub update: Option<UpdateStatus>,
    pub worktrees: Option<Worktrees>,
    pub settings: Option<WorktreeSettings>,
}

#[derive(Default)]
pub(super) struct MaintenanceUi {
    jobs: BTreeMap<Box<str>, Job>,
    actions: VecDeque<MachineAction>,
    worktree_busy: Option<Box<str>>,
    /// The folder being typed, for the machine it belongs to.
    folder: Option<(Box<str>, String)>,
    /// Where the clean-up choices hang while they are open.
    cleanup: Option<Rect>,
}

struct Job {
    label: &'static str,
    error: Box<str>,
    target: Box<str>,
    started: Instant,
    poll: Option<Instant>,
    active: bool,
    /// Asked for, and not yet seen under way.
    requested: bool,
    /// The machine itself said that the update failed.
    reported: bool,
}

const POLL: Duration = Duration::from_secs(2);
const DEADLINE: Duration = Duration::from_secs(300);

impl Job {
    fn new() -> Self {
        Self {
            label: "Downloading",
            target: "".into(),
            error: "Couldn't update".into(),
            started: Instant::now(),
            poll: None,
            active: true,
            requested: true,
            reported: false,
        }
    }

    fn finish(&mut self, label: &'static str) {
        self.active = false;
        self.label = label;
        self.poll = None;
    }
}

fn version_key(version: &str) -> &str {
    version
        .trim_start_matches('v')
        .split('+')
        .next()
        .unwrap_or_default()
}

impl MaintenanceUi {
    pub(super) fn observe(&mut self, row: &Machine) {
        let Some(status) = &row.maintenance.update else { return };
        let (failed, running) = (status.state.as_ref() == "failed", status.state.as_ref() == "running");
        let id = &row.gateway.id;
        // A failure the machine reported goes away with its report; one of ours stays until the next try.
        if !failed && self.jobs.get(id.as_ref()).is_some_and(|job| job.reported) { self.jobs.remove(id.as_ref()); }
        if (failed || running) && !self.jobs.contains_key(id.as_ref()) {
            self.jobs.insert(id.clone(), Job::new());
            self.polled(id, Some(status), None);
        }
    }

    pub(super) fn start(&mut self, node: &str, status: Option<&UpdateStatus>) {
        let Some(job) = self.jobs.get_mut(node) else {
            return;
        };
        if let Some(status) = status {
            job.target.clone_from(&status.version);
            job.label = "Downloading";
            job.poll = Some(Instant::now() + POLL);
        } else {
            job.finish("Update failed");
        }
    }

    pub(super) fn polled(
        &mut self,
        node: &str,
        status: Option<&UpdateStatus>,
        version: Option<&str>,
    ) {
        let Some(job) = self.jobs.get_mut(node).filter(|job| job.active) else {
            return;
        };
        if let Some(status) = status {
            if job.target.is_empty() && !status.version.is_empty() {
                job.target.clone_from(&status.version);
            }
            if status.state.as_ref() == "failed"
                && (status.version.is_empty()
                    || version_key(&status.version) == version_key(&job.target))
            {
                if !status.error.is_empty() { job.error = format!("Couldn't update: {}", status.error).into(); }
                job.reported = true;
                job.finish("Update failed");
                return;
            }
            job.label = match (status.state.as_ref(), status.phase.as_ref()) {
                ("running", "restarting") => "Restarting",
                ("running", _) => "Downloading",
                _ if job.requested => job.label,
                _ => "Reconnecting",
            };
            job.requested &= status.state.as_ref() != "running";
        } else {
            job.label = "Reconnecting";
            job.requested = false;
        }
        if !job.target.is_empty()
            && version.is_some_and(|version| version_key(version) == version_key(&job.target))
        {
            job.finish("Verified");
        } else if job.started.elapsed() >= DEADLINE {
            job.finish("Update timed out");
        } else {
            job.poll = Some(Instant::now() + POLL);
        }
    }

    fn next_poll(&self) -> Option<Instant> {
        self.jobs.values().filter_map(|job| job.poll).min()
    }

    pub(super) fn schedule(&self, ui: &mut Ui) {
        if let Some(at) = self.next_poll() {
            ui.repaint_after(at.saturating_duration_since(Instant::now()).as_secs_f64());
        }
    }

    pub(super) fn take_action(&mut self) -> Option<MachineAction> { self.actions.pop_front() }

    pub(super) fn queue(&mut self, action: MachineAction) { self.actions.push_back(action); }

    pub(super) fn update(&mut self, node: &str) {
        if self.job(node).is_none() {
            self.jobs.insert(node.into(), Job::new());
            self.queue(MachineAction::Update(node.into()));
        }
    }

    /// The step of an update under way, and when it began.
    pub(super) fn job(&self, node: &str) -> Option<(&'static str, Instant)> {
        self.jobs.get(node).filter(|job| job.active).map(|job| (job.label, job.started))
    }

    pub(super) fn take_poll(&mut self) -> Option<Box<str>> {
        let (node, job) = self
            .jobs
            .iter_mut()
            .find(|(_, job)| job.poll.is_some_and(|at| at <= Instant::now()))?;
        job.poll = None;
        Some(node.clone())
    }

    /// Runs a confirmed action if the machine still allows it.
    pub(super) fn act(&mut self, rows: &[Machine], action: MachineAction) {
        if let MachineAction::Worktrees(node, WorktreeAction::Remove { path, discard }) = &action {
            let allowed = rows.iter().any(|row| row.gateway.id == *node && row.gateway.online && row.maintenance.worktrees.as_ref()
                .is_some_and(|trees| trees.rows.iter().any(|row| row.tree.path == *path && removable(&row.tree)
                    && (*discard || row.tree.dirty + row.tree.untracked == 0))));
            if !allowed || self.worktree_busy.is_some() { return; }
            self.worktree_busy = Some(node.clone());
        }
        self.queue(action);
    }

    fn change(&mut self, node: &str, action: WorktreeAction) {
        if self.worktree_busy.is_none() {
            self.worktree_busy = Some(node.into());
            self.queue(MachineAction::Worktrees(node.into(), action));
        }
    }

    pub(super) fn worktree_done(&mut self, node: &str) {
        if self.worktree_busy.as_deref() == Some(node) {
            self.worktree_busy = None;
        }
    }

    /// The update under way, why the last one failed, or the button that starts one. Returns whether to open Problems.
    pub(super) fn draw_update(&mut self, ui: &mut Ui, row: &Machine) -> bool {
        let (node, online) = (&row.gateway.id, row.gateway.online);
        if let Some((label, since)) = self.job(node) {
            super::working(ui, if online { label } else { "Reconnecting" }, since);
            return false;
        }
        let mut problems = false;
        let mut start = false;
        let job = self.jobs.get(node.as_ref());
        let status = row.maintenance.update.as_ref();
        let retry = if online { "Retry" } else { "" };
        if job.is_some_and(|job| job.label == "Update timed out") {
            start = kit::banner(ui, "update-timeout", Tone::Warn, "No new version reported yet.", retry);
            problems = kit::value(ui, "update-problems", "Problems", *BODY, *CTL).clicked;
        } else if let Some(job) = job.filter(|job| job.label == "Update failed") {
            start = kit::banner(ui, "update-failed", Tone::Danger, &job.error, retry);
        } else if status.is_some_and(|status| status.state.as_ref() == "app") {
            if row.latest.is_some() { ui.label("Check for updates in the Agentpack menu", *kit::META); }
        } else if online && (row.needs_update || row.latest.is_some()) {
            ui.row(Node::row().pad_y(S[2]), |ui| {
                let press = kit::button(ui, "update-machine", &row.update_label, Level::Primary);
                ui.a11y_name(&press.handle, "Update Agentpack");
                start = press.clicked;
            });
        }
        if start { self.update(node); }
        problems
    }

    /// Worktrees agentpack made on the machine, with what is left in each. Returns one the person wants removed.
    pub(super) fn draw_worktrees<'a>(&mut self, ui: &mut Ui, row: &'a Machine) -> Option<&'a WorktreeRow> {
        let mut remove = None;
        let node = row.gateway.id.as_ref();
        ledger::group(ui, "Worktrees", Line::Acts, |ui| {
            let Some(trees) = &row.maintenance.worktrees else {
                if row.needs_update { ui.label("Needs update", *BODY); }
                return;
            };
            if !trees.rows.is_empty() {
                ledger::row(ui, &trees.summary, "", Line::Acts, |ui| {
                    if trees.rows.iter().any(|row| removable(&row.tree)) && kit::word(ui, "clean-worktrees", "Clean up").clicked {
                        self.change(node, WorktreeAction::Clean);
                    }
                });
            }
            for row in &trees.rows {
                let tree = &row.tree;
                let push = tree.unpushed > 0 && !tree.merged && !tree.orphaned && !tree.parked;
                let line = if push || removable(tree) { Line::Acts } else { Line::Plain };
                ui.id(key_of(0, &tree.path), |ui| ledger::row(ui, &row.name, &row.note, line, |ui| {
                    if push && kit::word(ui, "worktree-push", "Push").clicked {
                        self.change(node, WorktreeAction::Push(tree.path.clone()));
                    }
                    if removable(tree) && kit::word(ui, "worktree-remove", "Remove…").clicked { remove = Some(row); }
                }));
            }
            if let Some(settings) = &row.maintenance.settings { self.draw_settings(ui, node, settings); }
        });
        remove
    }

    fn draw_settings(&mut self, ui: &mut Ui, node: &str, settings: &WorktreeSettings) {
        let editing = self.folder.as_ref().is_some_and(|(target, _)| target.as_ref() == node);
        ledger::row(ui, "Folder", if editing { "" } else { &settings.folder }, if editing { Line::Plain } else { Line::Acts }, |ui| {
            if !editing && kit::word(ui, "change-worktree-folder", "Change…").clicked {
                self.folder = Some((node.into(), settings.folder.to_string()));
                ui.request_frame();
            }
        });
        if editing {
            let mut done = false;
            ui.row(Node::row().w(Size::Grow).gap(S[1]).align(Align::Center).padding(Edges::ZERO.b(S[2])), |ui| {
                let Some((_, folder)) = &mut self.folder else { return };
                let opening = ui.box_of_key("worktree-folder").is_none();
                let field = kit::field(ui, "worktree-folder", folder, &kit::Field { name: "Folder", grab: opening, ..Default::default() });
                if let Some(text) = field.changed { *folder = text; }
                let empty = folder.trim().is_empty();
                let save = kit::button_small(ui, "save-worktree-folder", "Save", Level::Primary, empty).clicked;
                if (save || field.focused && ui.key_pressed(KeyCode::Enter, Mods::NONE)) && !empty {
                    let path = folder.trim().into();
                    self.change(node, WorktreeAction::SetFolder(path));
                    done = true;
                }
                done |= field.focused && ui.key_pressed(KeyCode::Escape, Mods::NONE);
            });
            if done { self.folder = None; }
        }
        const CHOICES: [(&str, &str); 5] = [("1d", "After 1 day"), ("3d", "After 3 days"), ("7d", "After 1 week"), ("30d", "After 1 month"), ("never", "Never")];
        let current = CHOICES.iter().position(|(key, _)| *key == settings.clean_after.as_ref());
        ledger::row(ui, "Clean up idle worktrees", "", Line::Acts, |ui| {
            let text = current.map_or(settings.clean_after.as_ref(), |index| CHOICES[index].1);
            let press = kit::value(ui, "worktree-cleanup", text, kit::SMALL.weight(700), *CTL);
            if press.clicked { self.cleanup = Some(ui.rect(&press.handle)); }
        });
        if let Some(anchor) = self.cleanup {
            let items = std::array::from_fn::<_, { CHOICES.len() }, _>(|index| MenuItem::new(CHOICES[index].1).selected(Some(index) == current));
            let pick = kit::menu_under(ui, "worktree-cleanup-menu", anchor, true, "Clean up idle worktrees", &items);
            if let Some(index) = pick.chosen.filter(|index| Some(*index) != current) { self.change(node, WorktreeAction::SetCleanup(CHOICES[index].0)); }
            if pick.chosen.is_some() || pick.dismissed { self.cleanup = None; }
        }
    }
}

fn removable(tree: &Worktree) -> bool {
    !tree.parked && tree.running == 0
}

#[test]
fn machine_update_follows_restart_and_verifies_reported_version() {
    let node = "fixture-node";
    let mut jobs = MaintenanceUi::default();
    jobs.jobs.insert(node.into(), Job::new());
    jobs.start(
        node,
        Some(&UpdateStatus {
            version: "0.15.2".into(),
            ..UpdateStatus::default()
        }),
    );
    // Idle before the update began is not a machine coming back.
    jobs.polled(node, Some(&UpdateStatus { state: "idle".into(), ..UpdateStatus::default() }), None);
    assert_eq!(jobs.jobs[node].label, "Downloading");
    jobs.polled(
        node,
        Some(&UpdateStatus {
            state: "running".into(),
            phase: "restarting".into(),
            ..UpdateStatus::default()
        }),
        None,
    );
    assert_eq!(jobs.jobs[node].label, "Restarting");
    jobs.polled(node, None, None);
    assert_eq!(jobs.jobs[node].label, "Reconnecting");
    jobs.polled(node, None, Some("0.15.1"));
    assert!(jobs.next_poll().is_some());
    jobs.polled(
        node,
        Some(&UpdateStatus {
            state: "idle".into(),
            ..UpdateStatus::default()
        }),
        Some("v0.15.2+arm64"),
    );
    assert_eq!(jobs.jobs[node].label, "Verified");
    assert!(jobs.next_poll().is_none());
}

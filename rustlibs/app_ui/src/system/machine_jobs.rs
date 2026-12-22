use app_core::readers::machines::{
    UpdateStatus, Worktree, WorktreeAction, WorktreeSettings, Worktrees,
};
use pxui::ui::{Node, Segment, key_of};
use pxui::{Button, Dropdown, Label, TextField, Ui};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::Machine;
use crate::Route;

pub enum MachineAction {
    Update(Box<str>),
    Worktrees(Box<str>, WorktreeAction),
}

#[derive(Default)]
pub struct Maintenance {
    pub can_manage: bool,
    pub update: Option<UpdateStatus>,
    pub worktrees: Option<Worktrees>,
    pub settings: Option<WorktreeSettings>,
}

#[derive(Default)]
pub(super) struct MaintenanceUi {
    jobs: BTreeMap<Box<str>, Job>,
    confirmed: Option<MachineAction>,
    pub(super) action: Option<MachineAction>,
    worktree_busy: Option<Box<str>>,
    folder: Option<(Box<str>, String)>,
}

struct Job {
    label: &'static str,
    error: Box<str>,
    target: Box<str>,
    deadline: Instant,
    poll: Option<Instant>,
    active: bool,
}

const POLL: Duration = Duration::from_secs(2);

impl Job {
    fn new() -> Self {
        Self {
            label: "Requesting update",
            target: "".into(),
            error: "".into(),
            deadline: Instant::now() + Duration::from_secs(300),
            poll: None,
            active: true,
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
        let Some(status) = row
            .maintenance
            .update
            .as_ref()
            .filter(|row| row.state.as_ref() == "running")
        else {
            return;
        };
        if !self.jobs.contains_key(row.gateway.id.as_ref()) {
            self.jobs.insert(row.gateway.id.clone(), Job::new());
            self.polled(&row.gateway.id, Some(status), None);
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
                job.error.clone_from(&status.error);
                job.finish("Update failed");
                return;
            }
            job.label = match (status.state.as_ref(), status.phase.as_ref()) {
                ("running", "restarting") => "Restarting",
                ("running", _) => "Downloading",
                _ => "Reconnecting",
            };
        } else {
            job.label = "Reconnecting";
        }
        if !job.target.is_empty()
            && version.is_some_and(|version| version_key(version) == version_key(&job.target))
        {
            job.finish("Verified");
        } else if Instant::now() >= job.deadline {
            job.finish("Update timed out");
        } else {
            job.poll = Some(Instant::now() + POLL);
        }
    }

    pub(super) fn next_poll(&self) -> Option<Instant> {
        self.jobs.values().filter_map(|job| job.poll).min()
    }

    pub(super) fn take_poll(&mut self) -> Option<Box<str>> {
        let (node, job) = self
            .jobs
            .iter_mut()
            .find(|(_, job)| job.poll.is_some_and(|at| at <= Instant::now()))?;
        job.poll = None;
        Some(node.clone())
    }

    pub(super) fn confirmation(&self) -> Option<(&'static str, &'static str)> {
        match self.confirmed.as_ref()? {
            MachineAction::Worktrees(_, WorktreeAction::Remove { discard: true, .. }) => Some((
                "Discard changes and remove the worktree?",
                "Uncommitted files will be lost. The branch and its commits stay.",
            )),
            MachineAction::Worktrees(_, WorktreeAction::Remove { .. }) => {
                Some(("Remove the worktree?", "The branch and its commits stay."))
            }
            MachineAction::Worktrees(_, WorktreeAction::Clean) => Some((
                "Clean up worktrees?",
                "Agentpack will remove eligible idle worktree folders.",
            )),
            _ => None,
        }
    }

    pub(super) fn confirm(&mut self, rows: &[Machine], confirmed: bool) {
        let Some(MachineAction::Worktrees(node, action)) =
            self.confirmed.take().filter(|_| confirmed)
        else {
            return;
        };
        if self.worktree_busy.is_some() {
            return;
        }
        if let Some(row) = rows.iter().find(|row| {
            row.gateway.id == node
                && row.gateway.online
                && !row.removed
                && row.maintenance.can_manage
        }) {
            let eligible = match &action {
                WorktreeAction::Remove { path, discard } => {
                    row.maintenance.worktrees.as_ref().is_some_and(|rows| {
                        rows.worktrees.iter().any(|tree| {
                            tree.path == *path
                                && removable(tree)
                                && (*discard || (tree.dirty == 0 && tree.untracked == 0))
                        })
                    })
                }
                WorktreeAction::Clean => row.maintenance.worktrees.as_ref().is_some_and(|rows| {
                    rows.worktrees.iter().any(|row| row.idle && removable(row))
                }),
                _ => false,
            };
            if eligible {
                self.queue(node, action);
            }
        }
    }

    fn queue(&mut self, node: Box<str>, action: WorktreeAction) {
        if self.worktree_busy.is_some() {
            return;
        }
        self.worktree_busy = Some(node.clone());
        self.action = Some(MachineAction::Worktrees(node, action));
    }

    pub(super) fn worktree_done(&mut self, node: &str) {
        if self.worktree_busy.as_deref() == Some(node) {
            self.worktree_busy = None;
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, row: &Machine) -> Option<Route> {
        let node = &row.gateway.id;
        let can_write = row.gateway.online && !row.removed && row.maintenance.can_manage;
        let mut next = None;
        let job = self.jobs.get(node.as_ref());
        let active = job.is_some_and(|job| job.active);
        if let Some(job) = job {
            if job.label == "Verified" {
                ui.label_fmt(format_args!("Verified {}", job.target), Label::BODY);
            } else {
                ui.label(job.label, Label::BODY);
            }
            if !job.error.is_empty() {
                ui.label(&job.error, Label::CAPTION.wrap().grow());
            }
        }
        if let Some(status) = &row.maintenance.update {
            if job.is_none() && status.state.as_ref() == "failed" {
                ui.label("Update failed", Label::BODY);
                if !status.error.is_empty() {
                    ui.label(&status.error, Label::CAPTION.wrap().grow());
                }
            }
            if status.state.as_ref() == "app" {
                ui.label(
                    "Check for updates in the Agentpack menu",
                    Label::CAPTION.wrap().grow(),
                );
            } else if can_write
                && !active
                && ui
                    .button("update-machine", "Update Agentpack", &Button::DEFAULT)
                    .clicked
            {
                self.jobs.insert(node.clone(), Job::new());
                self.action = Some(MachineAction::Update(node.clone()));
            }
        }
        let Some(worktrees) = &row.maintenance.worktrees else {
            return next;
        };
        ui.label("Worktrees", Label::TITLE);
        if !worktrees.git {
            ui.label("Git is unavailable on this machine", Label::BODY);
            return next;
        }
        if worktrees.worktrees.is_empty() {
            ui.label("No worktrees", Label::CAPTION);
        }
        let controls = can_write && self.worktree_busy.is_none();
        if self.worktree_busy.as_ref() == Some(node) {
            ui.label("Updating worktrees…", Label::CAPTION);
        }
        if controls
            && worktrees
                .worktrees
                .iter()
                .any(|row| row.idle && removable(row))
            && ui
                .button("clean-worktrees", "Clean up…", &Button::DEFAULT)
                .clicked
        {
            self.confirmed = Some(MachineAction::Worktrees(
                node.clone(),
                WorktreeAction::Clean,
            ));
        }
        for tree in &worktrees.worktrees {
            ui.id(key_of(0, &tree.path), |ui| {
                ui.label(
                    if tree.branch.is_empty() {
                        &tree.path
                    } else {
                        &tree.branch
                    },
                    Label::BODY.wrap().grow(),
                );
                ui.label_fmt(
                    format_args!("{:.1} MiB", tree.size as f64 / (1 << 20) as f64),
                    Label::CAPTION,
                );
                if tree.running > 0 {
                    ui.label("Running", Label::CAPTION);
                }
                if tree.parked {
                    ui.label("Parked", Label::CAPTION);
                }
                if !tree.error.is_empty() {
                    ui.label(&tree.error, Label::CAPTION.wrap().grow());
                }
                ui.row(Node::row().gap(8.0).wrap(), |ui| {
                    if !tree.main.is_empty()
                        && !tree.orphaned
                        && ui
                            .button("worktree-project", "Project", &Button::DEFAULT)
                            .clicked
                    {
                        next = Some(Route::Project {
                            machine: node.clone(),
                            folder: tree.main.clone(),
                            install: false,
                            find: None,
                        });
                    }
                    if controls
                        && tree.unpushed > 0
                        && !tree.merged
                        && !tree.orphaned
                        && !tree.parked
                        && ui
                            .button("worktree-push", "Push branch", &Button::DEFAULT)
                            .clicked
                    {
                        self.queue(node.clone(), WorktreeAction::Push(tree.path.clone()));
                    }
                    if controls
                        && removable(tree)
                        && ui
                            .button("worktree-remove", "Remove…", &Button::DEFAULT)
                            .clicked
                    {
                        self.confirmed = Some(MachineAction::Worktrees(
                            node.clone(),
                            WorktreeAction::Remove {
                                path: tree.path.clone(),
                                discard: tree.dirty != 0 || tree.untracked != 0,
                            },
                        ));
                    }
                });
            });
        }
        if let Some(settings) = &row.maintenance.settings {
            self.draw_settings(ui, node, settings, controls);
        }
        next
    }

    fn draw_settings(
        &mut self,
        ui: &mut Ui,
        node: &str,
        settings: &WorktreeSettings,
        controls: bool,
    ) {
        ui.label("Worktree folder", Label::CAPTION);
        if let Some((_, folder)) = self
            .folder
            .as_mut()
            .filter(|(target, _)| target.as_ref() == node)
        {
            if let Some(value) = ui
                .text_field(
                    "worktree-folder",
                    folder,
                    &TextField::DEFAULT.name("Worktree folder"),
                )
                .changed
            {
                folder.clear();
                folder.push_str(value);
            }
            if ui
                .button(
                    "save-worktree-folder",
                    "Save folder",
                    &Button::DEFAULT.disabled(!controls || folder.trim().is_empty()),
                )
                .clicked
            {
                let path = folder.trim().into();
                self.queue(node.into(), WorktreeAction::SetFolder(path));
                self.folder = None;
            }
        } else {
            ui.label(&settings.folder, Label::BODY.wrap().grow());
            if controls
                && ui
                    .button("change-worktree-folder", "Change folder", &Button::DEFAULT)
                    .clicked
            {
                self.folder = Some((node.into(), settings.folder.to_string()));
            }
        }
        const KEYS: [&str; 5] = ["1d", "3d", "7d", "30d", "never"];
        const OPTIONS: [Segment<'static>; 5] = [
            Segment::new("After 1 day"),
            Segment::new("After 3 days"),
            Segment::new("After 1 week"),
            Segment::new("After 1 month"),
            Segment::new("Never"),
        ];
        let selected = KEYS
            .iter()
            .position(|key| *key == settings.clean_after.as_ref());
        if controls {
            let choice = ui.dropdown(
                "worktree-cleanup",
                "Clean up idle worktrees",
                &OPTIONS,
                selected,
                &Dropdown::DEFAULT,
            );
            if let Some(pick) = choice.chosen.filter(|_| choice.response.changed) {
                self.queue(node.into(), WorktreeAction::SetCleanup(KEYS[pick]));
            }
        }
    }
}

fn removable(tree: &Worktree) -> bool {
    !tree.parked && tree.running == 0 && tree.error.is_empty()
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

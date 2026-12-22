//! An agent's triggers (wakes): what a save, a run or a deletion leaves, and the sheet that edits one.
use super::field::line;
use super::pick::{picker, Choice};
use super::{Action, Crew, WakeDraft};
use crate::kit::{self, Level, BODY, CTL, META, S, TITLE};
use app_core::readers::crew::Wake;
use pxui::ui::{key_of, Align, Justify, Node, Size};
use pxui::{Role, Ui};

const KINDS: [&str; 5] = ["build_finished", "build_needs_you", "daily", "once", "ci"];
const CHOICES: [&str; 5] = ["Build finishes", "Build needs you", "Daily", "Once", "CI"];

pub(super) fn edit(wake: &Wake) -> WakeDraft {
    WakeDraft {
        id: Some(wake.id.clone()), agent_id: wake.agent_id.clone(), thread_id: wake.thread_id.clone(), name: wake.name.to_string(),
        kind: wake.kind.clone(), spec: wake.spec.clone(), enabled: wake.enabled, rev: wake.rev,
    }
}

pub(super) fn add(agent: &str, thread: &str) -> WakeDraft {
    WakeDraft { id: None, agent_id: agent.into(), thread_id: thread.into(), name: String::new(), kind: KINDS[0].into(), spec: Default::default(), enabled: true, rev: 0 }
}

/// The wake switched the other way.
pub(super) fn toggled(wake: &Wake) -> WakeDraft { WakeDraft { enabled: !wake.enabled, ..edit(wake) } }

impl Crew {
    pub fn finish_wake_run(&mut self, run: super::WakeRun, failed: bool) {
        self.running_wake = None;
        self.retry_wake = failed.then_some(run);
    }

    pub fn wake_saved(&mut self, wake: Wake) {
        let rows = self.wakes.get_or_insert_default();
        if self.wake_draft.as_ref().is_some_and(|draft| {
            draft.agent_id == wake.agent_id && draft.id.as_ref().is_none_or(|id| id == &wake.id)
        }) {
            self.wake_draft = None;
        }
        if let Some(row) = rows.iter_mut().find(|row| row.id == wake.id) {
            *row = wake;
        } else {
            rows.push(wake);
        }
    }

    pub fn wake_deleted(&mut self, id: &str) {
        if let Some(rows) = &mut self.wakes {
            rows.retain(|row| row.id.as_ref() != id);
        }
        if self.wake_draft.as_ref().is_some_and(|draft| draft.id.as_deref() == Some(id)) {
            self.wake_draft = None;
        }
    }

    /// The sheet a trigger's menu opens.
    pub(super) fn draw_wake_editor(&mut self, ui: &mut Ui) {
        let Some(draft) = &mut self.wake_draft else { return };
        let (pick, threads) = (&mut self.pick, &self.threads);
        let (mut save, mut cancel) = (false, false);
        let title = if draft.id.is_some() { "Edit trigger" } else { "New trigger" };
        let open = kit::sheet(ui, "wake-sheet", title, 440.0, |ui| {
            ui.column(Node::column().w(Size::Grow).pad(*kit::MARGIN).gap(S[1]), |ui| {
                ui.label(title, TITLE.role(Role::Heading));
                if draft.id.is_none() {
                    let own: Vec<_> = threads.iter().filter(|row| row.members.contains(&draft.agent_id)).collect();
                    let current = own.iter().position(|row| row.id == draft.thread_id);
                    row(ui, "Thread", |ui| {
                        let chosen = picker(ui, "wake-thread", pick, "Thread", current.map_or("", |index| own[index].title()), BODY.weight(650), own.iter().map(|row| Choice::new(row.title())), current);
                        if let Some(index) = chosen { draft.thread_id = own[index].id.clone(); }
                    });
                }
                row(ui, "Name", |ui| { line(ui, "wake-name", "Wake name", "", &mut draft.name, Size::Grow, false); });
                let kind = KINDS.iter().position(|kind| *kind == draft.kind.as_ref());
                row(ui, "Trigger", |ui| {
                    let chosen = picker(ui, "wake-kind", pick, "Trigger", kind.map_or("", |index| CHOICES[index]), BODY.weight(650), CHOICES.iter().map(|name| Choice::new(name)), kind);
                    if let Some(index) = chosen { (draft.kind, draft.spec) = (KINDS[index].into(), Default::default()); }
                });
                let spec = &mut draft.spec;
                match draft.kind.as_ref() {
                    "daily" => {
                        row(ui, "Time", |ui| { line(ui, "wake-time", "Time (HH:MM)", "08:30", &mut spec.time, Size::Grow, false); });
                        row(ui, "Time zone", |ui| { line(ui, "wake-zone", "Time zone (e.g. UTC)", "UTC", &mut spec.tz, Size::Grow, false); });
                    }
                    "once" => row(ui, "Date and time", |ui| { line(ui, "wake-time", "Date and time (ISO 8601)", "2027-01-31T08:30:00Z", &mut spec.time, Size::Grow, false); }),
                    "ci" => {
                        row(ui, "Repository", |ui| { line(ui, "wake-repo", "Repository (owner/name)", "owner/name", &mut spec.repo, Size::Grow, false); });
                        row(ui, "Branch", |ui| { line(ui, "wake-branch", "Branch", "", &mut spec.branch, Size::Grow, false); });
                    }
                    _ => row(ui, "Project", |ui| { line(ui, "wake-project", "Project key (optional)", "Any project", &mut spec.project_key, Size::Grow, false); }),
                }
                ui.row(Node::row().w(Size::Grow).justify(Justify::End).gap(S[4]).padding(pxui::ui::Edges::ZERO.t(S[4])), |ui| {
                    cancel = kit::button(ui, "cancel-wake", "Cancel", Level::Edge).clicked;
                    let name = draft.name.trim();
                    save = kit::button_sized(ui, "save-wake", "Save", Level::Primary, 0.0, name.is_empty() || name.len() > 160).clicked;
                });
            });
        });
        if save { self.action = Some(Action::SaveWake(draft.clone())); }
        if cancel || !open { self.wake_draft = None; }
    }
}

fn row(ui: &mut Ui, label: &str, mut f: impl FnMut(&mut Ui)) {
    ui.id(key_of(0, label), |ui| { ui.row(Node::row().w(Size::Grow).min_h(*CTL).gap(S[2]).align(Align::Center), |ui| {
        ui.label(label, META.w_px(100.0));
        ui.column(Node::column().w(Size::Grow), |ui| f(ui));
    }); });
}

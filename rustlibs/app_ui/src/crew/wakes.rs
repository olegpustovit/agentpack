use super::{Action, Crew, WakeDraft, edit_field};
use pxui::ui::{Node, Segment, key_of};
use pxui::{Button, Dropdown, Label, Ui};

const KINDS: [&str; 5] = ["build_finished", "build_needs_you", "daily", "once", "ci"];
const CHOICES: [Segment<'static>; 5] = [
    Segment::new("Build finishes"),
    Segment::new("Build needs you"),
    Segment::new("Daily"),
    Segment::new("Once"),
    Segment::new("CI"),
];

impl Crew {
    pub fn finish_wake_run(&mut self, run: super::WakeRun, failed: bool) {
        self.running_wake = None;
        self.retry_wake = failed.then_some(run);
    }

    pub fn wake_saved(&mut self, wake: app_core::readers::crew::Wake) {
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
        if self
            .wake_draft
            .as_ref()
            .is_some_and(|draft| draft.id.as_deref() == Some(id))
        {
            self.wake_draft = None;
        }
    }

    pub(super) fn draw_wakes(&mut self, ui: &mut Ui, agent: &str) {
        let Some(wakes) = &self.wakes else { return };
        ui.label("Wakes", Label::TITLE);
        for wake in wakes.iter().filter(|row| row.agent_id.as_ref() == agent) {
            ui.id(key_of(0, &wake.id), |ui| {
                ui.row(Node::row().gap(8.0).wrap(), |ui| {
                    ui.label(&wake.name, Label::BODY);
                    ui.label(
                        if wake.enabled { "Enabled" } else { "Paused" },
                        Label::CAPTION,
                    );
                    if let Some(next) = &wake.next_due {
                        ui.label(next, Label::CAPTION);
                    }
                    if let Some((_, since)) = self.running_wake.as_ref().filter(|(id, _)| id == &wake.id) {
                        crate::chat::working(ui, *since, "Running trigger");
                    }
                    let retry = self.retry_wake.as_ref().filter(|run| run.id == wake.id);
                    if ui.button("run-wake", if retry.is_some() { "Retry run" } else { "Run now" },
                        &Button::DEFAULT.disabled(self.running_wake.is_some())).clicked
                    {
                        let run = retry.cloned().unwrap_or_else(|| super::WakeRun::new(wake.id.clone()));
                        self.running_wake = Some((wake.id.clone(), ui.now()));
                        self.action = Some(Action::RunWake(run));
                    }
                    if ui
                        .button("edit-wake", "Edit wake", &Button::DEFAULT)
                        .clicked
                    {
                        self.wake_draft = Some(WakeDraft {
                            id: Some(wake.id.clone()),
                            agent_id: wake.agent_id.clone(),
                            thread_id: wake.thread_id.clone(),
                            name: wake.name.to_string(),
                            kind: wake.kind.clone(),
                            spec: wake.spec.clone(),
                            enabled: wake.enabled,
                            rev: wake.rev,
                        });
                    }
                    if ui
                        .button("delete-wake", "Delete wake…", &Button::DEFAULT)
                        .clicked
                    {
                        self.delete_wake = Some((wake.id.clone(), wake.rev));
                    }
                });
            });
        }
        let threads = self
            .threads
            .iter()
            .filter(|row| row.members.iter().any(|id| id.as_ref() == agent));
        if let Some(thread) = threads.clone().next() {
            if ui.button("add-wake", "Add wake", &Button::DEFAULT).clicked {
                self.wake_draft = Some(WakeDraft {
                    id: None,
                    agent_id: Box::from(agent),
                    thread_id: thread.id.clone(),
                    name: String::new(),
                    kind: KINDS[0].into(),
                    spec: Default::default(),
                    enabled: true,
                    rev: 0,
                });
            }
        }
        let Some(draft) = &mut self.wake_draft else {
            return;
        };
        if draft.id.is_none() {
            ui.label("Thread", Label::BODY);
            ui.row(Node::row().gap(8.0).wrap(), |ui| {
                for thread in threads.clone() {
                    if ui
                        .button(
                            key_of(0, &thread.id),
                            thread.title(),
                            &Button::DEFAULT.selected(draft.thread_id == thread.id),
                        )
                        .clicked
                    {
                        draft.thread_id = thread.id.clone();
                    }
                }
            });
        }
        edit_field(ui, "wake-name", "Wake name", &mut draft.name);
        let choice = ui.dropdown(
            "wake-kind",
            "Trigger",
            &CHOICES,
            KINDS.iter().position(|kind| *kind == draft.kind.as_ref()),
            &Dropdown::DEFAULT,
        );
        if let Some(index) = choice.chosen.filter(|_| choice.response.changed) {
            draft.kind = KINDS[index].into();
            draft.spec = Default::default();
        }
        match draft.kind.as_ref() {
            "daily" => {
                edit_field(ui, "wake-time", "Time (HH:MM)", &mut draft.spec.time);
                edit_field(ui, "wake-zone", "Time zone (e.g. UTC)", &mut draft.spec.tz);
            }
            "once" => edit_field(
                ui,
                "wake-time",
                "Date and time (ISO 8601)",
                &mut draft.spec.time,
            ),
            "ci" => {
                edit_field(
                    ui,
                    "wake-repo",
                    "Repository (owner/name)",
                    &mut draft.spec.repo,
                );
                edit_field(ui, "wake-branch", "Branch", &mut draft.spec.branch);
            }
            _ => edit_field(
                ui,
                "wake-project",
                "Project key (optional)",
                &mut draft.spec.project_key,
            ),
        }
        if ui
            .button(
                "wake-toggle",
                if draft.enabled { "Pause" } else { "Enable" },
                &Button::DEFAULT,
            )
            .clicked
        {
            draft.enabled = !draft.enabled;
        }
        let name = draft.name.trim();
        if ui
            .button(
                "save-wake",
                "Save wake",
                &Button::DEFAULT.disabled(name.is_empty() || name.len() > 160),
            )
            .clicked
        {
            self.action = Some(Action::SaveWake(draft.clone()));
        }
        if ui
            .button("cancel-wake", "Cancel wake edit", &Button::DEFAULT)
            .clicked
        {
            self.wake_draft = None;
        }
    }
}

use app_core::store::Chat;
use pxui::{
    ext,
    ui::{Node, Overlay},
    AreaCallbacks, Button, Dialog, DialogButton, Image, ImageStyle, KeyCode, Label, Mods, TextArea,
    TextField, Ui,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    Inspector,
    QuickLook,
    Goal,
}

const DONE: [DialogButton; 1] = [DialogButton::new("Done").cancel()];
const GOAL: [DialogButton; 2] = [
    DialogButton::new("Cancel").cancel(),
    DialogButton::new("Save").primary(),
];

pub(super) fn inspector(ui: &mut Ui, chat: &Chat, revision: u64) -> bool {
    let mut close = false;
    ui.panel(
        "inspector",
        &Overlay::DEFAULT.name("Inspector").w_px(290.0).padding(14.0),
        |ui| {
            ui.view_of("readouts", &revision, |ui| {
                ui.label("Inspector", Label::TITLE);
                ext::inspector_readout(
                    ui,
                    None,
                    "context",
                    "Context",
                    chat.context.as_deref().unwrap_or("—"),
                );
                if let Some(detail) = &chat.context_detail {
                    ui.label(detail, Label::CAPTION.wrap().grow());
                }
                ext::inspector_readout(
                    ui,
                    None,
                    "cost",
                    "Cost",
                    chat.cost.as_deref().unwrap_or("—"),
                );
                ext::inspector_readout(
                    ui,
                    None,
                    "session",
                    "Agent session ID",
                    chat.agent_session_id.as_deref().unwrap_or("—"),
                );
                if let Some(plan) = chat
                    .items
                    .iter()
                    .rfind(|row| row.kind.as_ref() == "plan")
                    .and_then(|row| row.text.as_deref())
                {
                    ext::inspector_message(ui, "plan", "Plan");
                    ui.label(plan, super::rows::BODY);
                }
            });
            close = ext::inspector_button(ui, "hide", "Hide details");
        },
    );
    close || ui.key_pressed(KeyCode::Escape, Mods::NONE)
}

pub(super) fn quick_look(ui: &mut Ui, image: Option<&Image>) -> bool {
    let size = ui.view_size();
    let response = ui.modal(
        "quick-look",
        &Overlay::DEFAULT
            .name("Attached image")
            .w_px((size.width * 0.9).min(960.0))
            .h_px(size.height * 0.85),
        |ui| {
            if let Some(image) = image {
                let _ = ui.image("image", "Attached image", image, &ImageStyle::DEFAULT);
            } else {
                ui.label("Attached image", Label::BODY);
            }
        },
    );
    !response.open
        || ui.key_pressed(KeyCode::Escape, Mods::NONE)
        || ui.key_pressed(KeyCode::Space, Mods::NONE)
}

#[derive(Default)]
pub(super) struct Goal {
    objective: String,
    checks: String,
    limits: [String; 4],
    saved: Option<Box<str>>,
    state: Option<GoalState>,
    history: Vec<GoalState>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GoalState {
    Active,
    Paused,
    Met,
    Cleared,
}

#[derive(Clone, Copy, Debug)]
pub enum GoalAction {
    Save,
    Pause,
    Resume,
    Clear,
    Done,
}

impl Goal {
    pub(super) fn header(&self, ui: &mut Ui, enabled: bool) -> Option<GoalAction> {
        let saved = self.saved.as_deref()?;
        let mut action = None;
        ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| {
            ui.label(saved, Label::BODY);
            let (label, event) = match self.state {
                Some(GoalState::Active) => ("Pause", GoalAction::Pause),
                Some(GoalState::Paused) => ("Resume", GoalAction::Resume),
                _ => return,
            };
            if ui
                .button("goal-state", label, &Button::DEFAULT.disabled(!enabled))
                .clicked
            {
                action = Some(event);
            }
            if ui
                .button("goal-clear", "Clear", &Button::DEFAULT.disabled(!enabled))
                .clicked
            {
                action = Some(GoalAction::Clear);
            }
        });
        action
    }

    pub(super) fn draw(&mut self, ui: &mut Ui) -> Option<GoalAction> {
        let title = if self.saved.is_some() {
            "Edit goal"
        } else {
            "Set a goal"
        };
        let if_new = [DONE[0], DialogButton::new("Start").primary()];
        let mut buttons = if self.saved.is_some() { GOAL } else { if_new };
        let valid = !self.objective.trim().is_empty()
            && self
                .limits
                .iter()
                .all(|n| n.trim().is_empty() || positive(n).is_some());
        buttons[1] = buttons[1].disabled(!valid);
        let response = ui.dialog("goal-sheet", title, &buttons, &Dialog::DEFAULT, &mut |ui| {
            ui.label("Objective", Label::BODY);
            area(ui, "objective", "Objective", &mut self.objective);
            ui.label("Done when", Label::BODY);
            area(ui, "checks", "Done when", &mut self.checks);
            for (i, label) in ["Minutes", "Turns", "Cost (USD)", "Tokens"]
                .iter()
                .enumerate()
            {
                ui.id(i as u64, |ui| {
                    ui.label(label, Label::CAPTION);
                    let field =
                        ui.text_field("limit", &self.limits[i], &TextField::DEFAULT.name(label));
                    if let Some(text) = field.changed {
                        self.limits[i].clear();
                        self.limits[i].push_str(text);
                    }
                });
            }
        });
        match response.chosen {
            Some(0) => Some(GoalAction::Done),
            Some(1)
                if !self.objective.trim().is_empty()
                    && self
                        .limits
                        .iter()
                        .all(|n| n.trim().is_empty() || positive(n).is_some()) =>
            {
                Some(GoalAction::Save)
            }
            _ if response.dismissed => Some(GoalAction::Done),
            _ => None,
        }
    }

    pub(super) fn apply(&mut self, action: GoalAction) {
        let state = match action {
            GoalAction::Save => {
                self.saved = Some(self.objective.trim().into());
                self.state.unwrap_or(GoalState::Active)
            }
            GoalAction::Pause => GoalState::Paused,
            GoalAction::Resume => GoalState::Active,
            GoalAction::Clear => {
                self.saved = None;
                self.objective.clear();
                self.checks.clear();
                for limit in &mut self.limits {
                    limit.clear();
                }
                GoalState::Cleared
            }
            GoalAction::Done => return,
        };
        record(&mut self.history, state);
        self.state = Some(state);
    }
}

fn area(ui: &mut Ui, key: &'static str, label: &'static str, value: &mut String) {
    let response = ui.text_area(
        key,
        value,
        Node::DEFAULT.w(pxui::Size::Grow).h_px(54.0),
        &TextArea::DEFAULT.wrap(true).name(label),
        &AreaCallbacks::DEFAULT,
    );
    if let Some(text) = response.changed {
        value.clear();
        value.push_str(text);
    }
}

fn positive(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
}

fn record(history: &mut Vec<GoalState>, state: GoalState) {
    if state == GoalState::Active && history.last() == Some(&GoalState::Met) {
        history.pop();
    }
    if history.last() != Some(&state) {
        history.push(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_lines_retain_pause_and_resume_and_drop_intermediate_met() {
        let mut history = Vec::new();
        for state in [
            GoalState::Active,
            GoalState::Met,
            GoalState::Active,
            GoalState::Met,
        ] {
            record(&mut history, state);
        }
        assert_eq!(history, [GoalState::Active, GoalState::Met]);
        history.clear();
        for state in [GoalState::Active, GoalState::Paused, GoalState::Active] {
            record(&mut history, state);
        }
        assert_eq!(
            history,
            [GoalState::Active, GoalState::Paused, GoalState::Active]
        );
    }

    #[test]
    fn limits_accept_only_positive_finite_numbers() {
        assert_eq!(positive(" 1.5 "), Some(1.5));
        for value in ["", "NaN", "inf", "-3", "0"] {
            assert_eq!(positive(value), None);
        }
    }
}

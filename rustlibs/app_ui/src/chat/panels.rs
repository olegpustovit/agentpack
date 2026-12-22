use app_core::chat_controls::GoalChange;
use app_core::conversation::{Goal as SavedGoal, GoalLimits};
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

#[derive(Default, Hash)]
pub struct Inspection<'a> {
    pub context: Option<&'a str>,
    pub context_detail: Option<&'a str>,
    pub cost: Option<&'a str>,
    pub agent_session_id: Option<&'a str>,
    pub plan: Option<&'a str>,
    pub pending: bool,
    pub failed: Option<&'a str>,
}

pub fn inspector(ui: &mut Ui, details: Inspection<'_>) -> bool {
    let mut close = false;
    ui.panel(
        "inspector",
        &Overlay::DEFAULT.name("Inspector").w_px(290.0).padding(14.0),
        |ui| {
            ui.view_of("readouts", &details, |ui| {
                ui.label("Inspector", Label::TITLE);
                ext::inspector_readout(
                    ui,
                    None,
                    "context",
                    "Context",
                    details.context.unwrap_or("—"),
                );
                if let Some(detail) = details.context_detail {
                    ui.label(detail, Label::CAPTION.wrap().grow());
                }
                ext::inspector_readout(ui, None, "cost", "Cost", details.cost.unwrap_or("—"));
                ext::inspector_readout(
                    ui,
                    None,
                    "session",
                    "Agent session ID",
                    details.agent_session_id.unwrap_or("—"),
                );
                if let Some(plan) = details.plan {
                    ext::inspector_message(ui, "plan", "Plan");
                    ui.label(plan, super::rows::BODY);
                }
                if details.pending {
                    ui.label("Working", Label::CAPTION);
                }
                if let Some(label) = details.failed {
                    ui.label(label, Label::CAPTION);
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
pub struct Goal {
    objective: String,
    checks: String,
    limits: [String; 4],
    saved: Option<Box<str>>,
    #[cfg(any(test, feature = "fixtures"))]
    state: Option<GoalState>,
    #[cfg(any(test, feature = "fixtures"))]
    history: Vec<GoalState>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GoalState {
    Active,
    Paused,
    #[cfg(any(test, feature = "fixtures"))]
    Met,
    #[cfg(any(test, feature = "fixtures"))]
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
    #[cfg(any(test, feature = "fixtures"))]
    pub(super) fn header(&self, ui: &mut Ui, enabled: bool) -> Option<GoalAction> {
        goal_header(ui, self.saved.as_deref()?, self.state, enabled)
    }

    pub fn begin(&mut self, goal: Option<&SavedGoal>) {
        *self = Self::default();
        let Some(goal) = goal.filter(|goal| !matches!(goal.state.as_ref(), "cleared" | "met"))
        else {
            return;
        };
        self.saved = Some(goal.objective.clone());
        self.objective = goal.objective.to_string();
        self.checks = goal.checks.to_string();
        let limits = &goal.limits;
        self.limits = [
            limits.minutes.map(|n| n.to_string()),
            limits.turns.map(|n| n.to_string()),
            limits.cost_usd.map(|n| n.to_string()),
            limits.tokens.map(|n| n.to_string()),
        ]
        .map(Option::unwrap_or_default);
    }

    pub fn change(&self, action: GoalAction) -> Option<GoalChange> {
        Some(match action {
            GoalAction::Save if self.valid() => GoalChange::Save {
                edit: self.saved.is_some(),
                objective: self.objective.trim().into(),
                checks: self.checks.trim().into(),
                limits: GoalLimits {
                    minutes: positive(&self.limits[0]),
                    turns: integer_limit(&self.limits[1]),
                    cost_usd: positive(&self.limits[2]),
                    tokens: integer_limit(&self.limits[3]),
                },
            },
            GoalAction::Pause => GoalChange::Pause,
            GoalAction::Resume => GoalChange::Resume,
            GoalAction::Clear => GoalChange::Clear,
            _ => return None,
        })
    }

    fn valid(&self) -> bool {
        !self.objective.trim().is_empty()
            && self.limits.iter().enumerate().all(|(i, value)| {
                value.trim().is_empty()
                    || if i % 2 == 0 {
                        positive(value).is_some()
                    } else {
                        integer_limit(value).is_some()
                    }
            })
    }

    pub fn draw(&mut self, ui: &mut Ui) -> Option<GoalAction> {
        let title = if self.saved.is_some() {
            "Edit goal"
        } else {
            "Set a goal"
        };
        let if_new = [DONE[0], DialogButton::new("Start").primary()];
        let mut buttons = if self.saved.is_some() { GOAL } else { if_new };
        buttons[1] = buttons[1].disabled(!self.valid());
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
            Some(1) if self.valid() => Some(GoalAction::Save),
            _ if response.dismissed => Some(GoalAction::Done),
            _ => None,
        }
    }

    #[cfg(any(test, feature = "fixtures"))]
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

pub fn live_goal_header(ui: &mut Ui, goal: &SavedGoal, enabled: bool) -> Option<GoalAction> {
    let state = match goal.state.as_ref() {
        "active" => Some(GoalState::Active),
        "paused" | "blocked" => Some(GoalState::Paused),
        "cleared" => return None,
        _ => None,
    };
    goal_header(ui, &goal.objective, state, enabled)
}

fn goal_header(
    ui: &mut Ui,
    saved: &str,
    state: Option<GoalState>,
    enabled: bool,
) -> Option<GoalAction> {
    let mut action = None;
    ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| {
        ui.label(saved, Label::BODY);
        let (label, event) = match state {
            Some(GoalState::Active) => ("Pause", GoalAction::Pause),
            Some(GoalState::Paused) => ("Resume", GoalAction::Resume),
            _ => ("", GoalAction::Done),
        };
        if !label.is_empty()
            && ui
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

fn integer_limit(text: &str) -> Option<i64> {
    text.trim().parse::<i64>().ok().filter(|&n| n > 0)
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

#[cfg(any(test, feature = "fixtures"))]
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
    fn replicated_goal_edits_preserve_checks_and_integer_limits() {
        let mut form = Goal::default();
        let saved = SavedGoal {
            objective: "Ship the fix".into(),
            checks: "Tests pass".into(),
            limits: GoalLimits {
                turns: Some(3),
                cost_usd: Some(1.5),
                ..GoalLimits::default()
            },
            state: "paused".into(),
        };
        form.begin(Some(&saved));
        let Some(GoalChange::Save {
            edit,
            objective,
            checks,
            limits,
        }) = form.change(GoalAction::Save)
        else {
            panic!("expected edit")
        };
        assert!(edit);
        assert_eq!(objective, saved.objective);
        assert_eq!(checks, saved.checks);
        assert_eq!(limits.turns, Some(3));
        form.limits[1] = "1.5".into();
        assert!(form.change(GoalAction::Save).is_none());
    }

    #[test]
    fn limits_accept_only_positive_finite_numbers() {
        assert_eq!(positive(" 1.5 "), Some(1.5));
        for value in ["", "NaN", "inf", "-3", "0"] {
            assert_eq!(positive(value), None);
        }
    }
}

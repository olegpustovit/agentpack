//! The goal and plan line over the composer, the goal sheet, and the changed files in the details panel (web "goal-sheet.tsx", "goal-editor.tsx", "conversation-inspector.tsx").
use super::composer::small;
use crate::kit::{self, CTL, META, S, TEXT};
use crate::shell::session_tools::{more_button, section_text};
use app_core::chat_controls::GoalChange;
use app_core::conversation::{Goal as SavedGoal, GoalLimits, PlanStep, StepState};
use app_core::review::DiffFile;
use pxui::ui::{Edges, MenuItem, Node, Size};
use pxui::{Image, ImageStyle, KeyCode, Label, Mods, Pressable, Rect, Ui};
use pxui::ui::Overlay;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Panel {
    QuickLook,
    Goal,
}

/// The widest a picture opens, in points; the transcript loads it as sharp, so that it opens at its full size at once.
pub(super) const PICTURE: f32 = 960.0;

/// A picture at its own size over the scrim, made smaller where the window has no room for it (web "quick-look.tsx").
pub(super) fn quick_look(ui: &mut Ui, image: Option<&Image>) -> bool {
    let size = ui.view_size();
    let (w, h) = image.map_or((160.0, *CTL), |image| (image.width.max(1) as f32, image.height.max(1) as f32));
    let scale = ((size.width * 0.9).min(PICTURE) / w).min(size.height * 0.85 / h).min(1.0);
    let (w, h) = ((w * scale).round(), (h * scale).round());
    let response = kit::modal(ui, "quick-look", &Overlay::DEFAULT.name("Attached image").w_px(w).padding(0.0), |ui| {
        // Sized by hand: a dialog is as high as what it holds, and an image that grows holds nothing.
        let picture = ui.column(kit::FIT.w_px(w).h_px(h), |ui| if image.is_none() { ui.label("Attached image", Label::BODY); });
        if let Some(image) = image.copied() {
            ui.set_role(&picture, pxui::Role::Image, pxui::A11yStates::NONE);
            ui.a11y_name(&picture, "Attached image");
            ui.canvas(&picture, move |paint, rect| { let _ = paint.image(rect, &image, &ImageStyle::DEFAULT); });
        }
    });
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
    limited: bool,
    grab: bool,
    /// The line shows its details.
    open: bool,
    menu: Option<Rect>,
}

#[derive(Clone, Copy, Debug)]
pub enum GoalAction {
    Save,
    Pause,
    Resume,
    Clear,
    Edit,
    Done,
    /// The line or the sheet opened a part of itself.
    Redraw,
}

impl Goal {
    pub fn begin(&mut self, goal: Option<&SavedGoal>) {
        *self = Self { grab: true, open: self.open, ..Self::default() };
        let Some(goal) = goal.filter(|goal| !matches!(goal.state.as_ref(), "cleared" | "met")) else { return };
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
        self.limited = self.limits.iter().any(|limit| !limit.is_empty());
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
        let title = if self.saved.is_some() { "Edit goal" } else { "Set a goal" };
        let valid = self.valid();
        let mut action = None;
        let field = |ui: &mut Ui, label: &str, f: &mut dyn FnMut(&mut Ui)| {
            ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                ui.label(label, *META);
                f(ui);
            });
        };
        let open = kit::sheet(ui, "goal-sheet", title, 520.0, |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                ui.label(title, kit::TITLE.role(pxui::Role::Heading));
                ui.label("The agent keeps working, turn after turn, until the goal is met. Pause or clear it any time.", META.wrap().grow());
            });
            ui.column(Node::column().w(Size::Grow).gap(S[4]), |ui| {
                field(ui, "Objective", &mut |ui| {
                    if let Some(text) = super::area(ui, "objective", "Objective", "", &self.objective, 3.0, std::mem::take(&mut self.grab)) { self.objective = text; }
                });
                field(ui, "Done when", &mut |ui| {
                    if let Some(text) = super::area(ui, "checks", "Done when", "go test ./... passes; the PR description is updated", &self.checks, 2.0, false) { self.checks = text; }
                });
                ui.column(Node::column().w(Size::Grow).gap(S[2]), |ui| {
                    if crate::settings::ledger::disclosure(ui, "limits", "Optional limits", self.limited) {
                        self.limited = !self.limited;
                        action = Some(GoalAction::Redraw);
                    }
                    if !self.limited { return; }
                    for (row, names) in [["Minutes", "Turns"], ["Cost (USD)", "Tokens"]].into_iter().enumerate() {
                        ui.id(row as u64, |ui| { ui.row(Node::row().w(Size::Grow).gap(S[2]), |ui| {
                            for (column, name) in names.into_iter().enumerate() {
                                let limit = &mut self.limits[row * 2 + column];
                                ui.id(column as u64, |ui| field(ui, name, &mut |ui| {
                                    if let Some(text) = kit::field(ui, "limit", limit, &kit::Field { name, ..Default::default() }).changed { *limit = text; }
                                }));
                            }
                        }); });
                    }
                });
                match kit::sheet_actions(ui, if self.saved.is_some() { "Save" } else { "Start" }, !valid) {
                    kit::Answer::Open => {}
                    kit::Answer::Cancelled => action = Some(GoalAction::Done),
                    kit::Answer::Confirmed => action = Some(GoalAction::Save),
                }
            });
        });
        if open { action } else { Some(GoalAction::Done) }
    }

    /// The goal's line, or the plan's while there is no goal; "now" is Unix time in milliseconds.
    pub fn line(&mut self, ui: &mut Ui, goal: Option<&SavedGoal>, plan: &[PlanStep], editable: bool, now: i64) -> Option<GoalAction> {
        let goal = goal.filter(|goal| &*goal.state != "cleared");
        if goal.is_none() && plan.is_empty() { return None; }
        let mut action = None;
        let done = plan.iter().filter(|step| step.state == StepState::Completed).count();
        super::column(ui, "goal", Edges::ZERO, |ui| {
            ui.row(Node::row().w(Size::Grow).min_h(*CTL).align(pxui::ui::Align::Center).gap(S[4]), |ui| {
                let line = kit::press(ui, "goal-details", if goal.is_some() { "Goal" } else { "Plan" }, Node::row().w(Size::Grow).min_h(*CTL).align(pxui::ui::Align::Center).gap(S[2]), &Pressable::DEFAULT, |ui, _| {
                    if let Some(goal) = goal {
                        if let Some(words) = state_words(goal, now) { ui.label(&words, META.weight(500).color(if matches!(&*goal.state, "met" | "paused") { kit::TEXT2 } else { TEXT })); }
                        ui.label(&goal.objective, META.grow().ellipsis());
                        if !plan.is_empty() { ui.label_fmt(format_args!("{done} of {}", plan.len()), *META); }
                    } else {
                        ui.label_fmt(format_args!("Plan {done} of {}", plan.len()), META.weight(600).color(TEXT));
                        let step = [StepState::Active, StepState::Pending].iter().find_map(|state| plan.iter().find(|step| step.state == *state)).or(plan.last());
                        ui.label(step.map_or("", |step| &step.text), META.grow().ellipsis());
                    }
                });
                kit::expandable(ui, &line.handle, self.open);
                if line.clicked {
                    self.open = !self.open;
                    action = Some(GoalAction::Redraw);
                }
                let Some(goal) = goal.filter(|_| editable) else { return };
                if matches!(&*goal.state, "paused" | "blocked") && small(ui, "goal-resume", "Resume").clicked { action = Some(GoalAction::Resume); }
                let more = kit::press(ui, "goal-actions", "Goal actions", kit::FIT.h_px(*CTL).align(pxui::ui::Align::Center), &Pressable::DEFAULT, |ui, _| { ui.label("More", META.weight(600).color(TEXT)); });
                if more.clicked {
                    self.menu = if self.menu.is_some() { None } else { Some(ui.rect(&more.handle)) };
                    action = Some(GoalAction::Redraw);
                }
            });
            if !self.open { return; }
            if let Some(goal) = goal {
                ui.column(Node::column().w(Size::Grow).pad_y(S[2]).gap(S[1]), |ui| {
                    ui.label(&goal.objective, META.color(TEXT).wrap().grow());
                    if !goal.checks.is_empty() { ui.label_fmt(format_args!("Done when: {}", goal.checks), META.wrap().grow()); }
                    if !goal.last_reason.is_empty() { ui.label_fmt(format_args!("Last check: {}", goal.last_reason), META.wrap().grow()); }
                    ui.label(&facts(goal, now), META.wrap().grow());
                });
            }
            if !plan.is_empty() {
                ui.column(Node::column().w(Size::Grow).pad_y(S[1]), |ui| {
                    for (i, step) in plan.iter().enumerate() {
                        let (word, label) = match step.state {
                            StepState::Completed => ("Completed", *META),
                            StepState::Active => ("In progress", META.weight(500).color(TEXT)),
                            StepState::Pending => ("Pending", *META),
                        };
                        ui.id(i as u64, |ui| {
                            let row = ui.row(Node::row().w(Size::Grow).min_h(*kit::ROW).align(pxui::ui::Align::Center).role(pxui::Role::ListItem), |ui| {
                                let text = ui.label(&step.text, label.wrap().grow());
                                if step.state == StepState::Completed {
                                    let span = pxui::TextSpan::new(0, step.text.len() as u32).strikethrough();
                                    let _ = ui.text_line_box(&text, &step.text, label.wrap(), &[span]);
                                }
                            });
                            ui.a11y_name(&row, &format!("{word}: {}", step.text));
                        });
                    }
                });
            }
        });
        if let (Some(anchor), Some(goal)) = (self.menu, goal) {
            let active = &*goal.state == "active";
            let edit = MenuItem::new(if &*goal.state == "limited" { "Raise limit…" } else { "Edit…" });
            let items = [MenuItem::new("Pause"), edit, MenuItem::new("Clear")];
            let menu = kit::menu_under(ui, "goal-menu", anchor, true, "Goal actions", &items[usize::from(!active)..]);
            if menu.dismissed || menu.chosen.is_some() {
                self.menu = None;
                action.get_or_insert(GoalAction::Redraw);
            }
            if let Some(chosen) = menu.chosen { action = Some([GoalAction::Pause, GoalAction::Edit, GoalAction::Clear][chosen + usize::from(!active)]); }
        }
        action
    }
}

// What stopped a parked goal comes first, because that is what one acts on.
fn state_words(goal: &SavedGoal, now: i64) -> Option<String> {
    let reason = |words: &str| if goal.last_reason.is_empty() { words.into() } else { format!("{words} · {}", goal.last_reason) };
    Some(match &*goal.state {
        "paused" => reason("Goal paused"),
        "blocked" if &*goal.last_reason == "sign-in required" => "Goal blocked · sign-in required".into(),
        "blocked" => "Goal blocked".into(),
        "limited" => reason("Goal limit reached"),
        "met" => format!("Goal met in {}", minutes(elapsed(goal, now))),
        _ => return None,
    })
}

fn elapsed(goal: &SavedGoal, now: i64) -> i64 {
    goal.active_ms + if &*goal.state == "active" && goal.resumed_at > 0 { (now - goal.resumed_at).max(0) } else { 0 }
}

fn minutes(ms: i64) -> String {
    match (ms / 3_600_000, ms % 3_600_000 / 60_000) {
        (0, 0) => "<1 min".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn facts(goal: &SavedGoal, now: i64) -> String {
    use std::fmt::Write;
    let mut text = minutes(elapsed(goal, now)) + " active";
    if goal.turns > 0 { let _ = write!(text, " · {} turns", goal.turns); }
    let limits = &goal.limits;
    if let Some(cost) = limits.cost_usd { let _ = write!(text, " · limit {}{cost}", '$'); }
    if let Some(minutes) = limits.minutes { let _ = write!(text, " · limit {minutes} minutes"); }
    if let Some(tokens) = limits.tokens { let _ = write!(text, " · limit {tokens} tokens"); }
    if let Some(turns) = limits.turns { let _ = write!(text, " · limit {turns} turns"); }
    text
}

/// The changed files of the details panel, with the last turn's Revert.
#[derive(Default)]
pub struct Changes {
    menu: Option<Rect>,
    confirm: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum ChangesAction {
    Open(usize),
    Revert(usize),
    Redraw,
}

impl Changes {
    pub fn draw(&mut self, ui: &mut Ui, files: &[DiffFile], editable: bool) -> Option<ChangesAction> {
        if files.is_empty() { return None; }
        let (mut action, mut more) = (None, None);
        let last = files.iter().flat_map(|file| &file.lines).map(|line| line.turn).max().unwrap_or_default();
        section_text(ui, "changes", &format!("Changes · {}", files.len()), |ui| {
            if last == 0 || !editable { return; }
            more = more_button(ui, "changes-actions", "Changes actions");
        }, |ui| {
            ui.column(Node::column().w(Size::Grow).margin(Edges::ZERO.l(-S[1]).r(-S[1])), |ui| {
                for (i, file) in files.iter().enumerate() {
                    let row = kit::press(ui, i as u64, &file.path, Node::row().w(Size::Grow).min_h(*CTL).pad_x(S[1]).align(pxui::ui::Align::Center).gap(S[1]), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| {
                        let (add, del) = file.summary.split_once(' ').unwrap_or((&file.summary, ""));
                        ui.label(&file.name, META.color(TEXT));
                        // The folder is context: cut from the start, because its end tells more.
                        ui.label(&file.folder, META.grow().ellipsis_head());
                        ui.row(kit::FIT.gap(3.0), |ui| {
                            ui.label(add, *META);
                            ui.label(del, META.color(kit::DANGER));
                        });
                    });
                    if row.clicked { action = Some(ChangesAction::Open(i)); }
                }
            });
        });
        if more.is_some() {
            self.menu = if self.menu.is_some() { None } else { more };
            action = Some(ChangesAction::Redraw);
        }
        if let Some(anchor) = self.menu {
            let menu = kit::menu_under(ui, "changes-menu", anchor, true, "Changes actions", &[MenuItem::new(&format!("Revert turn {last}…"))]);
            if menu.dismissed || menu.chosen.is_some() {
                self.menu = None;
                self.confirm = menu.chosen.is_some();
                action = Some(ChangesAction::Redraw);
            }
        }
        if self.confirm {
            let body = "Restores these files. If they changed since this turn, review the diff before trying again.";
            let answer = kit::confirm_with(ui, "revert", &format!("Revert turn {last}?"), body, "Revert", true, |ui| {
                ui.scroll_view("paths", Node::column().w(Size::Grow).max_h(ui.view_size().height / 4.0), |ui| {
                    for file in files.iter().filter(|file| file.lines.iter().any(|line| line.turn == last)) { ui.label(&file.path, kit::BODY.color(kit::TEXT2).wrap().grow()); }
                });
            });
            if answer != kit::Answer::Open {
                self.confirm = false;
                action = Some(if answer == kit::Answer::Confirmed { ChangesAction::Revert(last) } else { ChangesAction::Redraw });
            }
        }
        action
    }
}

fn integer_limit(text: &str) -> Option<i64> {
    text.trim().parse::<i64>().ok().filter(|&n| n > 0)
}

fn positive(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_opens_at_its_size_and_never_larger_than_its_room() {
        for (size, wanted) in [((300, 200), (300.0, 200.0)), ((3000, 1500), (960.0, 480.0))] {
            let image = Image { width: size.0, height: size.1, ..Image::default() };
            let ui = crate::doc::frames(3, &mut |ui: &mut Ui| { quick_look(ui, Some(&image)); });
            let rect = pxui::testing::find(&ui, pxui::Role::Image, "Attached image").unwrap();
            let view = ui.view_size();
            let scale = f32::min(1.0, f32::min(view.width * 0.9 / wanted.0, view.height * 0.85 / wanted.1));
            assert!((rect.w - wanted.0 * scale).abs() < 1.0 && (rect.h - wanted.1 * scale).abs() < 1.0, "{size:?}: {rect:?}");
        }
    }

    #[test]
    fn a_goal_line_says_what_stopped_it_and_counts_the_running_stretch() {
        let goal = |state: &str, reason: &str| SavedGoal { state: state.into(), last_reason: reason.into(), active_ms: 60_000 * 80, resumed_at: 60_000, ..SavedGoal::default() };
        let words = |state, reason| state_words(&goal(state, reason), 60_000 * 11);
        assert_eq!(words("active", ""), None);
        assert_eq!(words("paused", "by you").as_deref(), Some("Goal paused · by you"));
        assert_eq!(words("blocked", "tests fail").as_deref(), Some("Goal blocked"));
        assert_eq!(words("met", "").as_deref(), Some("Goal met in 1 h 20 min"));
        assert_eq!(facts(&goal("active", ""), 60_000 * 11), "1 h 30 min active");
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
            ..SavedGoal::default()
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

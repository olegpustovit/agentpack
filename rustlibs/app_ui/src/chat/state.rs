use pxui::{Label, Spinner, Ui};
#[cfg(any(test, feature = "fixtures"))]
use pxui::ui::Node;

pub fn working(ui: &mut Ui, since: f64, step: &str) {
    working_at(ui, ui.now(), since, step);
}

fn working_at(ui: &mut Ui, now: f64, since: f64, step: &str) {
    ui.spinner("working", "Working", &Spinner::DEFAULT);
    draw_step(ui, now, since, step);
}

pub(crate) fn working_detail(ui: &mut Ui, since: f64, step: &str) {
    draw_step(ui, ui.now(), since, step);
}

fn draw_step(ui: &mut Ui, now: f64, since: f64, step: &str) {
    ui.label(step, Label::CAPTION);
    let elapsed = (now - since).max(0.0) as u64;
    ui.label_digits(format_args!("{}:{:02}", elapsed / 60, elapsed % 60), Label::MONO);
    ui.repaint_after(1.0);
}

#[cfg(any(test, feature = "fixtures"))]
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum State<'a> {
    #[default]
    Idle,
    Pending,
    Working {
        since: f64,
        step: &'a str,
    },
    ReadOnly,
    NeedsUpdate,
    Exited,
}

#[cfg(any(test, feature = "fixtures"))]
impl State<'_> {
    pub(super) fn unavailable(self) -> bool {
        matches!(self, Self::ReadOnly | Self::NeedsUpdate | Self::Exited)
    }

    pub(super) fn draw(self, ui: &mut Ui, now: f64) {
        if matches!(self, Self::Idle) {
            return;
        }
        ui.row(Node::row().gap(8.0).pad_x(16.0), |ui| match self {
            Self::Idle => {}
            Self::Pending => {
                ui.label("Pending", Label::CAPTION);
            }
            Self::Working { since, step } => working_at(ui, now, since, step),
            Self::ReadOnly => {
                ui.label("Read-only", Label::CAPTION);
            }
            Self::NeedsUpdate => {
                ui.label("Needs update", Label::CAPTION);
            }
            Self::Exited => {
                ui.label("Exited", Label::CAPTION);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pxui::{testing, Role};

    #[test]
    fn pending_working_idle_and_read_only_use_registered_language() {
        let state = std::cell::Cell::new(State::Pending);
        let mut build = |ui: &mut Ui| {
            ui.label("Fixture chat", Label::BODY);
            state.get().draw(ui, 2.0);
        };
        let mut ui = pxui::doc::frames(1, &mut build);
        assert!(testing::find(&ui, Role::Label, "Pending").is_some());
        state.set(State::Working {
            since: 0.0,
            step: "Thinking",
        });
        testing::frame(&mut ui, &[], &mut build);
        assert!(testing::find(&ui, Role::Label, "Thinking").is_some());
        state.set(State::Idle);
        testing::frame(&mut ui, &[], &mut build);
        assert!(testing::find(&ui, Role::Label, "Thinking").is_none());
        state.set(State::ReadOnly);
        testing::frame(&mut ui, &[], &mut build);
        assert!(testing::find(&ui, Role::Label, "Read-only").is_some());
        assert!(State::ReadOnly.unavailable());
    }
}

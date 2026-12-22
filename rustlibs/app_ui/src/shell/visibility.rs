//! Feedback for Build close and reopen actions.
use app_core::client::{Error, ErrorKind};
use app_core::store::SessionRow;
use pxui::{ui::Node, Button, Label, Ui};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub node: Box<str>,
    pub session: Box<str>,
    pub closed: bool,
}

impl Change {
    pub fn from_row(row: &SessionRow, closed: bool) -> Self {
        Self {
            node: row.node_id.clone(),
            session: row.id.clone(),
            closed,
        }
    }

    pub fn matches(&self, row: &SessionRow) -> bool {
        self.node == row.node_id && self.session == row.id
    }
}

#[derive(Default)]
pub struct Visibility {
    pending: bool,
    feedback: Option<Feedback>,
    next: Option<Change>,
}

enum Feedback {
    Closed(Change, Option<f64>),
    Failed(Change, Error),
}

impl Visibility {
    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn begin(&mut self) {
        self.pending = true;
        self.feedback = None;
    }

    pub fn finish(&mut self, action: Change, result: Result<(), Error>) {
        self.pending = false;
        self.feedback = match result {
            Ok(()) if action.closed => Some(Feedback::Closed(
                Change {
                    closed: false,
                    ..action
                },
                None,
            )),
            Ok(()) => None,
            Err(error) => Some(Feedback::Failed(action, error)),
        };
    }

    pub(super) fn queue(&mut self, change: Change) {
        if !self.pending && self.next.is_none() {
            self.next = Some(change);
        }
    }

    pub(super) fn take_action(&mut self) -> Option<Change> {
        self.next.take()
    }

    pub(super) fn draw(&mut self, ui: &mut Ui) -> bool {
        if self.pending {
            ui.label("Pending", Label::CAPTION);
            return false;
        }
        let mut dismiss = false;
        match self.feedback.as_mut() {
            Some(Feedback::Closed(undo, deadline)) => {
                let until = *deadline.get_or_insert_with(|| ui.now() + 4.0);
                if ui.now() >= until {
                    dismiss = true;
                } else {
                    ui.repaint_after(until - ui.now());
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label("Closed chat", Label::CAPTION);
                        if ui.button("undo-close", "Undo", &Button::DEFAULT).clicked {
                            self.next = Some(undo.clone());
                            dismiss = true;
                        }
                    });
                }
            }
            Some(Feedback::Failed(action, error)) => {
                ui.row(Node::row().gap(8.0).wrap(), |ui| {
                    let outdated = matches!(error.kind, ErrorKind::NeedsUpdate);
                    ui.label(
                        if outdated {
                            "Needs update"
                        } else if action.closed {
                            "Couldn't close chat"
                        } else {
                            "Couldn't reopen chat"
                        },
                        Label::CAPTION,
                    );
                    if let Some(trace) = &error.trace {
                        ui.label(trace, Label::CAPTION);
                    }
                    if !outdated
                        && ui
                            .button("retry-visibility", "Retry", &Button::DEFAULT)
                            .clicked
                    {
                        self.next = Some(action.clone());
                        dismiss = true;
                    }
                    dismiss |= ui
                        .button("dismiss-visibility", "Dismiss", &Button::DEFAULT)
                        .clicked;
                });
            }
            None => {}
        }
        if dismiss {
            self.feedback = None;
        }
        dismiss
    }
}

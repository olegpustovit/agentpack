//! Feedback for Build close and reopen actions.
use app_core::client::{Error, ErrorKind};
use app_core::store::{SessionRow, Store};
use pxui::Ui;

use super::alerts::activity;
use super::build_list::session_label;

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

    pub(super) fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let title = |change: &Change| store.session(&change.node, &change.session).map_or("chat".into(), session_label);
        let pressed = match self.feedback.as_mut() {
            Some(Feedback::Closed(undo, deadline)) => {
                let until = *deadline.get_or_insert_with(|| ui.now() + 4.0);
                if ui.now() < until {
                    ui.repaint_after(until - ui.now());
                    let pressed = activity(ui, &format!("Closed “{}”", title(undo)), false, &[("Undo", true)]);
                    if pressed.is_some() { self.next = Some(undo.clone()); }
                    pressed
                } else {
                    Some("")
                }
            }
            Some(Feedback::Failed(action, error)) => {
                let outdated = matches!(error.kind, ErrorKind::NeedsUpdate);
                let verb = if action.closed { "close" } else { "reopen" };
                let message = format!("Couldn't {verb} {}{}", title(action), if outdated { ": Needs update" } else { "" });
                let pressed = activity(ui, &message, true, &[("Retry", !outdated), ("Copy trace", error.trace.is_some()), ("Dismiss", true)]);
                match pressed {
                    Some("Copy trace") => {
                        let _ = ui.request_clipboard_write(error.trace.as_deref().unwrap_or_default());
                        return false;
                    }
                    Some("Retry") => self.next = Some(action.clone()),
                    _ => {}
                }
                pressed
            }
            None => None,
        };
        if pressed.is_some() { self.feedback = None; }
        pressed.is_some()
    }
}

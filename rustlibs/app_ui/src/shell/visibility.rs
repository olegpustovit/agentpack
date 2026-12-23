//! Feedback for Build close and reopen actions.
use app_core::text::Text;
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
    /// Changes sent whose answers are awaited.
    pending: usize,
    /// What those of one gesture came to so far.
    done: Vec<Change>,
    failed: Vec<(Change, Error)>,
    feedback: Option<Feedback>,
    next: Vec<Change>,
}

enum Feedback {
    Closed(Vec<Change>, Option<f64>),
    Failed(Vec<Change>, Error),
}

impl Visibility {
    pub fn pending(&self) -> bool {
        self.pending > 0
    }

    pub fn begin(&mut self) {
        self.pending += 1;
        self.feedback = None;
    }

    pub fn finish(&mut self, action: Change, result: Result<(), Error>) {
        self.pending = self.pending.saturating_sub(1);
        match result {
            Ok(()) => self.done.push(action),
            Err(error) => self.failed.push((action, error)),
        }
        if self.pending > 0 || !self.next.is_empty() { return; }
        let mut done = std::mem::take(&mut self.done);
        let mut failed = std::mem::take(&mut self.failed);
        self.feedback = match failed.pop() {
            Some((last, error)) => Some(Feedback::Failed(failed.into_iter().map(|(change, _)| change).chain([last]).collect(), error)),
            None if done.iter().all(|change| change.closed) => {
                for change in &mut done { change.closed = false; }
                Some(Feedback::Closed(done, None))
            }
            None => None,
        };
    }

    /// One gesture's changes, unless another's are still under way.
    pub(super) fn queue(&mut self, changes: Vec<Change>) {
        if !self.pending() && self.next.is_empty() {
            self.next = changes;
        }
    }

    pub(super) fn take_action(&mut self) -> Option<Change> {
        (!self.next.is_empty()).then(|| self.next.remove(0))
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, store: &Store) -> bool {
        let title = |changes: &[Change], one: fn(Text) -> Text| match changes {
            [change] => one(store.session(&change.node, &change.session).map_or("chat".into(), session_label)),
            _ => text!("{} sessions", changes.len()),
        };
        let pressed = match self.feedback.as_mut() {
            Some(Feedback::Closed(undo, deadline)) => {
                let until = *deadline.get_or_insert_with(|| ui.now() + 4.0);
                if ui.now() < until {
                    ui.repaint_after(until - ui.now());
                    let pressed = activity(ui, &text!("Closed {}", title(undo, |name| text!("“{name}”"))), false, &[("Undo", true)]);
                    if pressed.is_some() { self.next = std::mem::take(undo); }
                    pressed
                } else {
                    Some("")
                }
            }
            Some(Feedback::Failed(action, error)) => {
                let outdated = matches!(error.kind, ErrorKind::NeedsUpdate);
                let verb = if action.iter().any(|change| change.closed) { "close" } else { "reopen" };
                let message = text!("Couldn't {verb} {}{}", title(action, |name| name), if outdated { ": Needs update" } else { "" });
                let pressed = activity(ui, &message, true, &[("Retry", !outdated), ("Copy trace", error.trace.is_some()), ("Dismiss", true)]);
                match pressed {
                    Some("Copy trace") => {
                        let _ = ui.request_clipboard_write(error.trace.as_deref().unwrap_or_default());
                        return false;
                    }
                    Some("Retry") => self.next = std::mem::take(action),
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

//! Keep the optimistic close state attached to the session identity across list refreshes.
use app_core::store::{SessionRow, Store};
use app_ui::shell::visibility::Change;

pub(super) struct Pending {
    pub change: Change,
    previous: Option<Box<str>>,
    pub accepted: bool,
}

impl Pending {
    pub(super) fn for_change(change: Change, store: &mut Store) -> Option<Self> {
        let row = selected(store, &change)?;
        if !row.reachable || row.archived_at.is_some() || row.closed_at.is_some() == change.closed {
            return None;
        }
        let previous = row.closed_at.take();
        row.closed_at = optimistic_stamp(change.closed);
        Some(Self {
            change,
            previous,
            accepted: false,
        })
    }

    pub(super) fn overlay(&mut self, rows: &mut [SessionRow]) -> bool {
        let Some(row) = rows.iter_mut().find(|row| self.change.matches(row)) else {
            return true;
        };
        if row.archived_at.is_some() {
            return !self.accepted;
        }
        if row.closed_at.is_some() == self.change.closed {
            return !self.accepted;
        }
        if !self.accepted {
            self.previous = row.closed_at.take();
        }
        row.closed_at = optimistic_stamp(self.change.closed);
        true
    }

    pub(super) fn rollback(self, store: &mut Store) {
        if let Some(row) = selected(store, &self.change).filter(|row| row.archived_at.is_none()) {
            row.closed_at = self.previous;
        }
    }
}

fn selected<'a>(store: &'a mut Store, change: &Change) -> Option<&'a mut SessionRow> {
    store
        .sessions
        .iter_mut()
        .chain(&mut store.history)
        .find(|row| change.matches(row))
}

fn optimistic_stamp(closed: bool) -> Option<Box<str>> {
    closed.then(|| "pending".into())
}

#[cfg(test)]
#[test]
fn session_close_optimism_survives_refresh_and_rolls_back_by_node_and_id() {
    let row = |node: &str| SessionRow {
        id: "known-id".into(),
        node_id: node.into(),
        ..SessionRow::default()
    };
    let mut store = Store::default();
    store.sessions = vec![row("left"), row("right")];
    let change = Change::from_row(&store.sessions[1], true);
    let mut pending = Pending::for_change(change, &mut store).unwrap();
    assert!(store
        .session("right", "known-id")
        .unwrap()
        .closed_at
        .is_some());
    let mut refreshed = vec![row("right"), row("left")];
    assert!(pending.overlay(&mut refreshed));
    store.sessions = refreshed;
    assert!(store
        .session("left", "known-id")
        .unwrap()
        .closed_at
        .is_none());
    pending.rollback(&mut store);
    assert!(store
        .session("right", "known-id")
        .unwrap()
        .closed_at
        .is_none());
}

#[cfg(test)]
#[test]
fn session_reopen_retains_the_optimistic_change_until_the_peer_reports_it() {
    let row = SessionRow {
        id: "older".into(),
        node_id: "peer".into(),
        closed_at: Some("fixture".into()),
        ..SessionRow::default()
    };
    let mut store = Store::default();
    store.history = vec![row.clone()];
    let mut pending = Pending::for_change(Change::from_row(&row, false), &mut store).unwrap();
    pending.accepted = true;
    let mut retry = vec![row];
    assert!(pending.overlay(&mut retry));
    assert!(retry[0].closed_at.is_none());
    assert!(!pending.overlay(&mut retry));
    assert!(store.history[0].closed_at.is_none());
}

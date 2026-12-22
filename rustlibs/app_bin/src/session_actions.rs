//! Keep optimistic fields scoped to the node, session and in-flight operation.
use app_core::readers::session_actions::{SessionChange, SessionCommand};
use app_core::store::{SessionRow, Store};

pub(super) struct Pending {
    pub command: SessionCommand,
    previous: SessionRow,
}

impl Pending {
    pub fn begin(command: SessionCommand, store: &mut Store) -> Option<Self> {
        let row = selected(store, &command)?;
        let mut pending = Self {
            command,
            previous: row.clone(),
        };
        pending.apply(row);
        Some(pending)
    }

    pub fn overlay(&mut self, rows: &mut [SessionRow]) {
        if let Some(row) = rows.iter_mut().find(|row| self.command.matches(row)) {
            self.apply(row);
        }
    }

    fn apply(&mut self, row: &mut SessionRow) {
        if row.archived_at.is_some() || self.command.checks_outcome() {
            return;
        }
        self.previous = row.clone();
        match &self.command.change {
            SessionChange::Rename(name) => row.name.clone_from(name),
            SessionChange::Stop | SessionChange::Move(_) => {
                row.running = false;
                row.ended_at.get_or_insert_with(|| "pending".into());
            }
            SessionChange::Restart => row.restarting = true,
            SessionChange::Resume(_) => {
                row.ended_at = None;
                row.conversation_state = "starting".into();
            }
            SessionChange::Tools(enabled) => row.tools = *enabled,
            SessionChange::Fork => {}
        }
    }

    pub fn rollback(self, store: &mut Store) {
        if self.command.checks_outcome() { return; }
        let Some(row) = selected(store, &self.command).filter(|row| row.archived_at.is_none())
        else {
            return;
        };
        match self.command.change {
            SessionChange::Rename(_) => row.name = self.previous.name,
            SessionChange::Stop | SessionChange::Move(_) => {
                row.running = self.previous.running;
                row.ended_at = self.previous.ended_at;
            }
            SessionChange::Restart => row.restarting = self.previous.restarting,
            SessionChange::Resume(_) => {
                row.ended_at = self.previous.ended_at;
                row.conversation_state = self.previous.conversation_state;
            }
            SessionChange::Tools(_) => row.tools = self.previous.tools,
            SessionChange::Fork => {}
        }
    }
}

fn selected<'a>(store: &'a mut Store, command: &SessionCommand) -> Option<&'a mut SessionRow> {
    store
        .sessions
        .iter_mut()
        .chain(&mut store.history)
        .find(|row| command.matches(row))
}

#[cfg(test)]
#[test]
fn lifecycle_rollback_uses_latest_authoritative_row_and_owner() {
    let mut store = Store::default();
    let row = SessionRow {
        node_id: "target".into(),
        id: "chat".into(),
        name: "old".into(),
        ..SessionRow::default()
    };
    store.sessions = vec![
        row.clone(),
        SessionRow {
            node_id: "other".into(),
            ..row.clone()
        },
    ];
    let command = SessionCommand::new(&row, SessionChange::Rename("new".into()));
    let mut pending = Pending::begin(command, &mut store).unwrap();
    assert_eq!(store.sessions[0].name.as_ref(), "new");
    let mut rows = vec![
        SessionRow {
            name: "updated on peer".into(),
            running: true,
            ..row
        },
        store.sessions.remove(1),
    ];
    pending.overlay(&mut rows);
    store.sessions = rows;
    assert_eq!(store.sessions[0].name.as_ref(), "new");
    pending.rollback(&mut store);
    assert_eq!(store.sessions[0].name.as_ref(), "updated on peer");
    assert!(store.sessions[0].running);
    assert_eq!(store.sessions[1].name.as_ref(), "old");
}

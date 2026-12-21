use crate::store::SessionRow;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    NeedsYou,
    Finished,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Idle,
    Working,
    Waiting,
    NeedsYou,
    Other,
}

struct Seen {
    state: State,
    emitted: Option<(Kind, u64)>,
}

#[derive(Default)]
pub struct Notifications {
    baseline: bool,
    seen: HashMap<(Box<str>, Box<str>), Seen>,
}

impl Notifications {
    // Feed the ordinary session snapshot together with Crew turn-chat rows.
    pub fn observe(
        &mut self,
        rows: &[SessionRow],
        now_ms: i64,
        publish: &mut dyn FnMut(&SessionRow, Kind),
    ) -> Option<i64> {
        let mut active = HashSet::new();
        let mut next = None;
        for row in rows {
            if row.transport.as_ref() != "acp"
                || !row.parent_id.is_empty()
                || row.ended_at.is_some()
                || row.archived_at.is_some()
            {
                continue;
            }
            let key = (row.node_id.clone(), row.id.clone());
            active.insert(key.clone());
            let state = match row.conversation_state.as_ref() {
                "idle" => {
                    let mut waiting = false;
                    for item in &row.waiting {
                        match item.until {
                            None | Some(0) => waiting = true,
                            Some(until) if until > now_ms => {
                                waiting = true;
                                next =
                                    Some(next.map_or(until, |previous: i64| previous.min(until)));
                            }
                            Some(_) => {}
                        }
                    }
                    if waiting {
                        State::Waiting
                    } else {
                        State::Idle
                    }
                }
                "working" => State::Working,
                "needs_you" => State::NeedsYou,
                _ => State::Other,
            };
            let observed = self.seen.entry(key).or_insert(Seen {
                state: State::Other,
                emitted: None,
            });
            let kind = match (observed.state, state) {
                (before, State::NeedsYou) if before != State::NeedsYou => Some(Kind::NeedsYou),
                (State::Working | State::Waiting, State::Idle) => Some(Kind::Finished),
                _ => None,
            };
            observed.state = state;
            if let Some(kind) = kind.filter(|_| self.baseline) {
                let stamp = (kind, row.last_seq);
                if observed.emitted != Some(stamp) {
                    observed.emitted = Some(stamp);
                    publish(row, kind);
                }
            }
        }
        self.seen.retain(|key, _| active.contains(key));
        self.baseline = true;
        next
    }
}

#[cfg(test)]
#[test]
fn notifications_follow_observed_transitions_and_expiring_waits() {
    let mut row = SessionRow {
        id: "chat".into(),
        transport: "acp".into(),
        conversation_state: "working".into(),
        ..SessionRow::default()
    };
    let mut notices = Vec::new();
    let mut policy = Notifications::default();
    let mut observe = |rows: &[SessionRow], now| {
        notices.clear();
        let deadline = policy.observe(rows, now, &mut |_, kind| notices.push(kind));
        (deadline, notices.clone())
    };
    assert_eq!(observe(std::slice::from_ref(&row), 10), (None, vec![]));
    row.conversation_state = "idle".into();
    row.waiting.push(crate::store::WaitItem { until: Some(20) });
    assert_eq!(observe(std::slice::from_ref(&row), 10), (Some(20), vec![]));
    assert_eq!(
        observe(std::slice::from_ref(&row), 20),
        (None, vec![Kind::Finished])
    );
    row.waiting[0].until = Some(30);
    observe(std::slice::from_ref(&row), 21);
    assert_eq!(observe(std::slice::from_ref(&row), 30), (None, vec![]));
    row.conversation_state = "needs_you".into();
    row.parent_id = "parent".into();
    assert_eq!(observe(std::slice::from_ref(&row), 31), (None, vec![]));
    row.parent_id = "".into();
    assert_eq!(
        observe(std::slice::from_ref(&row), 32),
        (None, vec![Kind::NeedsYou])
    );
}

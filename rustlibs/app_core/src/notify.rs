use crate::client::{Client, Error, ErrorKind};
use crate::store::SessionRow;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    NeedsYou,
    Finished,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemKind {
    Limit,
    Offline,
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
    /// Run on the network worker after a sessions invalidation. The ordinary list omits Crew turns.
    pub fn refresh(
        &mut self,
        client: &mut Client,
        rows: Vec<SessionRow>,
        now_ms: i64,
        publish: &mut dyn FnMut(&SessionRow, Kind),
    ) -> Result<Option<i64>, Error> {
        Ok(self.observe(&notification_rows(client, rows)?, now_ms, publish))
    }
}

pub fn notification_rows(
    client: &mut Client,
    mut rows: Vec<SessionRow>,
) -> Result<Vec<SessionRow>, Error> {
    let threads = match client.crew_threads() {
        Ok(result) => result.threads.unwrap_or_default(),
        Err(error) if error.kind == ErrorKind::NeedsUpdate => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut ids: HashSet<_> = rows.iter().map(|row| row.id.clone()).collect();
    for thread in threads {
        let turns = match client.crew_turns(&thread.id) {
            Ok(turns) => turns,
            Err(error) if error.kind == ErrorKind::NeedsUpdate => continue,
            Err(error) => return Err(error),
        };
        for id in turns.into_iter().filter_map(|turn| turn.session_id) {
            if id.is_empty() || !ids.insert(id.clone()) {
                continue;
            }
            match client.session_row(None, &id) {
                Ok(Some(row)) => rows.push(row),
                Ok(None) => {}
                Err(error) if error.kind == ErrorKind::NeedsUpdate => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(rows)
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
                    if waiting { State::Waiting } else { State::Idle }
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
fn notifications_refresh_includes_a_crew_turn_missing_from_the_session_list() {
    use crate::{auth::TokenStorage, gateway::Gateway};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = Gateway::new(
        &format!("http://{}", server.local_addr().unwrap()),
        "",
        "test",
    )
    .unwrap();
    let server = std::thread::spawn(move || {
        for state in ["working", "idle"] {
            let turn = format!(
                r#"{{"id":"turn-chat","transport":"acp","conversation_state":"{state}","last_seq":2}}"#
            );
            for (path, body) in [
                ("/api/crew/threads", r#"{"threads":[{"id":"thread"}]}"#),
                (
                    "/api/crew/threads/thread/items?limit=1",
                    r#"{"turns":[{"session_id":"turn-chat"}]}"#,
                ),
                ("/api/sessions/turn-chat", turn.as_str()),
            ] {
                let (mut wire, _) = server.accept().unwrap();
                wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut reader = BufReader::new(&mut wire);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(
                    wire,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        }
    });
    let mut client = Client::new(
        gateway,
        TokenStorage {
            save: |_, _| Ok(()),
            load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
        },
    )
    .unwrap();
    let mut notices = Vec::new();
    let mut policy = Notifications::default();
    for now in [0, 1] {
        policy
            .refresh(&mut client, Vec::new(), now, &mut |row, kind| {
                notices.push((row.id.clone(), kind));
            })
            .unwrap();
    }
    assert_eq!(notices, [("turn-chat".into(), Kind::Finished)]);
    server.join().unwrap();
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
    row.waiting.push(crate::store::WaitItem { kind: "task".into(), until: Some(20), ..Default::default() });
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

//! Session writes always route through the owning gateway.
use super::{decode, sessions::Session};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use crate::intents::{id_hex, new_id};
use crate::store::SessionRow;
use serde::Deserialize;
use serde_json::json;
use ureq::http::Method;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionChange {
    Rename(Box<str>),
    Stop,
    Restart,
    Resume,
    Fork,
    Tools(bool),
    Move(Box<str>),
}

impl SessionChange {
    pub fn allowed(&self, row: &SessionRow) -> bool {
        if row.archived_at.is_some() || row.conversation_state.as_ref() == "starting" {
            return false;
        }
        if let Self::Rename(name) = self {
            return !name.is_empty()
                && name.chars().count() <= 80
                && !name.chars().any(char::is_control);
        }
        if !row.reachable {
            return false;
        }
        let chat = row.transport.as_ref() == "acp";
        match self {
            Self::Rename(_) => unreachable!(),
            Self::Stop => row.running && row.ended_at.is_none(),
            Self::Restart => {
                row.interactive != Some(false) && !row.restarting && (!chat || row.running)
            }
            Self::Resume => chat && row.ended_at.is_some() && row.closed_at.is_none(),
            Self::Fork => chat && row.can_fork,
            Self::Tools(_) => chat,
            Self::Move(to) => Self::can_move(row) && to.as_ref() != row.node_id.as_ref(),
        }
    }

    pub fn can_move(row: &SessionRow) -> bool {
        row.reachable
            && row.archived_at.is_none()
            && row.conversation_state.as_ref() != "starting"
            && row.transport.as_ref() == "acp"
            && row.parent_id.is_empty()
            && row.closed_at.is_none()
            && !row.directory.is_empty()
    }

    pub fn failure(&self) -> &'static str {
        match self {
            Self::Rename(_) => "Couldn't rename the session",
            Self::Stop => "Couldn't stop the agent",
            Self::Restart => "Couldn't restart the agent",
            Self::Resume => "Couldn't resume the chat",
            Self::Fork => "Couldn't fork the chat",
            Self::Tools(_) => "Couldn't change agentpack tools",
            Self::Move(_) => "Couldn't move the chat",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCommand {
    pub node: Box<str>,
    pub id: Box<str>,
    pub change: SessionChange,
    pub operation: Box<str>,
}

impl SessionCommand {
    pub fn new(row: &SessionRow, change: SessionChange) -> Self {
        Self {
            node: row.node_id.clone(),
            id: row.id.clone(),
            change,
            operation: Box::default(),
        }
    }

    pub fn prepare(&mut self) -> Result<(), Error> {
        if self.operation.is_empty() {
            self.operation = id_hex(new_id().map_err(|_| ErrorKind::Storage)?).into();
        }
        Ok(())
    }

    pub fn matches(&self, row: &SessionRow) -> bool {
        self.node == row.node_id && self.id == row.id
    }

    pub fn retry(&mut self, error: &Error) {
        if matches!(error.kind, ErrorKind::Status(400..=499)) {
            self.operation = Box::default();
        }
    }
}

pub enum ActionResult {
    Updated(Option<SessionRow>),
    Forked(SessionRow),
    Moving { to: Box<str>, since: Option<u64> },
}

impl Client {
    pub fn session_action(&mut self, command: &SessionCommand) -> Result<ActionResult, Error> {
        use SessionChange::*;
        if !valid_id(&command.id) || crate::intents::parse_id(&command.operation).is_none() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let node = command.node.as_ref();
        let path = format!("/api/sessions/{}", command.id);
        let fork_id = if matches!(command.change, Fork) {
            format!("session-{}", command.operation)
        } else {
            String::new()
        };
        let mut since = None;
        let (method, tail, value) = match &command.change {
            Rename(name) => (Method::PATCH, "", Some(json!({"name": name}))),
            Stop => (Method::POST, "/stop", None),
            Restart => (
                Method::POST,
                "/restart",
                Some(json!({"operation_id": command.operation})),
            ),
            Resume => (Method::POST, "/resume", Some(json!({}))),
            Fork => (Method::POST, "/fork", Some(json!({"id": fork_id}))),
            Tools(enabled) => (Method::POST, "/tools", Some(json!({"enabled": enabled}))),
            Move(to) if valid_id(to) && to.as_ref() != node => {
                since = self
                    .session_row(Some(node), &command.id)
                    .ok()
                    .flatten()
                    .map(|row| row.last_seq);
                (Method::POST, "/move", Some(json!({"to": to})))
            }
            Move(_) => return Err(ErrorKind::InvalidResponse.into()),
        };
        let input = value.map(|value| value.to_string());
        let body = self.request(
            method,
            &format!("{path}{tail}"),
            input.as_deref().map(str::as_bytes),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                idempotency_key: Some(&command.operation),
                ..Options::default()
            },
        );
        match (&command.change, body) {
            (Fork, Err(error))
                if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(409)) =>
            {
                self.session_row(Some(node), &fork_id)?
                    .map(ActionResult::Forked)
                    .ok_or(error)
            }
            (Move(to), Err(error)) if error.kind == ErrorKind::Unreachable => {
                Ok(ActionResult::Moving {
                    to: to.clone(),
                    since,
                })
            }
            (_, Err(error)) => Err(error),
            (Move(to), Ok(body)) => {
                #[derive(Deserialize)]
                struct Reply {
                    moving: bool,
                }
                let trace = body.trace.clone();
                if !decode::<Reply>(body)?.moving {
                    return Err(Error {
                        kind: ErrorKind::InvalidResponse,
                        trace,
                    });
                }
                Ok(ActionResult::Moving {
                    to: to.clone(),
                    since,
                })
            }
            (Rename(_) | Resume | Fork, Ok(body)) => {
                let trace = body.trace.clone();
                let mut row = SessionRow::from(decode::<Session>(body)?);
                let id = if matches!(command.change, Fork) {
                    fork_id.as_str()
                } else {
                    &command.id
                };
                if row.id.as_ref() != id
                    || (!row.node_id.is_empty() && row.node_id.as_ref() != node)
                {
                    return Err(Error {
                        kind: ErrorKind::InvalidResponse,
                        trace,
                    });
                }
                if row.node_id.is_empty() {
                    row.node_id = node.into();
                }
                Ok(if matches!(command.change, Fork) {
                    ActionResult::Forked(row)
                } else {
                    ActionResult::Updated(Some(row))
                })
            }
            (_, Ok(_)) => Ok(ActionResult::Updated(None)),
        }
    }

    pub fn session_move_failed(&mut self, node: &str, id: &str, since: u64) -> Result<bool, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = self.read(
            &format!("/api/sessions/{id}/conversation?since={since}"),
            Some(node),
            Timeout::Default,
        )?;
        Ok(move_failed(body.bytes, since))
    }
}

fn move_failed(bytes: &[u8], since: u64) -> bool {
    #[derive(Deserialize)]
    struct Event<'a> {
        seq: u64,
        kind: &'a str,
        #[serde(borrow)]
        payload: Notice<'a>,
    }
    #[derive(Deserialize)]
    struct Notice<'a> {
        code: &'a str,
    }
    bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Event>(line).ok())
        .filter(|event| {
            event.seq > since
                && event.kind == "notice"
                && matches!(event.payload.code, "moving" | "moved" | "move_failed")
        })
        .last()
        .is_some_and(|event| event.payload.code == "move_failed")
}

#[cfg(test)]
#[test]
fn lifecycle_move_ignores_old_or_superseded_failure() {
    let failed = br#"{"seq":10,"kind":"notice","payload":{"code":"move_failed"}}"#;
    assert!(move_failed(failed, 9));
    assert!(!move_failed(failed, 10));
    let mut restarted = failed.to_vec();
    restarted.extend_from_slice(b"\n");
    restarted.extend_from_slice(br#"{"seq":11,"kind":"notice","payload":{"code":"moving"}}"#);
    assert!(!move_failed(&restarted, 9));
}

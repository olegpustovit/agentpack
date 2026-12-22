use super::{ShellPlace, TerminalTarget, child_shell_body};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use crate::readers::decode;
use crate::readers::sessions::Session;
use crate::store::SessionRow;
use std::time::Duration;
use ureq::http::Method;

impl Client {
    pub fn child_shells(&mut self, node: &str, parent: &str) -> Result<Vec<SessionRow>, Error> {
        if !valid_id(parent) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let rows: Option<Vec<Session>> = decode(self.read(
            &format!("/api/sessions/{parent}/shells"),
            Some(node),
            Timeout::Default,
        )?)?;
        Ok(rows
            .unwrap_or_default()
            .into_iter()
            .map(SessionRow::from)
            .filter_map(|mut row| {
                if !valid_id(&row.id)
                    || row.transport.as_ref() != "shell"
                    || row.parent_id.as_ref() != parent
                {
                    return None;
                }
                if row.node_id.is_empty() {
                    row.node_id = node.into();
                }
                Some(row)
            })
            .collect())
    }

    pub fn terminal_target(&self, node: &str, session: &str) -> Result<TerminalTarget, Error> {
        let token = self
            .token
            .as_ref()
            .and_then(|token| token.authorization().strip_prefix("Bearer "))
            .ok_or(ErrorKind::SignedOut)?;
        let node = (!matches!(node, "" | "local")).then_some(node);
        TerminalTarget::new(self.gateway.origin(), session, node, token)
            .map_err(|_| ErrorKind::InvalidResponse.into())
    }

    pub fn open_child_shell(&mut self, node: &str, parent: &str, place: ShellPlace) -> Result<SessionRow, Error> {
        if !valid_id(parent) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = child_shell_body(parent, place).to_string();
        let mut row = SessionRow::from(decode::<Session>(self.request(
            Method::POST,
            "/api/sessions",
            Some(body.as_bytes()),
            Options {
                node: Some(node),
                timeout: Some(Duration::from_secs(90)),
                ..Options::default()
            },
        )?)?);
        if !valid_id(&row.id)
            || row.transport.as_ref() != "shell"
            || row.parent_id.as_ref() != parent
        {
            return Err(ErrorKind::InvalidResponse.into());
        }
        if row.node_id.is_empty() {
            row.node_id = node.into();
        }
        Ok(row)
    }

    pub fn promote_child_shell(&mut self, node: &str, session: &str) -> Result<(), Error> {
        if !valid_id(session) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.request(
            Method::POST,
            &format!("/api/sessions/{session}/detach-shell"),
            None,
            Options {
                node: Some(node),
                timeout: Some(Duration::from_secs(10)),
                ..Options::default()
            },
        )?;
        Ok(())
    }
}

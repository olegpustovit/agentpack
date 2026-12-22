//! Who agents commit as in a project's folder, and the checkouts a machine keeps of it.
use super::{Target, encode};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::readers::{decode, session_git::CommitsAs};
use serde::Deserialize;
use serde_json::json;
use ureq::http::Method;

/// Which identity a folder's commits are by. None lets it inherit one again.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    /// `repo`, `owner` or `folder`.
    pub scope: &'static str,
    /// Empty for the machine's own git settings.
    pub identity: Box<str>,
    /// Takes the place of the binding with another scope.
    pub replace: bool,
}

/// What the machine did with a checkout it was asked to remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removed { Gone, Dirty, OpenChat }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Outcome { directory: Box<str>, removed: bool, forgotten: bool, error: Box<str> }

#[derive(Default, Deserialize)]
#[serde(default)]
struct Outcomes { results: Vec<Outcome> }

impl Client {
    /// None while no identity is saved: the page has nothing to offer then.
    pub fn project_git(&mut self, target: &Target) -> Result<Option<CommitsAs>, Error> {
        let known = self.git_identities()?;
        let identities = known.identities.unwrap_or_default();
        if identities.is_empty() { return Ok(None); }
        let mut commits: CommitsAs = decode(self.read(&format!("/api/git-identity?path={}", encode(&target.directory)), Some(&target.machine), Timeout::Default)?)?;
        (commits.identities, commits.default) = (identities, known.default.unwrap_or_default());
        Ok(Some(commits))
    }

    pub fn bind_project_git(&mut self, target: &Target, binding: Option<&Binding>) -> Result<(), Error> {
        let (method, body) = match binding {
            None => (Method::DELETE, json!({"path": target.directory})),
            Some(Binding { scope, identity, replace: false }) => (Method::PUT, json!({"path": target.directory, "scope": scope, "identity": identity})),
            Some(Binding { scope, identity, replace: true }) => (Method::PUT, json!({"path": target.directory, "scope": scope, "identity": identity, "replace": true})),
        };
        self.project_write(target, method, "/api/git-identity-bindings", body)
    }

    pub fn remove_checkout(&mut self, machine: &str, directory: &str, force: bool) -> Result<Removed, Error> {
        let body = json!({"directories": [directory], "force": force}).to_string();
        let outcomes: Outcomes = decode(self.request(Method::DELETE, "/api/projects/checkouts", Some(body.as_bytes()), Options { node: Some(machine), timeout: Some(Timeout::Minute.duration()), ..Options::default() })?)?;
        let outcome = outcomes.results.into_iter().find(|row| &*row.directory == directory).ok_or(ErrorKind::InvalidResponse)?;
        match &*outcome.error {
            _ if outcome.removed || outcome.forgotten => Ok(Removed::Gone),
            "dirty" if !force => Ok(Removed::Dirty),
            "open_chat" if !force => Ok(Removed::OpenChat),
            _ => Err(ErrorKind::InvalidResponse.into()),
        }
    }
}

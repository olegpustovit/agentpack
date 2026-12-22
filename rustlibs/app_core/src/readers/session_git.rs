//! Git and checkout app actions use the session's owning gateway and exact worktree.
use super::{decode, query_value};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use ureq::http::{Method, StatusCode};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct GitStatus {
    pub available: bool,
    pub deferred: bool,
    pub removed: bool,
    pub parked: bool,
    pub branch: Box<str>,
    pub base: Box<str>,
    pub path: Box<str>,
    pub ahead: u64,
    pub behind: u64,
    pub dirty: u64,
    pub untracked: u64,
    pub worktree: bool,
    pub merged: bool,
    pub gh: bool,
    pub pr: Option<PullRequest>,
    #[serde(skip)]
    pub saved_review: Option<GitResult>,
}

impl GitStatus {
    pub fn writable_worktree(&self) -> bool {
        self.available && self.worktree && !self.parked && !self.removed
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct PullRequest {
    pub number: u64,
    pub url: Box<str>,
    pub state: Box<str>,
    pub checks: Checks,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Checks {
    pub total: u64,
    pub failed: u64,
    pub pending: u64,
}

#[derive(Clone, Debug)]
pub enum GitAction {
    Commit(Box<str>),
    PullRequest(Box<str>),
    Merge,
}

impl GitAction {
    pub fn receipt_kind(&self) -> super::system_actions::MutationKind {
        use super::system_actions::MutationKind;
        match self {
            Self::Commit(_) => MutationKind::GitCommit,
            Self::PullRequest(_) => MutationKind::GitReview,
            Self::Merge => MutationKind::GitMerge,
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub struct GitResult {
    pub created: bool,
    pub url: Box<str>,
}

pub struct AppLink {
    pub name: Box<str>,
    pub label: Box<str>,
    pub url: Box<str>,
}

impl Client {
    pub fn session_git(&mut self, node: &str, id: &str, inspect: bool) -> Result<GitStatus, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let query = if inspect { "?inspect=1" } else { "" };
        let path = format!("/api/sessions/{id}/git{query}");
        decode(self.read(&path, Some(node), Timeout::Minute)?)
    }

    pub fn session_git_action(
        &mut self,
        node: &str,
        id: &str,
        action: &GitAction,
    ) -> Result<GitResult, Error> {
        self.session_git_action_with_key(node, id, action, None)
    }

    pub fn session_git_action_with_key(
        &mut self, node: &str, id: &str, action: &GitAction, key: Option<&str>,
    ) -> Result<GitResult, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let (endpoint, json) = match action {
            GitAction::Commit(message) => {
                ("commit", serde_json::json!({"message": message.trim()}))
            }
            GitAction::PullRequest(_) => ("pr", serde_json::json!({})),
            GitAction::Merge => ("merge", serde_json::json!({})),
        };
        let path = format!("/api/sessions/{id}/git/{endpoint}");
        let json = json.to_string();
        let mut response = self.open(
            Method::POST,
            &path,
            Some(json.as_bytes()),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                allow_conflict: matches!(action, GitAction::Merge),
                idempotency_key: key,
                ..Options::default()
            },
        )?;
        let trace = crate::client::trace(&response);
        let status = response.status();
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(16385)
            .read_to_end(&mut bytes)
            .map_err(|_| Error {
                kind: ErrorKind::Unreachable,
                trace: trace.clone(),
            })?;
        let mut result = action_result(status, &bytes).map_err(|kind| Error { kind, trace })?;
        if !web_url(&result.url) {
            result.url = "".into();
        }
        Ok(result)
    }

    pub fn remember_git_review(
        &self,
        account: &str,
        node: &str,
        session: &str,
        branch: &str,
        review: &GitResult,
    ) -> io::Result<()> {
        if let Some(cache) = self
            .snapshot
            .as_ref()
            .filter(|_| !account.is_empty() && !branch.is_empty())
        {
            super::git_review::write(
                &cache.git_review_dir(),
                [self.gateway.origin(), account, node, session, branch],
                review,
            )?;
        }
        Ok(())
    }

    pub fn saved_git_review(
        &self,
        account: &str,
        node: &str,
        session: &str,
        branch: &str,
    ) -> Option<GitResult> {
        let cache = self
            .snapshot
            .as_ref()
            .filter(|_| !account.is_empty() && !branch.is_empty())?;
        super::git_review::read(
            &cache.git_review_dir(),
            [self.gateway.origin(), account, node, session, branch],
        )
    }

    pub fn checkout_app_links(
        &mut self,
        node: &str,
        directory: &str,
    ) -> Result<Vec<AppLink>, Error> {
        let path = format!("/api/projects/apps?directory={}", query_value(directory));
        Ok(load_links(decode(self.read(
            &path,
            Some(node),
            Timeout::Default,
        )?)?))
    }
}

fn action_result(status: StatusCode, bytes: &[u8]) -> Result<GitResult, ErrorKind> {
    if status == StatusCode::CONFLICT {
        #[derive(Deserialize)]
        struct Conflict {
            conflict: bool,
        }
        return Err(
            if serde_json::from_slice::<Conflict>(bytes).is_ok_and(|reply| reply.conflict) {
                ErrorKind::GitMergeConflict
            } else {
                ErrorKind::Status(409)
            },
        );
    }
    if bytes.len() > 16384 {
        return Err(ErrorKind::InvalidResponse);
    }
    serde_json::from_slice(bytes).map_err(|_| ErrorKind::InvalidResponse)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Apps {
    apps: Option<Vec<App>>,
}

#[derive(Deserialize)]
struct App {
    name: Box<str>,
    instance: Option<Instance>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Instance {
    state: Box<str>,
    url: Box<str>,
}

fn load_links(data: Apps) -> Vec<AppLink> {
    data.apps
        .into_iter()
        .flatten()
        .filter_map(|app| {
            let instance = app.instance?;
            if instance.state.as_ref() != "running" || !web_url(&instance.url) {
                return None;
            }
            Some(AppLink {
                label: format!("Open {}", app.name).into_boxed_str(),
                name: app.name,
                url: instance.url,
            })
        })
        .take(2)
        .collect()
}

pub fn web_url(url: &str) -> bool {
    super::system_actions::browser_address(url)
}

#[cfg(test)]
#[test]
fn checkout_links_only_open_a_running_copy_in_the_session_worktree() {
    let body = r#"{"apps":[{"name":"only-main","instances":[{"directory":"/main","state":"running","url":"https://main.example"}]},{"name":"stopped","instance":{"state":"stopped","url":"http://localhost:3000"}},{"name":"blocked","instance":{"state":"running","url":"file:///tmp/file"}},{"name":"web","instance":{"state":"running","url":"http://localhost:3001/worktree"}}]}"#;
    let links = load_links(serde_json::from_str(body).unwrap());
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].label.as_ref(), "Open web");
    assert_eq!(links[0].url.as_ref(), "http://localhost:3001/worktree");
}

#[cfg(test)]
#[test]
fn git_merge_conflict_only_requests_rebase_when_the_gateway_reports_a_conflict() {
    assert!(matches!(
        action_result(StatusCode::CONFLICT, br#"{"conflict":true}"#),
        Err(ErrorKind::GitMergeConflict)
    ));
    assert!(matches!(
        action_result(
            StatusCode::CONFLICT,
            br#"{"error":"Commit changes before merging."}"#
        ),
        Err(ErrorKind::Status(409))
    ));
}

//! Git and checkout app actions use the session's owning gateway and exact worktree.
use super::{decode, query_value};
use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use serde::Deserialize;
use ureq::http::Method;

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
    PullRequest,
    Merge,
}

#[derive(Default, Deserialize)]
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
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let (endpoint, json) = match action {
            GitAction::Commit(message) => {
                ("commit", serde_json::json!({"message": message.trim()}))
            }
            GitAction::PullRequest => ("pr", serde_json::json!({})),
            GitAction::Merge => ("merge", serde_json::json!({})),
        };
        let path = format!("/api/sessions/{id}/git/{endpoint}");
        let json = json.to_string();
        let mut result: GitResult = decode(self.request(
            Method::POST,
            &path,
            Some(json.as_bytes()),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                ..Options::default()
            },
        )?)?;
        if !web_url(&result.url) {
            result.url = "".into();
        }
        Ok(result)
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

use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use serde::Deserialize;
use ureq::http::Method;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Open,
    Resolved,
    Ignored,
    All,
}

impl Status {
    pub fn from_query(status: Option<&str>) -> Self {
        match status {
            Some("resolved") => Self::Resolved,
            Some("ignored") => Self::Ignored,
            Some("all") => Self::All,
            _ => Self::Open,
        }
    }

    pub fn query(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Ignored => "ignored",
            Self::All => "all",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Query {
    List(Status),
    Detail(Box<str>),
}

pub enum Response {
    List(Vec<Issue>),
    Detail(Issue),
}

#[derive(Deserialize)]
pub struct Issue {
    pub fingerprint: Box<str>,
    pub title: Box<str>,
    pub count: u64,
    pub status: Status,
    #[serde(default)]
    pub regressed: bool,
    pub first_seen: Box<str>,
    pub last_seen: Box<str>,
    #[serde(default)]
    pub resolved_version: Box<str>,
    #[serde(default)]
    pub note: Box<str>,
    #[serde(default)]
    pub counts: Vec<Occurrence>,
    /// One recorded event, as indented JSON.
    #[serde(default, deserialize_with = "indented")]
    pub sample: Option<Box<str>>,
    #[serde(default)]
    pub recent_traces: Vec<Box<str>>,
}

fn indented<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<Box<str>>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(from)?;
    Ok(value.map(|value| format!("{value:#}").into()))
}

#[derive(Deserialize)]
pub struct Occurrence {
    pub node_id: Box<str>,
    pub count: u64,
    pub last_version: Box<str>,
}

#[derive(Clone)]
pub enum Change {
    Resolve { version: Box<str>, note: Box<str> },
    Reopen,
    Ignore,
}

impl Change {
    pub fn status(&self) -> Status {
        match self {
            Self::Resolve { .. } => Status::Resolved,
            Self::Reopen => Status::Open,
            Self::Ignore => Status::Ignored,
        }
    }
}

fn issue_path(fingerprint: &str) -> Result<String, ErrorKind> {
    if fingerprint.len() != 64 || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(ErrorKind::InvalidResponse);
    }
    Ok(format!("/api/logs/issues/{fingerprint}"))
}

impl Client {
    pub fn problems(&mut self, query: &Query) -> Result<Response, Error> {
        match query {
            Query::List(status) => {
                let status = if *status == Status::All {
                    ""
                } else {
                    status.query()
                };
                let path = format!("/api/logs/issues?status={status}");
                super::decode(self.read(&path, None, Timeout::Default)?).map(Response::List)
            }
            Query::Detail(id) => {
                super::decode(self.read(&issue_path(id)?, None, Timeout::Default)?)
                    .map(Response::Detail)
            }
        }
    }

    pub fn change_problem(&mut self, id: &str, change: &Change) -> Result<Issue, Error> {
        let mut path = issue_path(id)?;
        let (action, body) = match change {
            Change::Resolve { version, note } => {
                let (version, note) = (version.trim(), note.trim());
                if version.is_empty() || version.len() > 256 || note.len() > 4096 {
                    return Err(ErrorKind::InvalidResponse.into());
                }
                (
                    "/resolve",
                    Some(serde_json::json!({"version":version,"note":note}).to_string()),
                )
            }
            Change::Reopen => ("/reopen", None),
            Change::Ignore => ("/ignore", None),
        };
        path.push_str(action);
        super::decode(self.request(
            Method::POST,
            &path,
            body.as_deref().map(str::as_bytes),
            Options::default(),
        )?)
    }
}

#[cfg(test)]
#[test]
fn problems_reject_paths_and_use_the_browser_status_names() {
    assert!(issue_path("/../invalid").is_err());
    assert!(issue_path(&"f".repeat(63)).is_err());
    assert!(issue_path(&"f".repeat(64))
        .unwrap()
        .starts_with("/api/logs/issues/"));
    assert_eq!(Status::from_query(Some("all")), Status::All);
    assert_eq!(Status::from_query(Some("resolved")), Status::Resolved);
    assert_eq!(Status::from_query(None), Status::Open);
}

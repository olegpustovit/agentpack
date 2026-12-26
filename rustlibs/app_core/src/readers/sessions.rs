use crate::client::{Client, Error, ErrorKind, Timeout};
use crate::conversation::valid_id;
use crate::store::{LaunchStep, SessionRow};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Terminal {
    running: bool,
    interactive: Option<bool>,
    restarting: bool,
    launch_step: LaunchStep,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Session {
    #[serde(flatten)]
    row: SessionRow,
    state: Terminal,
    agent_session_id: Option<Box<str>>,
}

impl From<Session> for SessionRow {
    fn from(session: Session) -> Self {
        Self {
            running: session.state.running,
            interactive: session.state.interactive,
            restarting: session.state.restarting,
            launch_step: session.state.launch_step,
            can_fork: session.agent_session_id.is_some_and(|id| !id.is_empty())
                && session.row.agent_capabilities.as_ref().and_then(|caps| caps.session.as_ref()).is_some_and(|caps| caps.fork.is_some()),
            // It moves with every sync, which no reachable chat shows.
            last_sync: session.row.last_sync.filter(|_| !session.row.reachable),
            ..session.row
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct HistoryPage {
    sessions: Option<Vec<Session>>,
    next: Box<str>,
}

pub struct History {
    pub sessions: Vec<SessionRow>,
    pub next: Box<str>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Project {
    pub summary: bool,
    pub worktree_base: bool,
    pub details_deferred: bool,
    pub directory: Box<str>,
    pub name: Box<str>,
    pub last_used: Box<str>,
    pub key: Option<Box<str>>,
    pub project_origin: Option<Box<str>>,
    pub folder_id: Box<str>,
    pub available: bool,
    pub unavailable_reason: Box<str>,
    pub error: Box<str>,
    pub pack: Option<Pack>,
    pub checkouts: Option<Vec<Checkout>>,
    pub packages: Option<Vec<super::project::packages::Package>>,
    pub mcp: Option<Vec<super::project::packages::Server>>,
    pub launches: Option<Vec<ProjectLaunch>>,
    pub modes: Option<Vec<ProjectMode>>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectLaunch {
    pub harness: Box<str>,
    pub mode: Box<str>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProjectMode {
    pub name: Box<str>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pack {
    pub location: Box<str>,
    pub state: Box<str>,
    pub agentpack_id: Option<Box<str>>,
    pub heads: Vec<Box<str>>,
    pub preview_digest: Box<str>,
    pub added: u64,
    pub changed: u64,
    pub removed: u64,
}

#[derive(serde::Serialize, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Checkout {
    pub directory: Box<str>,
    pub kind: Box<str>,
    pub branch: Option<Box<str>>,
    pub dirty: Option<i64>,
    pub sessions: u64,
}

#[derive(Deserialize)]
struct SessionList {
    sessions: Vec<Session>,
    crew: Vec<Session>,
}

impl Client {
    pub fn sessions(&mut self) -> Result<Vec<SessionRow>, Error> {
        self.sessions_on(None)
    }

    pub fn sessions_with_crew(&mut self) -> Result<(Vec<SessionRow>, Option<Vec<SessionRow>>), Error> {
        let rows = |sessions: Vec<Session>| sessions.into_iter().map(SessionRow::from).collect();
        let body = self.read("/api/sessions?include_crew=1", None, Timeout::Default)?;
        if body.bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
            let list: SessionList = super::decode(body)?;
            return Ok((rows(list.sessions), Some(rows(list.crew))));
        }
        let sessions: Option<Vec<Session>> = super::decode(body)?;
        Ok((rows(sessions.unwrap_or_default()), None))
    }

    pub fn sessions_on(&mut self, node: Option<&str>) -> Result<Vec<SessionRow>, Error> {
        let local = if node == Some("local") { Some(self.identity()?.node.id) } else { None };
        let node = local.as_deref().or(node);
        let result: Option<Vec<Session>> =
            super::decode(self.read("/api/sessions", node, Timeout::Default)?)?;
        Ok(result
            .unwrap_or_default()
            .into_iter()
            .map(SessionRow::from)
            .collect())
    }

    pub fn session_row(
        &mut self,
        node: Option<&str>,
        id: &str,
    ) -> Result<Option<SessionRow>, Error> {
        if !valid_id(id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let session: Option<Session> =
            super::decode(self.read(&format!("/api/sessions/{id}"), node, Timeout::Default)?)?;
        Ok(session
            .filter(|value| &*value.row.id == id)
            .map(SessionRow::from))
    }

    pub fn session_history(&mut self, before: Option<&str>) -> Result<History, Error> {
        let mut path = String::from("/api/sessions?history=1");
        if let Some(cursor) = before.filter(|cursor| !cursor.is_empty()) {
            path.push_str("&before=");
            path.push_str(&super::query_value(cursor));
        }
        let body = self.read(&path, None, Timeout::Default)?;
        decode_history(body)
    }

    pub fn projects(&mut self, node: Option<&str>) -> Result<Vec<Project>, Error> {
        Ok(super::decode::<Option<Vec<Project>>>(self.read(
            "/api/projects?view=summary",
            node,
            Timeout::Default,
        )?)?
        .unwrap_or_default())
    }
}

fn decode_history(body: crate::client::Body<'_>) -> Result<History, Error> {
    let bytes = body.bytes.trim_ascii();
    if bytes == b"null" || bytes.starts_with(b"[") {
        return Err(Error {
            kind: ErrorKind::NeedsUpdate,
            trace: body.trace,
        });
    }
    let page: HistoryPage = super::decode(body)?;
    Ok(History {
        sessions: page
            .sessions
            .unwrap_or_default()
            .into_iter()
            .filter(|value| value.row.parent_id.is_empty())
            .map(SessionRow::from)
            .collect(),
        next: page.next,
    })
}

#[cfg(test)]
#[test]
fn readers_history_filters_helpers_and_detects_legacy_list() {
    use crate::client::Body;
    let page = decode_history(Body {
        bytes: br#"{"sessions":[{"id":"root"},{"parent_id":"root"}],"next":"cursor"}"#,
        trace: None,
    })
    .unwrap();
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(&*page.sessions[0].id, "root");
    assert_eq!(&*page.next, "cursor");
    for bytes in [b" [] ".as_slice(), b"null"] {
        let Err(error) = decode_history(Body {
            bytes,
            trace: Some("fixture-trace".into()),
        }) else {
            panic!("legacy history accepted");
        };
        assert_eq!(error.kind, ErrorKind::NeedsUpdate);
        assert_eq!(error.trace.as_deref(), Some("fixture-trace"));
    }
}

#[cfg(test)]
#[test]
fn lifecycle_capabilities_keep_s2_steering_and_images_with_fork() {
    let input = br#"{"id":"chat","agent_session_id":"native","agent_capabilities":{"steering":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"fork":{}}}}"#;
    let row = SessionRow::from(serde_json::from_slice::<Session>(input).unwrap());
    assert!(row.can_fork);
    let caps = row.agent_capabilities.unwrap();
    assert!(caps.steering);
    assert_eq!(caps.prompt.unwrap().image, Some(true));
}

pub struct Store {
    pub auth: crate::auth::Auth,
    pub title: &'static str,
    pub gateways: Vec<Gateway>,
    pub sessions: Vec<SessionRow>,
    pub history: Vec<SessionRow>,
    pub projects: Vec<crate::readers::sessions::Project>,
    pub limits: Vec<crate::readers::limits::Limit>,
    pub status: Option<crate::readers::status::Status>,
    pub chats: Vec<Chat>,
    pub views: crate::snapshot::Views,
    pub cached_chats: Vec<crate::snapshot::CachedChat>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            auth: crate::auth::Auth::SignedOut,
            title: "Agentpack",
            gateways: Vec::new(),
            sessions: Vec::new(),
            history: Vec::new(),
            projects: Vec::new(),
            limits: Vec::new(),
            status: None,
            chats: Vec::new(),
            views: Default::default(),
            cached_chats: Vec::new(),
        }
    }
}

impl Store {
    pub fn from_snapshot(snapshot: crate::snapshot::Snapshot) -> Self {
        let gateways = snapshot.views.iter().find_map(|view| match view {
            crate::snapshot::View::Machines(rows) => Some(rows.clone()),
            _ => None,
        }).unwrap_or_default();
        let projects = snapshot.views.iter().find_map(|view| match view {
            crate::snapshot::View::Recent(node, rows) if node.as_ref() == "local" => Some(rows.clone()),
            _ => None,
        }).unwrap_or_default();
        Self {
            gateways,
            projects,
            views: snapshot.views,
            sessions: snapshot.sessions,
            cached_chats: snapshot.chats,
            ..Self::default()
        }
    }

    /// The gateway's own machine has no network: what other machines do is unknown, not offline.
    pub fn offline(&self) -> bool { self.status.as_ref().is_some_and(|status| status.offline) }

    pub fn apply_refresh(&mut self, update: crate::events::Update) {
        match update {
            crate::events::Update::Sessions(Ok(sessions)) => {
                self.sessions = sessions;
                self.history
                    .retain(|row| !self.sessions.iter().any(|live| live.same_session(row)));
            }
            crate::events::Update::Nodes(Ok(nodes)) => self.gateways = nodes,
            crate::events::Update::Projects(Ok(projects)) => self.projects = projects,
            crate::events::Update::Limits(Ok(limits)) => self.limits = limits,
            crate::events::Update::Status(Ok(status)) => {
                if status.authenticated {
                    self.auth = crate::auth::Auth::SignedIn;
                }
                self.status = Some(status);
            }
            crate::events::Update::SignedOut => {
                self.auth = crate::auth::Auth::SignedOut;
                self.sessions.clear();
                self.history.clear();
                self.chats.clear();
                self.cached_chats.clear();
                self.views = Default::default();
                self.projects.clear();
                self.limits.clear();
                self.gateways.clear();
                if let Some(status) = &mut self.status {
                    status.authenticated = false;
                    status.email = Box::default();
                }
            }
            _ => {}
        }
    }

    pub fn append_history(&mut self, rows: Vec<SessionRow>) {
        for row in rows {
            if self.session(&row.node_id, &row.id).is_none() {
                self.history.push(row);
            }
        }
    }

    pub fn session_at(&self, index: usize) -> Option<&SessionRow> {
        if index < self.sessions.len() {
            self.sessions.get(index)
        } else {
            self.history.get(index - self.sessions.len())
        }
    }

    pub fn session(&self, node: &str, id: &str) -> Option<&SessionRow> {
        self.sessions
            .iter()
            .chain(&self.history)
            .find(|row| &*row.node_id == node && &*row.id == id)
    }

    pub fn toggle_title(&mut self) {
        self.title = if self.title == "Agentpack" {
            "Ready"
        } else {
            "Agentpack"
        };
    }
}

#[derive(serde::Serialize, Clone, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
pub struct Gateway {
    pub id: Box<str>,
    pub name: Box<str>,
    pub online: bool,
    pub main: bool,
    pub os: Option<Box<str>>,
    pub version: Option<Box<str>>,
    pub schema_version: Option<u32>,
    pub needs_update: bool,
}

#[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub struct SessionRow {
    pub id: Box<str>,
    pub node_id: Box<str>,
    pub name: Box<str>,
    pub title: Box<str>,
    pub directory: Box<str>,
    pub project_key: Box<str>,
    pub worktree_of: Option<Box<str>>,
    pub harness: Box<str>,
    pub mode: Box<str>,
    pub transport: Box<str>,
    pub conversation_state: Box<str>,
    pub launch_step: LaunchStep,
    pub running: bool,
    pub interactive: Option<bool>,
    pub restarting: bool,
    pub resume_pending: bool,
    pub tools: bool,
    pub can_fork: bool,
    pub reachable: bool,
    pub parent_id: Box<str>,
    pub origin_id: Box<str>,
    pub started_by: Option<Actor>,
    pub started_at: Option<Box<str>>,
    pub last_used: Option<Box<str>>,
    /// When the machine of an unreachable chat last synced.
    pub last_sync: Option<Box<str>>,
    pub last_event_at: Option<Box<str>>,
    pub ended_at: Option<Box<str>>,
    pub archived_at: Option<Box<str>>,
    pub closed_at: Option<Box<str>>,
    pub last_seq: u64,
    pub agent_session_id: Option<Box<str>>,
    pub goal: Option<crate::conversation::Goal>,
    pub waiting: Vec<WaitItem>,
    pub agent_capabilities: Option<AgentCapabilities>,
}

/// Who started a chat; `agent` is set when another chat did.
#[derive(Clone, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub struct Actor {
    pub agent: Option<Box<str>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchStep {
    Pending,
    Clone,
    Worktree,
    Install,
    Startup,
    Handshake,
    SignIn,
    #[default]
    #[serde(other)]
    None,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub struct AgentCapabilities {
    pub steering: bool,
    #[serde(rename = "promptCapabilities")]
    pub prompt: Option<PromptCapabilities>,
    #[serde(rename = "sessionCapabilities")]
    pub(crate) session: Option<SessionCapabilities>,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct SessionCapabilities {
    pub(crate) fork: Option<ForkCapability>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq)]
pub(crate) struct ForkCapability {}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub struct PromptCapabilities {
    pub image: Option<bool>,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(default)]
pub struct WaitItem {
    /// "wake", "reply" or the background work's own kind.
    pub kind: Box<str>,
    /// The chat a reply comes from.
    pub peer: Box<str>,
    pub until: Option<i64>,
}

// How long after a wake-up was due the gateway still lists it.
const WAKE_GRACE_MS: i64 = 2 * 60_000;

impl SessionRow {
    /// What an idle chat waits for: "2 background tasks · a reply from Ada". "now" is Unix time in milliseconds.
    pub fn waiting_for(&self, now: i64, name: &dyn Fn(&str) -> Option<String>) -> String {
        let open = || self.waiting.iter().filter(|item| item.until.is_none_or(|until| until == 0 || until > now));
        let mut parts = Vec::new();
        match open().filter(|item| !matches!(&*item.kind, "reply" | "wake")).count() {
            0 => {}
            1 => parts.push("1 background task".to_owned()),
            running => parts.push(format!("{running} background tasks")),
        }
        parts.extend(open().filter(|item| &*item.kind == "reply").map(|item| format!("a reply from {}", name(&item.peer).as_deref().unwrap_or("another chat"))));
        if let Some(until) = open().find(|item| &*item.kind == "wake").and_then(|item| item.until).filter(|until| *until > 0) {
            // The gateway counts a wake-up as open a while after it was due.
            let minutes = ((until - WAKE_GRACE_MS - now) as f64 / 60_000.0).round().max(0.0);
            parts.push(if minutes == 0.0 { "a wake-up soon".into() } else { format!("a wake-up in {minutes} m") });
        }
        parts.join(" · ")
    }

    fn same_session(&self, other: &Self) -> bool {
        self.id == other.id && self.node_id == other.node_id
    }
}

impl Default for SessionRow {
    fn default() -> Self {
        Self {
            id: "".into(),
            node_id: "".into(),
            name: "".into(),
            title: "".into(),
            directory: "".into(),
            project_key: "".into(),
            worktree_of: None,
            harness: "".into(),
            mode: "".into(),
            transport: "".into(),
            conversation_state: "".into(),
            launch_step: LaunchStep::None,
            running: false,
            interactive: None,
            restarting: false,
            resume_pending: false,
            tools: false,
            can_fork: false,
            reachable: true,
            parent_id: "".into(),
            origin_id: "".into(),
            started_by: None,
            started_at: None,
            last_used: None,
            last_sync: None,
            last_event_at: None,
            ended_at: None,
            archived_at: None,
            closed_at: None,
            last_seq: 0,
            agent_session_id: None,
            goal: None,
            waiting: Vec::new(),
            agent_capabilities: None,
        }
    }
}

pub struct Chat {
    pub session_id: Box<str>,
    pub items: Vec<ChatItem>,
    pub working: bool,
    pub needs_you: bool,
    pub steering: bool,
    pub commands: Vec<crate::conversation::Command>,
    pub file_hints: Vec<Box<str>>,
    pub config: Vec<ConfigSetting>,
    pub context: Option<Box<str>>,
    pub context_fraction: Option<f32>,
    pub context_detail: Option<Box<str>>,
    pub cost: Option<Box<str>>,
    pub agent_session_id: Option<Box<str>>,
    pub requests: Vec<Request>,
    pub diffs: Vec<crate::review::DiffFile>,
    pub move_step: Option<Box<str>>,
}

#[derive(Default)]
pub struct Request {
    pub id: Box<str>,
    pub subagent: Box<str>,
    /// Takes several of its options.
    pub multiple: bool,
    /// A page to open before answering.
    pub link: Option<Box<str>>,
    pub kind: RequestKind,
    pub title: Box<str>,
    pub detail: Option<Box<str>>,
    pub options: Vec<RequestOption>,
    pub fields: Vec<RequestField>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum RequestKind {
    #[default]
    Permission,
    Elicitation,
    SignIn,
}

#[derive(Default)]
pub struct RequestOption {
    pub id: Box<str>,
    pub label: Box<str>,
    /// What choosing it means.
    pub text: Box<str>,
    pub primary: bool,
    pub remembered: bool,
}

#[derive(Default)]
pub struct RequestField {
    pub id: Box<str>,
    pub label: Box<str>,
    pub text: Box<str>,
    /// Takes several of its choices.
    pub multiple: bool,
    pub kind: RequestFieldKind,
    pub required: bool,
}

#[derive(Default)]
pub enum RequestFieldKind {
    #[default]
    Text,
    Number,
    Boolean,
    Choices(Vec<RequestOption>),
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct ConfigSetting {
    pub name: Box<str>,
    pub id: Box<str>,
    pub role: ConfigRole,
    pub kind: ConfigKind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Deserialize, serde::Serialize)]
pub enum ConfigRole {
    Permissions,
    Model,
    Effort,
    Other,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub enum ConfigKind {
    Toggle(bool),
    Choice {
        selected: usize,
        choices: Vec<ConfigChoice>,
    },
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct ConfigChoice {
    pub id: Box<str>,
    pub name: Box<str>,
    pub group: Box<str>,
    pub unavailable: bool,
    pub disabled_reason: Option<Box<str>>,
    pub dangerous: bool,
}

pub struct ChatItem {
    pub seq: u64,
    pub ts: i64,
    pub kind: Box<str>,
    pub text: Option<Box<str>>,
    pub subagent: Option<Box<str>>,
    pub status: Option<Box<str>>,
    pub detail: Option<Box<str>>,
    pub target: Option<Box<str>>,
}

pub struct Store {
    pub auth: crate::auth::Auth,
    pub title: &'static str,
    pub gateways: Vec<Gateway>,
    pub sessions: Vec<SessionRow>,
    pub chats: Vec<Chat>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            auth: crate::auth::Auth::SignedOut,
            title: "Agentpack",
            gateways: Vec::new(),
            sessions: Vec::new(),
            chats: Vec::new(),
        }
    }
}

impl Store {
    pub fn toggle_title(&mut self) {
        self.title = if self.title == "Agentpack" {
            "Ready"
        } else {
            "Agentpack"
        };
    }
}

#[derive(Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct Gateway {
    pub id: Box<str>,
    pub name: Box<str>,
    pub online: bool,
    pub main: bool,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct SessionRow {
    pub id: Box<str>,
    pub node_id: Box<str>,
    pub name: Box<str>,
    pub directory: Box<str>,
    pub project_key: Box<str>,
    pub harness: Box<str>,
    pub mode: Box<str>,
    pub transport: Box<str>,
    pub conversation_state: Box<str>,
    pub running: bool,
    pub reachable: bool,
    pub parent_id: Box<str>,
    pub ended_at: Option<Box<str>>,
    pub archived_at: Option<Box<str>>,
    pub closed_at: Option<Box<str>>,
    pub last_seq: u64,
    pub waiting: Vec<WaitItem>,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct WaitItem {
    pub until: Option<i64>,
}

impl Default for SessionRow {
    fn default() -> Self {
        Self {
            id: "".into(),
            node_id: "".into(),
            name: "".into(),
            directory: "".into(),
            project_key: "".into(),
            harness: "".into(),
            mode: "".into(),
            transport: "".into(),
            conversation_state: "".into(),
            running: false,
            reachable: true,
            parent_id: "".into(),
            ended_at: None,
            archived_at: None,
            closed_at: None,
            last_seq: 0,
            waiting: Vec::new(),
        }
    }
}

pub struct Chat {
    pub session_id: Box<str>,
    pub items: Vec<ChatItem>,
    pub working: bool,
    pub needs_you: bool,
}

pub struct ChatItem {
    pub seq: u64,
    pub ts: i64,
    pub kind: Box<str>,
    pub text: Option<Box<str>>,
    pub subagent: Option<Box<str>>,
}

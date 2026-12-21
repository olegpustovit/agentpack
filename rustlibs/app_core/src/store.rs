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

#[derive(Clone)]
pub struct Gateway {
    pub id: Box<str>,
    pub name: Box<str>,
    pub online: bool,
    pub main: bool,
}

#[derive(Clone)]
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

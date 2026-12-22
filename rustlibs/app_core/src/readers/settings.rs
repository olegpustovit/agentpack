use crate::client::{Client, Error, Options, Timeout};
use serde::{Deserialize, Serialize};
use ureq::http::Method;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub running: bool,
    pub platform: Box<str>,
    /// Only a gateway that says no refuses.
    #[serde(default = "yes")]
    pub can_manage: bool,
    pub sharing_enabled: bool,
    pub allowed_peers: Option<Vec<Box<str>>>,
    pub public: Option<PublicAccess>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct PublicAccess {
    pub enabled: bool,
    pub origin: Option<Box<str>>,
    pub pinned: bool,
    pub candidate: Option<Box<str>>,
    pub catch_all: bool,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct AgentDefaults {
    pub agentpack_tools: bool,
    pub replace_subagents: bool,
    pub bypass_permissions: Option<bool>,
    pub auto_approve_helpers: Option<bool>,
    pub code_mode: Option<bool>,
    pub remote_commands: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum DefaultSetting {
    Permissions,
    Helpers,
    Tools,
    Subagents,
    CodeMode,
    RemoteCommands,
}

impl DefaultSetting {
    fn key(self) -> &'static str {
        match self {
            Self::Permissions => "bypass_permissions",
            Self::Helpers => "auto_approve_helpers",
            Self::Tools => "agentpack_tools",
            Self::Subagents => "replace_subagents",
            Self::CodeMode => "code_mode",
            Self::RemoteCommands => "remote_commands",
        }
    }
}

impl AgentDefaults {
    pub fn set(&mut self, setting: DefaultSetting, on: bool) {
        match setting {
            DefaultSetting::Permissions => self.bypass_permissions = Some(on),
            DefaultSetting::Helpers => self.auto_approve_helpers = Some(on),
            DefaultSetting::Tools => self.agentpack_tools = on,
            DefaultSetting::Subagents => self.replace_subagents = on,
            DefaultSetting::CodeMode => self.code_mode = Some(on),
            DefaultSetting::RemoteCommands => self.remote_commands = Some(on),
        }
    }
}

fn yes() -> bool { true }

impl Client {
    pub fn settings(&mut self) -> Result<Settings, Error> {
        super::decode(self.read("/api/settings", None, Timeout::Default)?)
    }

    pub fn agent_defaults(&mut self) -> Result<AgentDefaults, Error> {
        super::decode(self.read("/api/agents/defaults", None, Timeout::Default)?)
    }

    pub fn change_agent_default(&mut self, setting: DefaultSetting, on: bool) -> Result<AgentDefaults, Error> {
        let body = serde_json::json!({ (setting.key()): on }).to_string();
        super::decode(self.request(Method::PUT, "/api/agents/defaults", Some(body.as_bytes()), Options::default())?)
    }
}

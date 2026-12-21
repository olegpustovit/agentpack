use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub running: bool,
    pub platform: Box<str>,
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

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AgentDefaults {
    pub agentpack_tools: bool,
    pub replace_subagents: bool,
    pub bypass_permissions: bool,
    pub auto_approve_helpers: bool,
    pub code_mode: bool,
    pub remote_commands: bool,
}

impl Client {
    pub fn settings(&mut self) -> Result<Settings, Error> {
        super::decode(self.read("/api/settings", None, Timeout::Default)?)
    }

    pub fn agent_defaults(&mut self) -> Result<AgentDefaults, Error> {
        super::decode(self.read("/api/agents/defaults", None, Timeout::Default)?)
    }
}

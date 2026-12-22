use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Agents {
    pub agents: Option<Vec<Agent>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub id: Box<str>,
    pub name: Box<str>,
    pub seed: i64,
    pub harness: Box<str>,
    pub model: Box<str>,
    pub job: Box<str>,
    pub instructions: Box<str>,
    pub builds: Option<Box<str>>,
    pub builds_max: Option<u32>,
    pub handles: Option<Vec<Box<str>>>,
    pub rev: u64,
    pub retired_at: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Memories {
    pub memories: Option<Vec<Memory>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub id: Box<str>,
    pub scope: Box<str>,
    pub scope_id: Box<str>,
    pub kind: Box<str>,
    pub text: Box<str>,
    pub status: Box<str>,
    pub pinned: bool,
    pub recorded_at: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Wakes {
    pub wakes: Option<Vec<Wake>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Wake {
    pub id: Box<str>,
    pub agent_id: Box<str>,
    pub thread_id: Box<str>,
    pub name: Box<str>,
    pub kind: Box<str>,
    pub enabled: bool,
    pub next_due: Option<Box<str>>,
    pub last_status: Option<Box<str>>,
    pub rev: u64,
}

impl Client {
    pub fn crew_agents(&mut self) -> Result<Agents, Error> {
        super::decode(self.read("/api/crew/agents", None, Timeout::Default)?)
    }

    pub fn crew_memories(&mut self) -> Result<Memories, Error> {
        super::decode(self.read("/api/crew/memories", None, Timeout::Default)?)
    }

    pub fn crew_wakes(&mut self) -> Result<Wakes, Error> {
        super::decode(self.read("/api/crew/wakes", None, Timeout::Default)?)
    }
}

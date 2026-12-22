use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use serde::{Deserialize, Serialize};
use ureq::http::Method;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Agents {
    pub agents: Option<Vec<Agent>>,
}

/// A character's own drawing parameters, laid over its seed's; kept as sent, unknown ones included.
pub type Traits = serde_json::Map<String, serde_json::Value>;

/// Traits written as JSON.
pub fn traits(json: &str) -> Traits { serde_json::from_str(json).unwrap_or_default() }

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Agent {
    pub id: Box<str>,
    pub name: Box<str>,
    pub seed: i64,
    pub traits: Option<Traits>,
    pub harness: Box<str>,
    pub model: Box<str>,
    pub job: Box<str>,
    pub instructions: Box<str>,
    pub builds: Option<Box<str>>,
    pub builds_max: Option<u32>,
    pub workspace: Option<Workspace>,
    pub handles: Option<Vec<Box<str>>>,
    pub hands_off: Box<str>,
    pub done_when: Box<str>,
    pub projects: Option<Vec<AgentProject>>,
    pub exclude_projects: Option<Vec<Box<str>>>,
    pub exclude_machines: Option<Vec<Box<str>>>,
    pub connectors: Option<Vec<Box<str>>>,
    pub rev: u64,
    pub retired_at: Option<Box<str>>,
}

/// A project an agent's builds stay in, on `machines` or, when empty, on any.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct AgentProject {
    pub project_key: Box<str>,
    #[serde(deserialize_with = "or_empty")]
    pub machines: Vec<Box<str>>,
}

// The gateway writes an empty list as null.
fn or_empty<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Vec<Box<str>>, D::Error> {
    Ok(Option::deserialize(value)?.unwrap_or_default())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub node: Box<str>,
    pub path: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Memories {
    pub memories: Option<Vec<Memory>>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub id: Box<str>,
    pub scope: Box<str>,
    pub scope_id: Box<str>,
    pub kind: Box<str>,
    pub text: Box<str>,
    pub status: Box<str>,
    pub supersedes: Box<str>,
    pub pinned: bool,
    pub recorded_at: Box<str>,
    pub stated: bool,
    pub author: Box<str>,
    pub source_thread: Box<str>,
    pub source_seq: u64,
    pub source_quote: Box<str>,
}

#[cfg(test)]
#[test]
fn settings_memory_source_preserves_reported_thread_and_sequence() {
    let memory: Memory = serde_json::from_str(r#"{"id":"fact","text":"edited fact","stated":true,"source_thread":"thread","source_seq":17,"source_quote":"source excerpt"}"#).unwrap();
    assert!(memory.stated);
    assert_eq!(memory.text.as_ref(), "edited fact");
    assert_eq!(memory.source_thread.as_ref(), "thread");
    assert_eq!(memory.source_seq, 17);
    assert_eq!(memory.source_quote.as_ref(), "source excerpt");
    let legacy: Memory = serde_json::from_str(r#"{"id":"old","text":"older fact"}"#).unwrap();
    assert!(legacy.source_thread.is_empty());
    assert_eq!(legacy.source_seq, 0);
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Wakes {
    pub wakes: Option<Vec<Wake>>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Wake {
    pub id: Box<str>,
    pub agent_id: Box<str>,
    pub thread_id: Box<str>,
    pub name: Box<str>,
    pub kind: Box<str>,
    pub spec: WakeSchedule,
    pub enabled: bool,
    pub next_due: Option<Box<str>>,
    pub last_slot: Option<Box<str>>,
    pub failures: u32,
    pub last_status: Option<Box<str>>,
    pub rev: u64,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WakeSchedule {
    pub time: String,
    pub tz: String,
    pub project_key: String,
    pub repo: String,
    pub branch: String,
}

#[derive(Clone)]
pub struct WakeDraft {
    pub id: Option<Box<str>>,
    pub agent_id: Box<str>,
    pub thread_id: Box<str>,
    pub name: String,
    pub kind: Box<str>,
    pub spec: WakeSchedule,
    pub enabled: bool,
    pub rev: u64,
}

#[derive(Clone)]
pub struct WakeRun {
    pub id: Box<str>,
    key: Box<str>,
}

impl WakeRun {
    pub fn new(id: Box<str>) -> Self {
        Self { id, key: Box::default() }
    }
}

impl Client {
    pub fn run_crew_wake(&mut self, run: &mut WakeRun) -> Result<(), Error> {
        use crate::intents::{id_hex, new_id};
        if !valid_id(&run.id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        if run.key.is_empty() {
            run.key = id_hex(new_id().map_err(|_| ErrorKind::Storage)?).into();
        }
        self.request(
            Method::POST,
            &format!("/api/crew/wakes/{}/run", run.id),
            Some(b"{}"),
            Options { idempotency_key: Some(&run.key), timeout: Some(std::time::Duration::from_secs(15)), ..Options::default() },
        )?;
        Ok(())
    }

    pub fn set_crew_connectors(&mut self, agent: &str, rev: u64, connectors: &[Box<str>]) -> Result<Agent, Error> {
        if !valid_id(agent) || rev == 0 || connectors.len() > 64 || connectors.iter().any(|id| !valid_id(id)) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = serde_json::json!({"rev": rev, "connectors": connectors}).to_string();
        super::decode(self.request(
            Method::PATCH,
            &format!("/api/crew/agents/{agent}"),
            Some(body.as_bytes()),
            Options::default(),
        )?)
    }

    pub fn crew_agents(&mut self) -> Result<Agents, Error> {
        super::decode(self.read("/api/crew/agents", None, Timeout::Default)?)
    }

    pub fn crew_memories(&mut self) -> Result<Memories, Error> {
        super::decode(self.read("/api/crew/memories", None, Timeout::Default)?)
    }

    pub fn crew_wakes(&mut self) -> Result<Wakes, Error> {
        super::decode(self.read("/api/crew/wakes", None, Timeout::Default)?)
    }

    pub fn save_crew_wake(&mut self, wake: &WakeDraft) -> Result<Wake, Error> {
        if !valid_id(&wake.agent_id) || !valid_id(&wake.thread_id) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let (method, path) = match &wake.id {
            Some(id) if valid_id(id) => (Method::PATCH, format!("/api/crew/wakes/{id}")),
            Some(_) => return Err(ErrorKind::InvalidResponse.into()),
            None => (Method::POST, "/api/crew/wakes".into()),
        };
        let body = serde_json::json!({"agent_id":wake.agent_id,"thread_id":wake.thread_id,
            "name":wake.name.trim(),"kind":wake.kind,"spec":wake.spec,"enabled":wake.enabled,"rev":wake.rev}).to_string();
        super::decode(self.request(method, &path, Some(body.as_bytes()), Options::default())?)
    }

    pub fn delete_crew_wake(&mut self, id: &str, rev: u64) -> Result<(), Error> {
        if !valid_id(id) || rev == 0 {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.request(
            Method::DELETE,
            &format!("/api/crew/wakes/{id}?rev={rev}"),
            None,
            Options::default(),
        )?;
        Ok(())
    }
}

use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::conversation::valid_id;
use serde::Deserialize;
pub use serde_json::Value;
use std::time::Duration;
use ureq::http::Method;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Threads {
    pub threads: Option<Vec<Thread>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub id: Box<str>,
    pub title: Box<str>,
    pub lead: Box<str>,
    pub project_key: Box<str>,
    pub harness: Box<str>,
    #[serde(alias = "agents")]
    pub members: Option<Vec<Member>>,
    pub builds: Option<Vec<Build>>,
    pub working: Value,
    pub working_agent: Box<str>,
    pub asks: Value,
    pub asking_agent: Option<Box<str>>,
    pub working_builds: Option<u32>,
    pub last_turn: Option<Box<str>>,
    pub last_item: Option<Item>,
    pub archived_at: Option<Box<str>>,
    pub updated_at: Box<str>,
    pub rev: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Member {
    Legacy(Box<str>),
    Current {
        agent_id: Box<str>,
        active: Option<bool>,
    },
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Build {
    pub session_id: Box<str>,
    pub agent_id: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Items {
    pub items: Option<Vec<Item>>,
    pub high_water: u64,
    pub turns: Option<Vec<Turn>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: Box<str>,
    pub seq: u64,
    pub author_kind: Box<str>,
    pub author_id: Box<str>,
    pub at: Box<str>,
    pub kind: Box<str>,
    pub body: Value,
    pub turn_id: Option<Box<str>>,
    pub reply_to: Option<u64>,
    pub op_id: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Turn {
    pub id: Box<str>,
    pub agent_id: Box<str>,
    pub session_id: Option<Box<str>>,
    pub status: Option<Box<str>>,
    pub trigger_seq: Option<u64>,
    pub started_at: Option<Box<str>>,
    pub ended_at: Option<Box<str>>,
}

#[derive(Deserialize)]
pub struct Progress {
    pub turn_id: Box<str>,
    pub text: Box<str>,
}

#[derive(Clone)]
pub struct ThreadAnswer {
    pub thread: Box<str>,
    pub seq: u64,
    pub value: Box<str>,
    operation: Box<str>,
}

impl ThreadAnswer {
    pub fn new(thread: Box<str>, seq: u64, value: Box<str>) -> Self {
        Self { thread, seq, value, operation: Box::default() }
    }
}

impl Client {
    pub fn answer_crew_thread(&mut self, answer: &mut ThreadAnswer) -> Result<(), Error> {
        if !valid_id(&answer.thread) || answer.seq == 0 || answer.value.trim().is_empty() {
            return Err(ErrorKind::InvalidResponse.into());
        }
        if answer.operation.is_empty() {
            use crate::intents::{id_hex, new_id};
            answer.operation = id_hex(new_id().map_err(|_| ErrorKind::Storage)?).into();
        }
        let body = serde_json::json!({"value": answer.value, "op_id": answer.operation}).to_string();
        self.request(
            Method::POST,
            &format!("/api/crew/threads/{}/items/{}/answer", answer.thread, answer.seq),
            Some(body.as_bytes()),
            Options { timeout: Some(Duration::from_secs(15)), ..Options::default() },
        )?;
        Ok(())
    }

    pub fn crew_threads(&mut self) -> Result<Threads, Error> {
        super::decode(self.read("/api/crew/threads", None, Timeout::Default)?)
    }

    pub fn delete_crew_thread(&mut self, thread: &str) -> Result<(), Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.request(
            Method::DELETE,
            &format!("/api/crew/threads/{thread}"),
            None,
            Options { timeout: Some(Duration::from_secs(15)), ..Options::default() },
        )?;
        Ok(())
    }

    /// \`change\` is "stop" or "continue".
    pub fn change_crew_thread(&mut self, thread: &str, change: &'static str) -> Result<(), Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        self.request(
            Method::POST,
            &format!("/api/crew/threads/{thread}/{change}"),
            None,
            Options { timeout: Some(Duration::from_secs(15)), ..Options::default() },
        )?;
        Ok(())
    }

    pub fn set_crew_thread_harness(
        &mut self,
        thread: &str,
        rev: u64,
        harness: &str,
    ) -> Result<Thread, Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = serde_json::json!({"harness": harness, "model": "", "rev": rev});
        super::decode(self.request(
            Method::PATCH,
            &format!("/api/crew/threads/{thread}"),
            Some(body.to_string().as_bytes()),
            Options {
                timeout: Some(Duration::from_secs(15)),
                ..Options::default()
            },
        )?)
    }

    pub fn crew_items(&mut self, thread: &str, after: Option<u64>) -> Result<Items, Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let mut path = format!("/api/crew/threads/{thread}/items?limit=200");
        if let Some(after) = after {
            use std::fmt::Write;
            write!(path, "&after={after}").unwrap();
        }
        super::decode(self.read(&path, None, Timeout::Default)?)
    }

    pub fn crew_progress(&mut self, thread: &str) -> Result<Option<Progress>, Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        let body = self.read(&format!("/api/crew/threads/{thread}/progress"), None, Timeout::Default)?;
        if body.bytes.is_empty() {
            return Ok(None);
        }
        super::decode(body).map(Some)
    }

    pub(crate) fn crew_turns(&mut self, thread: &str) -> Result<Vec<Turn>, Error> {
        if !valid_id(thread) {
            return Err(ErrorKind::InvalidResponse.into());
        }
        // The gateway includes all turn headers independently of the timeline item limit.
        let items: Items = super::decode(self.read(
            &format!("/api/crew/threads/{thread}/items?limit=1"),
            None,
            Timeout::Default,
        )?)?;
        Ok(items.turns.unwrap_or_default())
    }
}

#[cfg(test)]
#[test]
fn readers_threads_accept_legacy_members_and_omitted_columns() {
    let rows: Threads = serde_json::from_str(r#"{"threads":[{"id":"thread","agents":["a",{"agent_id":"b"}],"working":{"agent_id":"b"},"future":"field"}]}"#).unwrap();
    let rows = rows.threads.unwrap();
    let members = rows[0].members.as_ref().unwrap();
    assert!(matches!(&members[0], Member::Legacy(id) if id.as_ref() == "a"));
    assert!(
        matches!(&members[1], Member::Current { agent_id, active: None } if agent_id.as_ref() == "b")
    );
    assert!(rows[0].archived_at.is_none());
}

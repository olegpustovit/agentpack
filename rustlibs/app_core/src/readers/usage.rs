use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub hourly: Option<Vec<Hour>>,
    pub sessions: Option<Vec<Session>>,
    pub samples: Option<Vec<Sample>>,
    pub coverage: Option<Vec<Coverage>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub node_id: Box<str>,
    pub harness: Box<str>,
    pub folder_id: Box<str>,
    pub model: Box<str>,
    pub turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: i64,
    pub agent_ms: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Hour {
    pub hour: i64,
    pub sessions: u64,
    #[serde(flatten)]
    pub metrics: Metrics,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Session {
    pub id: Box<str>,
    pub title: Box<str>,
    pub name: Box<str>,
    pub directory: Box<str>,
    pub started_ms: i64,
    pub last_event_ms: i64,
    #[serde(flatten)]
    pub metrics: Metrics,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Sample {
    pub hour: i64,
    pub node_id: Box<str>,
    pub harness: Box<str>,
    pub window_id: Box<str>,
    pub used_percent: Option<f64>,
    pub reset_at: i64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Coverage {
    pub node_id: Box<str>,
    pub state: Box<str>,
    pub last_sync: Option<Box<str>>,
}

impl Client {
    pub fn usage(&mut self, from_seconds: i64, to_seconds: i64) -> Result<Usage, Error> {
        let path = format!("/api/usage?from={from_seconds}&to={to_seconds}");
        super::decode(self.read(&path, None, Timeout::Default)?)
    }
}

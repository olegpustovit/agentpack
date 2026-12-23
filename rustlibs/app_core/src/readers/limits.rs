use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Limits {
    limits: Option<Vec<Limit>>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limit {
    pub node_id: Option<Box<str>>,
    pub harness: Box<str>,
    pub state: Box<str>,
    pub reachable: Option<bool>,
    pub plan: Option<Box<str>>,
    pub observed_at: Box<str>,
    pub error: Option<Box<str>>,
    pub windows: Option<Vec<Window>>,
    pub free_resets: Option<u64>,
    pub free_resets_until: Option<Box<str>>,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Window {
    pub id: Box<str>,
    pub label: Box<str>,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub reset_at: Option<Box<str>>,
    pub reset_text: Option<Box<str>>,
    pub duration_seconds: Option<i64>,
}

impl Client {
    pub fn limits(&mut self, node: Option<&str>) -> Result<Vec<Limit>, Error> {
        self.read_limits("/api/limits", node)
    }

    pub(crate) fn cached_limits(&mut self) -> Result<Vec<Limit>, Error> {
        self.read_limits("/api/limits?cached=1", None)
    }

    fn read_limits(&mut self, path: &str, node: Option<&str>) -> Result<Vec<Limit>, Error> {
        let result: Limits = super::decode(self.read(path, node, Timeout::Default)?)?;
        Ok(result.limits.unwrap_or_default())
    }
}

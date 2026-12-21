use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Limits {
    limits: Option<Vec<Limit>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Limit {
    pub node_id: Option<Box<str>>,
    pub harness: Box<str>,
    pub state: Box<str>,
    pub reachable: Option<bool>,
    pub plan: Option<Box<str>>,
    pub observed_at: Box<str>,
    pub windows: Option<Vec<Window>>,
}

#[derive(Default, Deserialize)]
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
        let result: Limits = super::decode(self.read("/api/limits", node, Timeout::Default)?)?;
        Ok(result.limits.unwrap_or_default())
    }
}

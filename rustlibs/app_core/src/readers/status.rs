use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Status {
    pub joining: bool,
    pub join_phase: Option<Box<str>>,
    pub node_name: Option<Box<str>>,
    pub claimed: bool,
    pub legacy: bool,
    pub authenticated: bool,
    pub email: Box<str>,
}

impl Client {
    pub fn status(&mut self) -> Result<Status, Error> {
        super::decode(self.read("/api/status", None, Timeout::Default)?)
    }
}

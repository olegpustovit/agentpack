use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Status {
    pub joining: bool,
    pub join_phase: Option<Box<str>>,
    pub node_name: Option<Box<str>>,
    pub claimed: bool,
    pub legacy: bool,
    /// The gateway's machine has no network, so it cannot tell whether any other machine is online.
    pub offline: bool,
    pub authenticated: bool,
    pub email: Box<str>,
}

impl Client {
    pub fn status(&mut self) -> Result<Status, Error> {
        let status: Status = super::decode(self.read("/api/status", None, Timeout::Default)?)?;
        if !status.authenticated && self.auth() == crate::auth::Auth::SignedIn {
            self.invalidate_token()?;
        }
        Ok(status)
    }
}

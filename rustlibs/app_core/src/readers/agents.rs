use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Accounts {
    agents: Option<Vec<AgentAccount>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct AgentAccount {
    pub harness: Box<str>,
    pub installed: bool,
    pub signed_in: bool,
    pub label: Option<Box<str>>,
    pub methods: Option<Vec<SignInMethod>>,
    pub sign_out: bool,
    pub check_required: bool,
    pub error: Option<Box<str>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SignInMethod {
    pub id: Box<str>,
    pub label: Box<str>,
}

impl Client {
    pub fn agents(&mut self, node: Option<&str>, fresh: bool) -> Result<Vec<AgentAccount>, Error> {
        let (path, timeout) = if fresh {
            ("/api/agents?fresh=1", Timeout::Minute)
        } else {
            ("/api/agents", Timeout::Default)
        };
        let accounts: Accounts = super::decode(self.read(path, node, timeout)?)?;
        Ok(accounts.agents.unwrap_or_default())
    }
}

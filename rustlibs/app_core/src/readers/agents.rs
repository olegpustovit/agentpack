use crate::client::{Client, Error, Timeout};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Accounts {
    agents: Option<Vec<AgentAccount>>,
}

#[derive(serde::Serialize, Clone, Default, Deserialize)]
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

#[derive(serde::Serialize, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SignInMethod {
    pub id: Box<str>,
    pub label: Box<str>,
}

#[derive(Deserialize)]
pub struct SharedSignIn {
    pub harness: Box<str>,
    pub state: SharedSignInState,
    pub publisher_node: Option<Box<str>>,
    pub expires_at: Option<Box<str>>,
    /// The machine that keeps it fresh.
    #[serde(default)]
    pub renewer_node: Option<Box<str>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SharedSignInState {
    Shared,
    Stopped,
    Expired,
    #[serde(other)]
    None,
}

impl Client {
    pub fn shared_agent_sign_ins(&mut self) -> Result<Vec<SharedSignIn>, Error> {
        #[derive(Deserialize)]
        struct Shared {
            agents: Vec<SharedSignIn>,
        }
        Ok(super::decode::<Shared>(self.read("/api/agents/shared", None, Timeout::Default)?)?.agents)
    }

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

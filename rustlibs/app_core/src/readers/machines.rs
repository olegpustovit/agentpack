use crate::client::{Client, Error, Timeout};
use crate::store::Gateway;
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Identity {
    pub node: Gateway,
    pub auth: Box<str>,
    pub tailscale_user: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct MachineInfo {
    pub version: Box<str>,
    pub os: Box<str>,
    pub arch: Box<str>,
    pub cores: u32,
    pub memory: Option<u64>,
    pub disk_free: Option<u64>,
    pub disk_total: Option<u64>,
    pub agents: Option<Vec<MachineAgent>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct MachineAgent {
    pub harness: Box<str>,
    pub installed: bool,
    pub version: Option<Box<str>>,
}

impl Client {
    pub fn identity(&mut self) -> Result<Identity, Error> {
        super::decode(self.read("/api/identity", None, Timeout::Default)?)
    }

    pub fn machine_info(&mut self, node: Option<&str>, fresh: bool) -> Result<MachineInfo, Error> {
        let path = if fresh {
            "/api/machine?fresh=1"
        } else {
            "/api/machine"
        };
        super::decode(self.read(path, node, Timeout::Default)?)
    }

    pub fn nodes(&mut self) -> Result<Vec<Gateway>, Error> {
        Ok(super::decode::<Option<Vec<Gateway>>>(self.read(
            "/api/nodes",
            None,
            Timeout::Default,
        )?)?
        .unwrap_or_default())
    }
}

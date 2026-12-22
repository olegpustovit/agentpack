use crate::client::{Client, Error, ErrorKind, Options, Timeout};
use crate::store::Gateway;
use serde::Deserialize;
use std::time::Duration;
use ureq::http::Method;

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

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct UpdateStatus {
    pub state: Box<str>,
    pub phase: Box<str>,
    pub version: Box<str>,
    pub error: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Worktrees {
    pub git: bool,
    pub worktrees: Vec<Worktree>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Worktree {
    pub path: Box<str>,
    pub main: Box<str>,
    pub branch: Box<str>,
    pub running: u32,
    pub idle: bool,
    pub dirty: u32,
    pub untracked: u32,
    pub size: u64,
    pub last_used: Option<Box<str>>,
    pub unpushed: u32,
    pub merged: bool,
    pub parked: bool,
    pub orphaned: bool,
    pub error: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct WorktreeSettings {
    pub folder: Box<str>,
    pub clean_after: Box<str>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Topology {
    pub peers: Option<Vec<TopologyPeer>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct TopologyPeer {
    pub id: Box<str>,
    pub connection: Box<str>,
    pub last_seen: Option<Box<str>>,
}

pub enum WorktreeAction {
    Clean,
    Remove { path: Box<str>, discard: bool },
    CheckRemoval(Box<str>),
    Push(Box<str>),
    SetFolder(Box<str>),
    SetCleanup(&'static str),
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

    /// Every tailnet gateway, including those outside the mesh.
    pub fn discover_nodes(&mut self) -> Result<Vec<Gateway>, Error> {
        Ok(super::decode::<Option<Vec<Gateway>>>(self.read("/api/nodes?discover=1", None, Timeout::Default)?)?.unwrap_or_default())
    }

    pub fn topology(&mut self) -> Result<Topology, Error> {
        super::decode(self.read("/api/topology", None, Timeout::Default)?)
    }

    pub fn latest_version(&mut self) -> Result<Box<str>, Error> {
        #[derive(Deserialize)]
        struct Latest { version: Box<str> }
        Ok(super::decode::<Latest>(self.read("/api/version/latest", None, Timeout::Default)?)?.version)
    }

    pub fn sync_peer(&mut self, id: &str) -> Result<(), Error> {
        let body = serde_json::json!({"peer": id}).to_string();
        self.post_node("/api/library/replication/sync", Some(body.as_bytes()))
    }

    /// Stops the gateway's own chats; those owned by another device keep running.
    pub fn stop_chats(&mut self) -> Result<(), Error> { self.post_node("/api/node/stop-agents", None) }

    pub fn stop_gateway(&mut self) -> Result<(), Error> { self.post_node("/api/node/stop", None) }

    fn post_node(&mut self, path: &str, body: Option<&[u8]>) -> Result<(), Error> {
        self.request(Method::POST, path, body, Options { timeout: Some(Timeout::Long.duration()), ..Options::default() }).map(drop)
    }

    pub fn machine_update(&mut self, node: &str) -> Result<UpdateStatus, Error> {
        super::decode(self.read("/api/node/update", Some(node), Timeout::Default)?)
    }

    pub fn start_machine_update(&mut self, node: &str) -> Result<UpdateStatus, Error> {
        super::decode(self.request(
            Method::POST,
            "/api/node/update",
            None,
            Options {
                node: Some(node),
                timeout: Some(Duration::from_secs(30)),
                ..Options::default()
            },
        )?)
    }

    pub fn machine_worktrees(&mut self, node: &str) -> Result<Worktrees, Error> {
        super::decode(self.read("/api/worktrees", Some(node), Timeout::Default)?)
    }

    pub fn machine_worktree_settings(&mut self, node: &str) -> Result<WorktreeSettings, Error> {
        super::decode(self.read("/api/worktrees/settings", Some(node), Timeout::Default)?)
    }

    pub fn change_worktrees(&mut self, node: &str, action: WorktreeAction) -> Result<(), Error> {
        self.change_worktrees_with_receipt(node, action, None)
    }

    pub(crate) fn set_worktree_cleanup(&mut self, node: &str, clean_after: &str, id: Option<&str>) -> Result<(), Error> {
        let body = serde_json::json!({"clean_after": clean_after}).to_string();
        self.request(Method::PUT, "/api/worktrees/settings", Some(body.as_bytes()), Options {
            node: Some(node), timeout: Some(Timeout::Long.duration()), idempotency_key: id, ..Options::default()
        }).map(drop)
    }

    pub fn change_worktrees_with_receipt(&mut self, node: &str, action: WorktreeAction, id: Option<&str>) -> Result<(), Error> {
        use serde_json::json;
        let mut removing = None;
        let (method, path, body) = match action {
            WorktreeAction::Clean => (Method::POST, "/api/worktrees/clean", None),
            WorktreeAction::Remove { path, discard } => {
                let body = json!({"path":path,"discard":discard});
                removing = Some(path);
                (Method::POST, "/api/worktrees/remove", Some(body))
            }
            WorktreeAction::CheckRemoval(path) => return self.check_worktree_removal(node, &path),
            WorktreeAction::Push(path) => (
                Method::POST,
                "/api/worktrees/push",
                Some(json!({"path":path})),
            ),
            WorktreeAction::SetFolder(folder) => (
                Method::PUT,
                "/api/worktrees/settings",
                Some(json!({"folder":folder})),
            ),
            WorktreeAction::SetCleanup(clean_after) => return self.set_worktree_cleanup(node, clean_after, id),
        };
        let body = body.map(|body| body.to_string());
        let result = self.request(
            method,
            path,
            body.as_deref().map(str::as_bytes),
            Options {
                node: Some(node),
                timeout: Some(Timeout::Long.duration()),
                idempotency_key: id,
                ..Options::default()
            },
        ).map(|_| ());
        if let (Some(path), Err(error)) = (removing, &result) {
            if matches!(error.kind, ErrorKind::Unreachable | ErrorKind::Status(500..=599)) {
                match self.check_worktree_removal(node, &path) {
                    Ok(()) => return Ok(()),
                    Err(read) if read.kind == ErrorKind::SignedOut => return Err(read),
                    _ => (),
                }
            }
        }
        result
    }

    fn check_worktree_removal(&mut self, node: &str, path: &str) -> Result<(), Error> {
        #[derive(Deserialize)]
        struct Outcome { removed: bool }

        let endpoint = format!("/api/worktrees/remove?path={}", super::query_value(path));
        let row: Outcome = super::decode(self.read(&endpoint, Some(node), Timeout::Default)?)?;
        if row.removed { Ok(()) } else { Err(ErrorKind::WorktreeStillPresent.into()) }
    }
}

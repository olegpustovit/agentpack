use super::{files, worker_roots};
use crate::pm::frozen::{self, Prepared};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) const TARGET: &str = "managed";
pub(crate) const HOOKS: &str = "hooks/managed.json";
pub(crate) const CODE_SERVERS: &str = "mcp-code-servers.json";

#[cfg(test)]
mod tests;

/// Keep this value alive while a session or its tools use any staged resources.
pub struct ManagedStaging {
    bundle: PathBuf,
    prepared: Prepared,
}

pub fn prepare_managed(
    definition: &Path,
    workspace: &Path,
    mode: &str,
) -> Result<ManagedStaging, String> {
    let (definition, workspace, mode) = worker_roots(definition, workspace, mode)?;
    let prepared = frozen::prepare_managed(&definition, &workspace, mode)?;
    Ok(ManagedStaging {
        bundle: prepared.root.join(TARGET),
        prepared,
    })
}

impl ManagedStaging {
    pub fn generation(&self) -> &Path {
        &self.prepared.root
    }

    pub fn bundle(&self) -> &Path {
        &self.bundle
    }

    pub fn stamp(&self) -> &str {
        &self.prepared.stamp
    }

    pub fn warm(&self) -> bool {
        self.prepared.warm
    }

    pub fn instructions(&self) -> Result<String, String> {
        String::from_utf8(files::read_regular(&self.bundle.join("AGENTS.md"))?.unwrap_or_default())
            .map_err(|_| "invalid managed instructions encoding".into())
    }

    /// Ordered, normalized hook execution specifications for gateway authorization.
    pub fn hooks(&self) -> Result<Vec<Value>, String> {
        let Some(bytes) = files::read_regular(&self.bundle.join(HOOKS))? else {
            return Ok(Vec::new());
        };
        serde_json::from_slice(&bytes).map_err(|_| "invalid managed hook plan".into())
    }

    /// Private gateway configuration. Check current authorization before exposing or dispatching tools.
    pub fn mcp(&self) -> Result<Option<Value>, String> {
        files::read_regular_up_to(&self.bundle.join(super::mcp::NATIVE_INPUT), 1 << 20)?
            .map(|bytes| {
                serde_json::from_slice(&bytes)
                    .map_err(|_| "invalid managed MCP configuration".into())
            })
            .transpose()
    }

    /// Canonical names-to-CodeServer JSON for the gateway.
    pub fn code_servers(&self) -> Result<Option<Vec<u8>>, String> {
        files::read_regular_up_to(&self.bundle.join(CODE_SERVERS), 1 << 20)
    }
}

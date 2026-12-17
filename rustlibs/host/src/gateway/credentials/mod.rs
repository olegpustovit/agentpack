//! WP11: Credentials host layer — agent sign-ins, Git identities, MCP credentials,
//! OAuth logins/rotations, env connections, and Vault fence, all through libap_secrets.

pub(crate) mod agent_login;
pub(crate) mod agent_sync;
pub(crate) mod git_cli;
pub(crate) mod git_identities;
pub(crate) mod harnesses;
pub(crate) mod mcp;
pub(crate) mod mcp_cli;
pub(crate) mod secrets;
pub(crate) mod vault_fence;

#[cfg(test)]
mod tests;

use crate::gateway::{self, http::Call, lifecycle, Failure, Request};
use crate::libraries::Handle;
use serde::de::DeserializeOwned;
use std::io::Read;
use std::path::Path;

const BODY_LIMIT: u64 = 1 << 20;

#[derive(Default)]
pub(crate) struct Credentials {
    secrets_lib: Option<crate::libraries::VerifiedLibrary>,
    pub(crate) agents: agent_login::AgentAccountsState,
    pub(crate) github_logins: git_identities::GitHubLogins,
    pub(crate) mcp: mcp::McpBroker,
}

impl Credentials {
    pub(crate) fn codec(&mut self) -> Result<secrets::SecretsCodec, String> {
        if self.secrets_lib.is_none() {
            self.secrets_lib = Some(crate::libraries::load_pinned("secrets")?);
        }
        secrets::SecretsCodec::from_verified(self.secrets_lib.as_ref().unwrap())
    }
}

pub(in crate::gateway) fn read_json_limit<T: DeserializeOwned>(
    request: &mut Request,
    limit: u64,
) -> Result<T, Failure> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| (400, "invalid request"))?;
    if bytes.len() as u64 > limit {
        return Err((400, "invalid request"));
    }
    serde_json::from_slice(&bytes).map_err(|_| (400, "invalid request"))
}

pub(in crate::gateway) fn read_json<T: DeserializeOwned>(request: &mut Request) -> Result<T, Failure> {
    read_json_limit(request, BODY_LIMIT)
}

pub(in crate::gateway) fn require_enabled_account(
    db: &mut Handle,
    call: &Call,
) -> Result<lifecycle::LocalAccount, Failure> {
    let acct = gateway::account(db, call)?;
    if acct.email.is_empty() {
        return Err((403, "an enabled account is required for MCP credentials"));
    }
    Ok(acct)
}

pub(crate) fn node_id(db: &mut Handle) -> Result<String, Failure> {
    let mut out = None;
    crate::state::bound_rows(
        db,
        crate::state::DB_PREPARE,
        b"SELECT node_id FROM local_node WHERE id=1",
        &[],
        1,
        |row| {
            out = Some(crate::state::db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    out.filter(|s| !s.is_empty()).ok_or(gateway::UNAVAILABLE)
}

/// Whether a gateway whose state lives in `home` may read, renew, lend or replace the agent sign-ins
/// under the user's home (Go's `paths.OwnsAgentCredentials`). A home in the temporary directory
/// other than the default one belongs to a test or fixture: it owns them only when the user's home
/// is temporary too.
pub(crate) fn owns_agent_credentials(home: &Path) -> bool {
    let resolved = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let temp = std::env::temp_dir();
    // Both spellings: macOS links /var, and the path need not exist yet.
    let inside =
        |path: &Path| path.starts_with(&temp) || resolved(path).starts_with(resolved(&temp));
    crate::libraries::default_agentpack_home()
        .is_some_and(|default| resolved(&default) == resolved(home))
        || !inside(home)
        || harnesses::user_home_dir().is_some_and(|user| inside(&user))
}

/// Records a background loop's refusal to touch sign-ins a temporary home does not own.
pub(crate) fn may_touch_agent_credentials(
    home: &Path,
    logs: &crate::state::obs::runtime::Runtime,
    name: &str,
) -> bool {
    if owns_agent_credentials(home) {
        return true;
    }
    let mut event = crate::state::obs::Event::new(&logs.node, "gateway", "gateway", name, "");
    event.fail("a gateway in a temporary home leaves the user's agent sign-ins alone");
    logs.record(event);
    false
}

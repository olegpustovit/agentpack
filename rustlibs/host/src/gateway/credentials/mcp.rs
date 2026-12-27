//! MCP credentials, OAuth logins/refresh/revocation, approvals, static/env connections,
//! and GET /api/sessions/{id}/agent-env — all sealed through libap_secrets ops 3,4,6,8,9,10,13,14.

use super::agent_sync::{MainRoles, Settled, SettledCheck, reload_sessions_for_credential, renewal_turn};
use super::git_identities::session_git_env;
use super::secrets::{
    SecretRecord, SecretsCodec, VAULT_SEAL_FORMAT, VaultEnvelope, load_mesh_secret_key, random_hex,
};
use super::vault_fence::{is_sealed_cell, vault_authority_staged};
use crate::gateway::{self, Failure, Gateway, Reply, Request, http::Call};
use crate::libraries::Handle;
use crate::state::obs::{Event, runtime::Runtime};
use crate::state::{
    DB_EXEC, DB_PREPARE, bound_rows, db_string, execute, integer, take_integer, text_param,
};
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

pub(crate) const MCP_STATUS_CONNECTED: &str = "connected";
pub(crate) const MCP_STATUS_EXPIRED: &str = "expired";
pub(crate) const AGENT_SHARED_MODULE: &str = "agentpack:agents";
const VAULT_LINK: &str = "agentpack://system/vault";
const MCP_LOGIN_LIFETIME: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpToken {
    pub(crate) access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) token_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) issued_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) expiry: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpOAuthClient {
    #[serde(default)]
    pub(crate) client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) client_secret: String,
    #[serde(default)]
    pub(crate) auth_url: String,
    #[serde(default)]
    pub(crate) token_url: String,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub(crate) auth_style: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) redirect_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) issuer: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) revocation_url: String,
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpCredentialState {
    #[serde(default)]
    pub(crate) generation: i64,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) token: Option<McpToken>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) renewer: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) updated_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) updated_by: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpRecord {
    #[serde(default)]
    pub(crate) client: McpOAuthClient,
    #[serde(default)]
    pub(crate) state: McpCredentialState,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpSealedCell {
    #[serde(flatten)]
    pub(crate) envelope: VaultEnvelope,
    pub(crate) generation: i64,
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) issuer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) names: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct McpCredentialRow {
    pub(crate) id: String,
    pub(crate) match_url: String,
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) account: String,
    pub(crate) client_raw: String,
    pub(crate) state_raw: String,
    pub(crate) created_node: String,
    pub(crate) created_at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct McpCredentialInfo {
    pub(crate) id: String,
    #[serde(rename = "match", default, skip_serializing_if = "String::is_empty")]
    pub(crate) match_url: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) account: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) issuer: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) created_node: String,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) plugins: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct PendingMcpLogin {
    pub(crate) id: String,
    pub(crate) account: String,
    pub(crate) state_nonce: String,
    pub(crate) match_url: String,
    pub(crate) label: String,
    pub(crate) return_to: String,
    pub(crate) status: String,
    pub(crate) error: String,
    pub(crate) credential_id: String,
    pub(crate) code: Option<String>,
    pub(crate) callback_error: Option<String>,
}

#[derive(Default)]
pub(crate) struct McpBroker {
    pub(crate) logins: Arc<Mutex<BTreeMap<String, PendingMcpLogin>>>,
    pub(crate) login_cond: Arc<Condvar>,
    pub(crate) refresh_locks: RefreshLocks,
    pub(in crate::gateway) fresh: BTreeMap<(String, String), Delivery>,
    pub(in crate::gateway) settled: Option<SettledCheck>,
}

/// One renewal of a credential at a time in this process. Load the row after taking its lock.
#[derive(Clone, Default)]
pub(crate) struct RefreshLocks(Arc<Mutex<BTreeMap<String, Arc<Mutex<()>>>>>);

impl RefreshLocks {
    fn of(&self, id: &str) -> Arc<Mutex<()>> {
        let mut map = self.0.lock().unwrap();
        map.entry(id.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
}

impl McpBroker {
    fn settled(&self, db: &mut Handle) -> Settled {
        self.settled.as_ref().map_or(Settled::YES, |check| check(db))
    }
}

pub(crate) fn mcp_seal_record<'a>(
    account: &'a str,
    id: &'a str,
    revision: u64,
) -> SecretRecord<'a> {
    SecretRecord {
        table: "mcp_credentials",
        account,
        row: id,
        revision,
    }
}

pub(crate) fn login_url(raw: &str) -> Result<String, String> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "invalid MCP URL")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("MCP URL must not embed credentials".into());
    }
    let mut canonical = canonical_mcp_url(raw)?;
    if let Some(query) = url.query().filter(|query| !query.is_empty()) {
        canonical.push('?');
        canonical.push_str(query);
    }
    Ok(canonical)
}

pub(crate) fn canonical_mcp_url(raw: &str) -> Result<String, String> {
    let parsed = url::Url::parse(raw.trim()).map_err(|_| "invalid MCP server URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("MCP server URL must use http or https".into());
    }
    let host = parsed
        .host_str()
        .ok_or("MCP server URL requires a host")?
        .to_ascii_lowercase();
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = parsed.path().trim_end_matches('/');
    Ok(format!("{}://{host}{port}{path}", parsed.scheme()))
}

pub(in crate::gateway) fn validate_project_login(
    db: &mut Handle,
    account: &str,
    raw_url: &str,
    id: &str,
) -> Result<String, Failure> {
    const INVALID: Failure = (400, "an http(s) MCP URL is required");
    let parsed = url::Url::parse(raw_url.trim()).map_err(|_| INVALID)?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(INVALID);
    }
    let mut canonical = canonical_mcp_url(raw_url).map_err(|_| INVALID)?;
    if let Some(query) = parsed.query().filter(|query| !query.is_empty()) {
        canonical.push('?');
        canonical.push_str(query);
    }
    if !id.is_empty() && gateway::integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM mcp_credentials WHERE id=? AND account=? AND match=? AND kind<>'env')",
        &[&text_param(id), &text_param(account), &text_param(&canonical)],
    ).map_err(|_| gateway::UNAVAILABLE)? != Some(1) {
        return Err((404, "MCP credential not found"));
    }
    Ok(canonical)
}

fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn reserved_agent_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(upper.as_str(), "PATH" | "HOME" | "SHELL")
        || ["LD_", "DYLD_", "AGENTPACK_", "GIT_"]
            .iter()
            .any(|prefix| upper.starts_with(prefix))
}

pub(in crate::gateway) fn load_mcp_row(
    db: &mut Handle,
    id: &str,
) -> Result<Option<McpCredentialRow>, Failure> {
    let mut out = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id, match, kind, label, account, client, state, created_node, created_at FROM mcp_credentials WHERE id=?",
        &[&text_param(id)],
        9,
        |row| {
            out = Some(McpCredentialRow {
                id: db_string(row)?,
                match_url: db_string(row)?,
                kind: db_string(row)?,
                label: db_string(row)?,
                account: db_string(row)?,
                client_raw: db_string(row)?,
                state_raw: db_string(row)?,
                created_node: db_string(row)?,
                created_at: take_integer(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(out)
}

pub(in crate::gateway) fn load_mcp_approvals(
    db: &mut Handle,
    credential_id: &str,
) -> Result<Vec<String>, Failure> {
    let mut out = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT module FROM mcp_credential_approvals WHERE credential_id=? ORDER BY module",
        &[&text_param(credential_id)],
        1,
        |row| {
            out.push(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(out)
}

fn info_from_row(db: &mut Handle, row: &McpCredentialRow) -> Result<McpCredentialInfo, Failure> {
    let plugins = load_mcp_approvals(db, &row.id)?;
    let created_at = DateTime::from_timestamp_millis(row.created_at)
        .unwrap_or(DateTime::UNIX_EPOCH)
        .to_rfc3339();
    if is_sealed_cell(&row.state_raw) {
        let cell: McpSealedCell = serde_json::from_str(&row.state_raw).unwrap_or_default();
        return Ok(McpCredentialInfo {
            id: row.id.clone(),
            match_url: row.match_url.clone(),
            kind: row.kind.clone(),
            label: row.label.clone(),
            account: row.account.clone(),
            status: cell.status,
            names: cell.names,
            expires_at: cell.expires_at,
            issuer: cell.issuer,
            created_node: row.created_node.clone(),
            created_at,
            plugins,
        });
    }
    let state: McpCredentialState = serde_json::from_str(&row.state_raw).unwrap_or_default();
    let client: McpOAuthClient = if row.client_raw.is_empty() {
        McpOAuthClient::default()
    } else {
        serde_json::from_str(&row.client_raw).unwrap_or_default()
    };
    let mut names = BTreeSet::new();
    for k in state.headers.keys().chain(state.env.keys()) {
        names.insert(k.clone());
    }
    let expires_at = state
        .token
        .as_ref()
        .map(|t| t.expiry.clone())
        .filter(|s| !s.is_empty());
    Ok(McpCredentialInfo {
        id: row.id.clone(),
        match_url: row.match_url.clone(),
        kind: row.kind.clone(),
        label: row.label.clone(),
        account: row.account.clone(),
        status: state.status,
        names: names.into_iter().collect(),
        expires_at,
        issuer: client.issuer,
        created_node: row.created_node.clone(),
        created_at,
        plugins,
    })
}

fn open_mcp_record(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    row: &McpCredentialRow,
) -> Result<(McpRecord, Option<u64>), String> {
    if is_sealed_cell(&row.state_raw) {
        let cell: McpSealedCell =
            serde_json::from_str(&row.state_raw).map_err(|_| "invalid sealed MCP cell")?;
        let mesh_key = load_mesh_secret_key(home)?;
        let c = codec
            .as_mut()
            .ok_or("libap_secrets is required to open sealed MCP credentials")?;
        let rec = mcp_seal_record(&row.account, &row.id, cell.envelope.seal_revision);
        let plain = c.open(&rec, &mesh_key, &cell.envelope.sealed_payload)?;
        let parsed: McpRecord =
            serde_json::from_slice(&plain).map_err(|_| "invalid sealed MCP payload")?;
        return Ok((parsed, Some(cell.envelope.seal_revision)));
    }
    let client: McpOAuthClient = if row.client_raw.is_empty() {
        McpOAuthClient::default()
    } else {
        serde_json::from_str(&row.client_raw).map_err(|_| "unreadable MCP client")?
    };
    let state: McpCredentialState =
        serde_json::from_str(&row.state_raw).map_err(|_| "unreadable MCP state")?;
    Ok((McpRecord { client, state }, None))
}

fn encode_mcp_storage(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    account: &str,
    id: &str,
    prev_seal_rev: Option<u64>,
    record: &McpRecord,
    seal: bool,
) -> Result<(String, String), String> {
    if !seal {
        let client = if record.client.client_id.is_empty() && record.client.token_url.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&record.client).map_err(|e| e.to_string())?
        };
        let state = serde_json::to_string(&record.state).map_err(|e| e.to_string())?;
        return Ok((client, state));
    }
    let mesh_key = load_mesh_secret_key(home)?;
    let c = codec
        .as_mut()
        .ok_or("libap_secrets is required to seal MCP credentials")?;
    let rev = prev_seal_rev.unwrap_or(0) + 1;
    let plain = Zeroizing::new(serde_json::to_vec(record).map_err(|e| e.to_string())?);
    let rec = mcp_seal_record(account, id, rev);
    let payload = c.seal(&rec, &mesh_key, &plain)?;
    let mut names = BTreeSet::new();
    for k in record.state.headers.keys().chain(record.state.env.keys()) {
        names.insert(k.clone());
    }
    let expires_at = record
        .state
        .token
        .as_ref()
        .map(|t| t.expiry.clone())
        .filter(|s| !s.is_empty());
    let cell = McpSealedCell {
        envelope: VaultEnvelope {
            seal_format: VAULT_SEAL_FORMAT,
            seal_revision: rev,
            sealed_payload: payload,
        },
        generation: record.state.generation,
        status: record.state.status.clone(),
        issuer: record.client.issuer.clone(),
        expires_at,
        names: names.into_iter().collect(),
    };
    let state_json = serde_json::to_string(&cell).map_err(|e| e.to_string())?;
    Ok((String::new(), state_json))
}

fn account_rows(db: &mut Handle, account: &str) -> Result<Vec<McpCredentialRow>, Failure> {
    let mut rows = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id, match, kind, label, account, client, state, created_node, created_at FROM mcp_credentials WHERE account=? ORDER BY created_at, id",
        &[&text_param(account)],
        9,
        |row| {
            rows.push(McpCredentialRow {
                id: db_string(row)?,
                match_url: db_string(row)?,
                kind: db_string(row)?,
                label: db_string(row)?,
                account: db_string(row)?,
                client_raw: db_string(row)?,
                state_raw: db_string(row)?,
                created_node: db_string(row)?,
                created_at: take_integer(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(rows)
}

pub(in crate::gateway) struct McpChoice {
    pub id: String,
    pub match_url: String,
    pub kind: String,
    pub label: String,
}

pub(in crate::gateway) fn credential_choices(db: &mut Handle, account: &str) -> Result<Vec<McpChoice>, Failure> {
    let mut choices = Vec::new();
    bound_rows(db, DB_PREPARE, b"SELECT id,match,kind,label FROM mcp_credentials WHERE account=?
        ORDER BY CASE (CASE WHEN json_valid(state) THEN json_extract(state,'$.status') END)
            WHEN 'connected' THEN 0 WHEN 'expired' THEN 2 ELSE 1 END, created_at, id",
        &[&text_param(account)], 4, |row| {
            choices.push(McpChoice { id: db_string(row)?, match_url: db_string(row)?, kind: db_string(row)?, label: db_string(row)? });
            Ok(())
        }).map_err(|_| gateway::UNAVAILABLE)?;
    Ok(choices)
}

pub(in crate::gateway) fn write_index(db: &mut Handle, home: &Path) -> Result<(), Failure> {
    // Every state change that reaches this machine passes here, replicated ones included.
    crate::gateway::projects::global::write_file(db, home);
    let mut credentials = Vec::new();
    if let Some(account) = gateway::lifecycle::local_account(db)? {
        for choice in credential_choices(db, &account.email)? {
            credentials.push(json!({"id":choice.id, "match":choice.match_url, "kind":choice.kind,
                "label":choice.label, "plugins":load_mcp_approvals(db, &choice.id)?}));
        }
    }
    let path = home.join("mcp-credentials.json");
    if credentials.is_empty() && path.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(&json!({"credentials":credentials})).map_err(|_| gateway::UNAVAILABLE)?;
    if gateway::lifecycle::regular(&path).map_err(|_| gateway::UNAVAILABLE)?
       && std::fs::read(&path).is_ok_and(|previous| previous == bytes) {
        return Ok(());
    }
    super::harnesses::atomic_write_private(&path, &bytes).map_err(|_| gateway::UNAVAILABLE)
}

pub(in crate::gateway) fn list_mcp_infos(db: &mut Handle, account: &str) -> Result<Vec<McpCredentialInfo>, Failure> {
    account_rows(db, account)?
        .iter()
        .map(|row| info_from_row(db, row))
        .collect()
}

pub(in crate::gateway) fn serve_list_mcp_credentials(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let infos = list_mcp_infos(g.db, &account.email)?;
    let callback_url = format!("{}/mcp-oauth/callback", g.origin);
    Ok(gateway::json_response(format!(
        "{}\n",
        json!({"credentials": infos, "callback_url": callback_url})
    )))
}

pub(in crate::gateway) fn serve_create_mcp_credential(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        #[serde(default)]
        url: String,
        #[serde(default)]
        label: String,
        kind: String,
        #[serde(default)]
        values: BTreeMap<String, String>,
    }
    let account = super::require_enabled_account(g.db, call)?;
    let input: Input = super::read_json(request)?;
    if input.values.is_empty() {
        return Err((400, "at least one secret value is required"));
    }
    let now_dt = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
    let node = super::node_id(g.db)?;
    let (match_url, label, headers, env) = match input.kind.as_str() {
        "header" => {
            let canonical = canonical_mcp_url(&input.url).map_err(|_| (400, "invalid MCP URL"))?;
            let label = if input.label.trim().is_empty() {
                canonical.clone()
            } else {
                input.label.trim().to_owned()
            };
            (canonical, label, input.values, BTreeMap::new())
        }
        "env" => {
            let label = input.label.trim().to_owned();
            if label.is_empty() {
                return Err((400, "env connection requires a label"));
            }
            for k in input.values.keys() {
                if !valid_env_name(k) {
                    return Err((400, "invalid environment variable name"));
                }
            }
            (String::new(), label, BTreeMap::new(), input.values)
        }
        _ => return Err((400, "kind must be header or env")),
    };
    let id = format!("mcpc-{}", random_hex(12).map_err(|_| gateway::UNAVAILABLE)?);
    let created_at = crate::state::now_ms().map_err(|_| gateway::UNAVAILABLE)?;
    let record = McpRecord {
        client: McpOAuthClient::default(),
        state: McpCredentialState {
            generation: 1,
            status: MCP_STATUS_CONNECTED.into(),
            headers,
            env,
            token: None,
            renewer: node.clone(),
            updated_at: now_dt,
            updated_by: node.clone(),
        },
    };
    let seal = vault_authority_staged(g.db).unwrap_or(false);
    let mut codec = g.credentials.codec().ok();
    let (client_raw, state_raw) = encode_mcp_storage(
        g.archive.home,
        &mut codec,
        &account.email,
        &id,
        None,
        &record,
        seal,
    )
    .map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO mcp_credentials(id, match, kind, label, account, client, state, created_node, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &text_param(&id),
                &text_param(&match_url),
                &text_param(&input.kind),
                &text_param(&label),
                &text_param(&account.email),
                &text_param(&client_raw),
                &text_param(&state_raw),
                &text_param(&node),
                &integer(created_at),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    let row = McpCredentialRow {
        id,
        match_url,
        kind: input.kind,
        label,
        account: account.email,
        client_raw,
        state_raw,
        created_node: node,
        created_at,
    };
    write_index(g.db, g.archive.home)?;
    let info = info_from_row(g.db, &row)?;
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&info).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_replace_mcp_values(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        values: BTreeMap<String, String>,
        label: Option<String>,
    }
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request)?;
    let label = input.label.as_deref().map(str::trim);
    if label == Some("") {
        return Err((400, "a connection needs a name"));
    }
    if label.is_none() && input.values.is_empty() || input.values.values().any(String::is_empty) {
        return Err((400, "at least one secret value is required and values cannot be empty"));
    }
    let node = super::node_id(g.db)?;
    let home = g.archive.home;
    let mut codec = g.credentials.codec().ok();
    let info = gateway::transaction(g.db, true, |db| {
        let mut row = load_mcp_row(db, &id)?
            .filter(|row| row.account == account.email)
            .ok_or((404, "MCP credential not found"))?;
        if let Some(label) = label {
            // Projects find a connection by its name, whatever its case.
            if account_rows(db, &account.email)?.iter().any(|other| other.id != id && other.label.eq_ignore_ascii_case(label)) {
                return Err((409, "Another connection has this name."));
            }
            execute(db, DB_EXEC, &[
                b"UPDATE mcp_credentials SET label=? WHERE id=? AND account=?",
                &text_param(label), &text_param(&id), &text_param(&account.email),
            ]).map_err(|_| gateway::UNAVAILABLE)?;
            row.label = label.to_owned();
            if input.values.is_empty() {
                return info_from_row(db, &row);
            }
        }
        let (mut record, seal_revision) = open_mcp_record(home, &mut codec, &row).map_err(|error| {
            g.logs.hook.fail_msg(&error);
            gateway::UNAVAILABLE
        })?;
        match row.kind.as_str() {
            "env" => {
                if !input.values.keys().all(|name| valid_env_name(name)) {
                    return Err((400, "invalid environment variable name"));
                }
                if input.values.keys().any(|name| reserved_agent_env(name))
                    && load_mcp_approvals(db, &id)?.iter().any(|module| module == AGENT_SHARED_MODULE)
                {
                    return Err((400, "connection contains an environment variable reserved for the host"));
                }
                record.state.env = input.values;
            }
            "header" => {
                let mut names = BTreeSet::new();
                for (name, value) in &input.values {
                    let name = ureq::http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| (400, "invalid header name"))?;
                    if !names.insert(name.as_str().to_owned()) || ureq::http::HeaderValue::from_str(value).is_err() {
                        return Err((400, "invalid or duplicate header"));
                    }
                }
                record.state.headers = input.values;
            }
            _ => return Err((400, "Only environment and header credentials have replaceable values")),
        }
        record.state.generation = record.state.generation.checked_add(1).ok_or(gateway::UNAVAILABLE)?;
        record.state.updated_at = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
        record.state.updated_by = node;
        let seal = seal_revision.is_some() || vault_authority_staged(db).unwrap_or(false);
        (row.client_raw, row.state_raw) = encode_mcp_storage(home, &mut codec, &row.account, &row.id, seal_revision, &record, seal)
            .map_err(|error| {
                g.logs.hook.fail_msg(&error);
                gateway::UNAVAILABLE
            })?;
        execute(db, DB_EXEC, &[
            b"UPDATE mcp_credentials SET client=?,state=? WHERE id=? AND account=?",
            &text_param(&row.client_raw), &text_param(&row.state_raw), &text_param(&id), &text_param(&row.account),
        ]).map_err(|_| gateway::UNAVAILABLE)?;
        info_from_row(db, &row)
    })?;
    write_index(g.db, home)?;
    Ok(gateway::json_response(format!("{}\n", serde_json::to_string(&info).map_err(|_| gateway::UNAVAILABLE)?)))
}

pub(in crate::gateway) fn serve_delete_mcp_credential(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    let Some(row) = load_mcp_row(g.db, &id)? else {
        return Err((404, "MCP credential not found"));
    };
    if row.account != account.email {
        return Err((404, "MCP credential not found"));
    }
    let mut codec = g.credentials.codec().ok();
    let revocation = open_mcp_record(g.archive.home, &mut codec, &row).ok();
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM mcp_credential_approvals WHERE credential_id=?",
                &text_param(&id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM mcp_credentials WHERE id=? AND account=?",
                &text_param(&id),
                &text_param(&account.email),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    write_index(g.db, g.archive.home)?;
    if let Some((rec, _)) = revocation {
        spawn_mcp_revoke(rec, g.logs.hook.logs());
    }
    Ok(gateway::json_response("{\"deleted\":true}\n".into()))
}

pub(in crate::gateway) fn serve_revoke_all_mcp_credentials(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let mut rows = Vec::new();
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT id, match, kind, label, account, client, state, created_node, created_at FROM mcp_credentials WHERE account=? AND kind='oauth'",
        &[&text_param(&account.email)],
        9,
        |row| {
            rows.push(McpCredentialRow {
                id: db_string(row)?,
                match_url: db_string(row)?,
                kind: db_string(row)?,
                label: db_string(row)?,
                account: db_string(row)?,
                client_raw: db_string(row)?,
                state_raw: db_string(row)?,
                created_node: db_string(row)?,
                created_at: take_integer(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    let mut codec = g.credentials.codec().ok();
    let mut count = 0;
    let logs = g.logs.hook.logs();
    for row in rows {
        if let Ok((mut rec, seal_rev)) = open_mcp_record(g.archive.home, &mut codec, &row) {
            let for_revoke = rec.clone();
            rec.state.status = MCP_STATUS_EXPIRED.into();
            rec.state.token = None;
            rec.state.generation += 1;
            let seal =
                is_sealed_cell(&row.state_raw) || vault_authority_staged(g.db).unwrap_or(false);
            if let Ok((c_raw, s_raw)) = encode_mcp_storage(
                g.archive.home,
                &mut codec,
                &row.account,
                &row.id,
                seal_rev,
                &rec,
                seal,
            ) {
                let _ = gateway::transaction(g.db, true, |db| {
                    execute(
                        db,
                        DB_EXEC,
                        &[
                            b"UPDATE mcp_credentials SET client=?, state=? WHERE id=?",
                            &text_param(&c_raw),
                            &text_param(&s_raw),
                            &text_param(&row.id),
                        ],
                    )
                    .map_err(|_| gateway::UNAVAILABLE)
                });
                spawn_mcp_revoke(for_revoke, Arc::clone(&logs));
                count += 1;
            }
        }
    }
    write_index(g.db, g.archive.home)?;
    Ok(gateway::json_response(format!(
        "{}\n",
        json!({"revoked": count})
    )))
}

fn spawn_mcp_revoke(rec: McpRecord, logs: Arc<Runtime>) {
    if rec.client.revocation_url.is_empty() {
        return;
    }
    let Some(token) = rec.state.token else {
        return;
    };
    let tok = if !token.refresh_token.is_empty() {
        token.refresh_token
    } else {
        token.access_token
    };
    if tok.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(10)))
                .build(),
        );
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("token", &tok);
        if !rec.client.client_id.is_empty() {
            ser.append_pair("client_id", &rec.client.client_id);
        }
        if !rec.client.client_secret.is_empty() {
            ser.append_pair("client_secret", &rec.client.client_secret);
        }
        let body = ser.finish();
        if let Err(e) = agent
            .post(&rec.client.revocation_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(body.as_bytes())
        {
            let mut ev = Event::new(&logs.node, "gateway", "gateway", "mcp_revoke", "");
            ev.fail(&e.to_string());
            logs.record(ev);
        }
    });
}

pub(in crate::gateway) fn serve_mcp_approval(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        module: String,
    }
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request)?;
    let module = input.module.trim();
    if module.is_empty() {
        return Err((400, "module is required"));
    }
    let Some(row) = load_mcp_row(g.db, &id)? else {
        return Err((404, "MCP credential not found"));
    };
    if row.account != account.email {
        return Err((404, "MCP credential not found"));
    }
    if module == AGENT_SHARED_MODULE && request.method() == &tiny_http::Method::Post {
        if row.kind != "env" {
            return Err((400, "only env connections can be approved for agents"));
        }
        let mut codec = g.credentials.codec().ok();
        if let Ok((rec, _)) = open_mcp_record(g.archive.home, &mut codec, &row) {
            for k in rec.state.env.keys() {
                if reserved_agent_env(k) {
                    return Err((
                        400,
                        "connection contains an environment variable reserved for the host",
                    ));
                }
            }
        }
    }
    let now_ms = crate::state::now_ms().map_err(|_| gateway::UNAVAILABLE)?;
    gateway::transaction(g.db, true, |db| {
        if request.method() == &tiny_http::Method::Delete {
            execute(
                db,
                DB_EXEC,
                &[
                    b"DELETE FROM mcp_credential_approvals WHERE credential_id=? AND module=?",
                    &text_param(&id),
                    &text_param(module),
                ],
            )
        } else {
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO mcp_credential_approvals(credential_id, module, created_at) VALUES (?, ?, ?) ON CONFLICT(credential_id, module) DO NOTHING",
                    &text_param(&id),
                    &text_param(module),
                    &integer(now_ms),
                ],
            )
        }
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    write_index(g.db, g.archive.home)?;
    let info = info_from_row(g.db, &row)?;
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&info).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

#[derive(Clone)]
pub(in crate::gateway) struct Delivery {
    pub status: String,
    pub generation: i64,
    expires_at: Option<String>,
    pub headers: BTreeMap<String, Zeroizing<String>>,
    pub env: BTreeMap<String, Zeroizing<String>>,
}

impl Delivery {
    pub(in crate::gateway) fn from_peer(data: &[u8], generation: i64) -> Option<Self> {
        #[derive(Deserialize)]
        struct Remote {
            kind: String,
            status: String,
            generation: i64,
            expires_at: Option<String>,
            headers: BTreeMap<String, String>,
        }
        let Remote {
            kind,
            status,
            generation: newer,
            expires_at,
            headers,
        } = serde_json::from_slice(data).ok()?;
        let secret = Self {
            status,
            generation: newer,
            expires_at,
            headers: headers
                .into_iter()
                .map(|(key, value)| (key, Zeroizing::new(value)))
                .collect(),
            env: BTreeMap::new(),
        };
        (kind == "oauth" && newer > generation && secret.usable(None)).then_some(secret)
    }

    fn usable(&self, rejected: Option<i64>) -> bool {
        self.status == MCP_STATUS_CONNECTED
            && rejected.is_none_or(|generation| generation < self.generation)
            && self.expires_at.as_deref().is_none_or(|time| {
                DateTime::parse_from_rfc3339(time)
                    .is_ok_and(|time| time > DateTime::<Utc>::from(SystemTime::now()))
            })
    }
}

pub(in crate::gateway) enum CodeDelivery {
    Ready(Delivery),
    Refresh { node: String, generation: i64 },
}

fn due(token: &McpToken) -> Option<DateTime<Utc>> {
    let issued = DateTime::parse_from_rfc3339(&token.issued_at).ok()?;
    let expires = DateTime::parse_from_rfc3339(&token.expiry).ok()?;
    Some((issued + (expires - issued) * 4 / 5).with_timezone(&Utc))
}

fn renewal(
    db: &mut Handle,
    local: &str,
    row: &McpCredentialRow,
    state: &McpCredentialState,
    due_only: bool,
    settled: Settled,
) -> Result<(String, bool), String> {
    let roles = MainRoles::load(db, local)?;
    let publisher = if state.renewer.is_empty() {
        &row.created_node
    } else {
        &state.renewer
    };
    let renewer = if roles.main_node.is_empty() {
        publisher.clone()
    } else {
        roles.main_node.clone()
    };
    if roles.main_node == local && !roles.acts_as_main(local) {
        return Ok((renewer, false));
    }
    let late = renewal_turn(db, &roles, publisher, local)?;
    let may = settled.allows(late)
        && (!due_only && (renewer.is_empty() || late.is_zero())
            || state.token.as_ref().and_then(due).is_some_and(|when| {
                (DateTime::<Utc>::from(SystemTime::now()) - when)
                    .to_std()
                    .is_ok_and(|elapsed| elapsed >= late)
            }));
    Ok((renewer, may))
}

fn delivery(
    g: &mut Gateway,
    row: &McpCredentialRow,
    codec: &mut Option<SecretsCodec>,
) -> Result<Delivery, Failure> {
    let approvals = load_mcp_approvals(g.db, &row.id)?;
    if approvals.iter().any(|m| m == AGENT_SHARED_MODULE) {
        return Err((403, "agent shared secrets are never returned via MCP"));
    }
    let (status, generation, expires_at, headers, env) = if is_sealed_cell(&row.state_raw) {
        let cell: McpSealedCell =
            serde_json::from_str(&row.state_raw).map_err(|_| gateway::UNAVAILABLE)?;
        let mesh_key = load_mesh_secret_key(g.archive.home).map_err(|e| {
            g.logs.hook.fail_msg(&e);
            gateway::UNAVAILABLE
        })?;
        let c = codec.as_mut().ok_or(gateway::UNAVAILABLE)?;
        let rec = mcp_seal_record(&row.account, &row.id, cell.envelope.seal_revision);
        if row.kind == "oauth" {
            let deliv = c
                .oauth_delivery(
                    &rec,
                    &mesh_key,
                    &cell.envelope.sealed_payload,
                    cell.generation,
                )
                .map_err(|e| {
                    g.logs.hook.fail_msg(&e);
                    gateway::UNAVAILABLE
                })?
                .ok_or(gateway::UNAVAILABLE)?;
            let exp = deliv
                .token
                .as_ref()
                .map(|t| t.expiry.clone())
                .filter(|s| !s.is_empty());
            (
                deliv.status,
                deliv.generation,
                exp,
                deliv.headers,
                deliv.env,
            )
        } else {
            let deliv = c
                .static_mcp_delivery(
                    &rec,
                    &mesh_key,
                    &cell.envelope.sealed_payload,
                    cell.generation,
                )
                .map_err(|e| {
                    g.logs.hook.fail_msg(&e);
                    gateway::UNAVAILABLE
                })?
                .ok_or(gateway::UNAVAILABLE)?;
            (
                deliv.status,
                deliv.generation,
                None,
                deliv.headers,
                deliv.env,
            )
        }
    } else {
        let (rec, _) = open_mcp_record(g.archive.home, codec, row).map_err(|e| {
            g.logs.hook.fail_msg(&e);
            gateway::UNAVAILABLE
        })?;
        let mut headers = BTreeMap::new();
        let mut exp = None;
        if let Some(tok) = &rec.state.token {
            if !tok.access_token.is_empty() {
                let auth = if let Some(c) = codec.as_mut() {
                    c.oauth_authorization(&tok.token_type, &tok.access_token)
                        .map_err(|_| gateway::UNAVAILABLE)?
                } else {
                    let scheme = if tok.token_type.is_empty()
                        || tok.token_type.eq_ignore_ascii_case("bearer")
                    {
                        "Bearer"
                    } else {
                        tok.token_type.as_str()
                    };
                    Zeroizing::new(format!("{scheme} {}", tok.access_token))
                };
                headers.insert("Authorization".into(), auth);
            }
            if !tok.expiry.is_empty() {
                exp = Some(tok.expiry.clone());
            }
        } else {
            for (k, v) in rec.state.headers {
                headers.insert(k, Zeroizing::new(v));
            }
        }
        let mut env = BTreeMap::new();
        for (k, v) in rec.state.env {
            env.insert(k, Zeroizing::new(v));
        }
        (rec.state.status, rec.state.generation, exp, headers, env)
    };

    Ok(Delivery {
        status,
        generation,
        expires_at,
        headers,
        env,
    })
}

pub(in crate::gateway) fn code_delivery(
    g: &mut Gateway,
    account: &str,
    id: &str,
    command: bool,
    rejected: Option<i64>,
) -> Result<CodeDelivery, Failure> {
    let row = load_mcp_row(g.db, id)?.ok_or((404, "MCP credential not found"))?;
    if row.account != account || (row.kind == "env") != command {
        return Err((404, "MCP credential not found"));
    }
    let mut codec = g.credentials.codec().ok();
    let current = delivery(g, &row, &mut codec)?;
    if row.kind != "oauth" {
        return Ok(CodeDelivery::Ready(current));
    }
    // Replication can lag behind a successful one-shot response from the renewer.
    if let Some(peer) = g.credentials.mcp.fresh.get(&(account.into(), id.into())) {
        if peer.generation > current.generation && peer.usable(rejected) {
            return Ok(CodeDelivery::Ready(peer.clone()));
        }
    }
    if current.usable(rejected) {
        return Ok(CodeDelivery::Ready(current));
    }
    if current.status == "needs_login" || !super::owns_agent_credentials(g.archive.home) {
        return Err((502, "MCP token refresh unavailable on this machine"));
    }
    let local = gateway::mesh::node_id(g.db)?;
    let (record, _) =
        open_mcp_record(g.archive.home, &mut codec, &row).map_err(|_| gateway::UNAVAILABLE)?;
    let settled = g.credentials.mcp.settled(g.db);
    let (node, may) =
        renewal(g.db, &local, &row, &record.state, false, settled).map_err(|_| gateway::UNAVAILABLE)?;
    let generation = rejected.unwrap_or_default().max(current.generation);
    if !may {
        if node.is_empty() || node == local {
            return Err((502, "MCP token refresh unavailable on this machine"));
        }
        return Ok(CodeDelivery::Refresh { node, generation });
    }
    let lock = g.credentials.mcp.refresh_locks.of(id);
    let _guard = lock.lock().unwrap();
    let row = load_mcp_row(g.db, id)?.ok_or((404, "MCP credential not found"))?;
    refresh_one_mcp_credential(g.db, g.archive.home, &mut codec, &row, generation, true, settled)
        .map_err(|_| (502, "MCP token refresh failed"))?;
    let row = load_mcp_row(g.db, id)?.ok_or((404, "MCP credential not found"))?;
    let secret = delivery(g, &row, &mut codec)?;
    if !secret.usable(rejected) {
        return Err((502, "MCP token refresh failed"));
    }
    Ok(CodeDelivery::Ready(secret))
}

pub(in crate::gateway) fn serve_mcp_credential_secret(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    let Some(row) = load_mcp_row(g.db, &id)? else {
        return Err((404, "MCP credential not found"));
    };
    if row.account != account.email {
        return Err((404, "MCP credential not found"));
    }
    let mut codec = g.credentials.codec().ok();
    let Delivery {
        status,
        generation,
        expires_at,
        headers: headers_map,
        env: env_map,
    } = delivery(g, &row, &mut codec)?;

    let headers_json_val: Value = if let Some(c) = codec.as_mut() {
        let raw = c
            .mcp_headers_json(&headers_map)
            .map_err(|_| gateway::UNAVAILABLE)?;
        serde_json::from_slice(&raw).map_err(|_| gateway::UNAVAILABLE)?
    } else {
        let plain: BTreeMap<&str, &str> = headers_map
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        json!(plain)
    };
    let env_plain: BTreeMap<&str, &str> = env_map
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut obj = serde_json::Map::new();
    obj.insert("kind".into(), json!(row.kind));
    obj.insert("label".into(), json!(row.label));
    obj.insert("status".into(), json!(status));
    if !headers_map.is_empty() {
        obj.insert("headers".into(), headers_json_val);
    }
    if !env_plain.is_empty() {
        obj.insert("env".into(), json!(env_plain));
    }
    obj.insert("generation".into(), json!(generation));
    if let Some(exp) = expires_at {
        obj.insert("expires_at".into(), json!(exp));
    }
    obj.insert("connect_url".into(), json!(VAULT_LINK));
    Ok(gateway::json_response(format!("{}\n", Value::Object(obj))))
}

pub(in crate::gateway) fn serve_refresh_mcp_credential(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Default, Deserialize)]
    struct Input {
        #[serde(default)]
        generation: i64,
    }
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request)?;
    if !matches!(
        call.caller,
        gateway::http::Caller::Cli | gateway::http::Caller::Peer { account: true, .. }
    ) {
        return Err((403, "local or mesh access only"));
    }
    let lock = g.credentials.mcp.refresh_locks.of(&id);
    let _guard = lock.lock().unwrap();
    let mut codec = g.credentials.codec().ok();
    let Some(row) = load_mcp_row(g.db, &id)? else {
        return Err((404, "MCP credential not found"));
    };
    if row.account != account.email {
        return Err((404, "MCP credential not found"));
    }
    let settled = g.credentials.mcp.settled(g.db);
    refresh_one_mcp_credential(
        g.db,
        g.archive.home,
        &mut codec,
        &row,
        input.generation,
        true,
        settled,
    )
    .map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (502, "MCP token refresh failed")
    })?;
    reload_sessions_for_credential(g.db, &id, Some(&g.logs.hook.logs()));
    serve_mcp_credential_secret(g, request, call)
}

fn refused_lately(state: &McpCredentialState) -> bool {
    DateTime::parse_from_rfc3339(&state.updated_at)
        .is_ok_and(|at| DateTime::<Utc>::from(SystemTime::now()) - at.with_timezone(&Utc) < chrono::Duration::hours(1))
}

pub(crate) fn refresh_one_mcp_credential(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    row: &McpCredentialRow,
    failed_generation: i64,
    force: bool,
    settled: Settled,
) -> Result<bool, String> {
    if row.kind != "oauth" {
        return Ok(false);
    }
    let (mut rec, seal_rev) = open_mcp_record(home, codec, row)?;
    if failed_generation > 0 && rec.state.generation > failed_generation {
        return Ok(false);
    }
    // A refused sign-in waits for the person. One try an hour finds a server that refused it by mistake.
    if !force && rec.state.status == MCP_STATUS_EXPIRED && refused_lately(&rec.state) {
        return Ok(false);
    }
    let Some(tok) = rec.state.token.as_ref() else {
        return Ok(false);
    };
    if tok.refresh_token.is_empty() || rec.client.token_url.is_empty() {
        return Ok(false);
    }
    let self_node = {
        let mut s = String::new();
        let _ = bound_rows(
            db,
            DB_PREPARE,
            b"SELECT node_id FROM local_node WHERE id=1",
            &[],
            1,
            |r| {
                s = db_string(r)?;
                Ok(())
            },
        );
        s
    };
    if !super::owns_agent_credentials(home) || !renewal(db, &self_node, row, &rec.state, !force, settled)?.1
    {
        return Ok(false);
    }
    let agent = crate::launch::native_http_agent(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build(),
    );
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("grant_type", "refresh_token");
    ser.append_pair("refresh_token", &tok.refresh_token);
    let use_header_auth = rec.client.auth_style == 2 && !rec.client.client_secret.is_empty();
    if !use_header_auth && !rec.client.client_id.is_empty() {
        ser.append_pair("client_id", &rec.client.client_id);
        if !rec.client.client_secret.is_empty() {
            ser.append_pair("client_secret", &rec.client.client_secret);
        }
    }
    let form = ser.finish();
    let mut req = agent
        .post(&rec.client.token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json");
    if use_header_auth {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!(
            "{}:{}",
            rec.client.client_id, rec.client.client_secret
        ));
        req = req.header("Authorization", &format!("Basic {basic}"));
    }
    let mut resp = req
        .send(form.as_bytes())
        .map_err(|e| format!("MCP OAuth refresh request failed: {e}"))?;
    let code = resp.status().as_u16();
    if code != 200 {
        if matches!(code, 400 | 401 | 403) {
            rec.state.status = MCP_STATUS_EXPIRED.into();
            rec.state.updated_at = DateTime::<Utc>::from(SystemTime::now()).to_rfc3339();
            let seal =
                is_sealed_cell(&row.state_raw) || vault_authority_staged(db).unwrap_or(false);
            if let Ok((c_raw, s_raw)) =
                encode_mcp_storage(home, codec, &row.account, &row.id, seal_rev, &rec, seal)
            {
                if save_refreshed_mcp(db, row, &c_raw, &s_raw)? {
                    write_index(db, home).map_err(|error| error.1)?;
                }
            }
        }
        return Err(format!("MCP OAuth refresh answered {code}"));
    }
    let body = resp.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_slice(&body).map_err(|_| "invalid OAuth token JSON")?;
    let access = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if access.is_empty() {
        return Err("MCP OAuth refresh returned no access token".into());
    }
    let token_type = parsed
        .get("token_type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Bearer")
        .to_owned();
    let new_refresh = parsed
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| tok.refresh_token.clone());
    let now = DateTime::<Utc>::from(SystemTime::now());
    let expiry = parsed
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
        .map(|s| (now + chrono::Duration::seconds(s)).to_rfc3339())
        .unwrap_or_default();
    rec.state.token = Some(McpToken {
        access_token: access.to_owned(),
        token_type,
        refresh_token: new_refresh,
        issued_at: now.to_rfc3339(),
        expiry,
    });
    let was_disconnected = rec.state.status != MCP_STATUS_CONNECTED;
    rec.state.generation += 1;
    rec.state.status = MCP_STATUS_CONNECTED.into();
    rec.state.renewer = self_node.clone();
    rec.state.updated_at = now.to_rfc3339();
    rec.state.updated_by = self_node;
    let seal = is_sealed_cell(&row.state_raw) || vault_authority_staged(db).unwrap_or(false);
    let (c_raw, s_raw) =
        encode_mcp_storage(home, codec, &row.account, &row.id, seal_rev, &rec, seal)?;
    let saved = save_refreshed_mcp(db, row, &c_raw, &s_raw)?;
    if saved && was_disconnected {
        write_index(db, home).map_err(|error| error.1)?;
    }
    Ok(saved)
}

fn save_refreshed_mcp(db: &mut Handle, row: &McpCredentialRow, client: &str, state: &str) -> Result<bool, String> {
    // A browser sign-in may replace the grant while a request to refresh the old one is in flight.
    gateway::integer_query(db, b"UPDATE mcp_credentials SET client=?,state=? WHERE id=? AND state=? RETURNING 1",
        &[&text_param(client), &text_param(state), &text_param(&row.id), &text_param(&row.state_raw)])
        .map(|saved| saved.is_some())
}

/// Agentpack's OAuth client for servers that take a published document instead of registering each app. The document lists
/// loopback callbacks only.
const CLIENT_DOCUMENT: &str = "https://cdn.jsdelivr.net/gh/olegpustovit/agentpack@dev/docs/app/mcp-client.json";

/// Answers off the main loop: finding out how a server signs people in asks that server.
pub(in crate::gateway) fn serve_start_mcp_login(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize)]
    struct Input {
        url: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        client_id: String,
        #[serde(default)]
        client_secret: String,
        #[serde(default)]
        scopes: Vec<String>,
        #[serde(default)]
        return_to: String,
        #[serde(default)]
        modules: Vec<String>,
    }
    let read = super::require_enabled_account(g.db, call).and_then(|account| {
        let input: Input = super::read_json(&mut request)?;
        let match_url = canonical_mcp_url(&input.url).map_err(|_| (400, "That isn't a server address."))?;
        Ok((account.email, input, match_url))
    });
    let (account, input, match_url) = match read {
        Ok(read) => read,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let redirect_uri = format!(
        "{}/mcp-oauth/callback",
        gateway::mcp::oauth::base_url(g, &request)
    );
    let loopback = !request.secure;
    let staged = vault_authority_staged(g.db).unwrap_or(false);
    let logins = Arc::clone(&g.credentials.mcp.logins);
    let cond = Arc::clone(&g.credentials.mcp.login_cond);
    let logs = g.logs.hook.logs();
    call.background(g, request, move |home, event| {
        let label = if input.label.trim().is_empty() {
            match_url.clone()
        } else {
            input.label.trim().to_owned()
        };
        let server = discover_mcp_oauth(&match_url).map_err(|e| {
            event.lock().unwrap().fail(&e);
            (502, "The server didn't say how to sign in.")
        })?;
        let mut scopes = input.scopes;
        let (client_id, client_secret) = if !input.client_id.is_empty() {
            (input.client_id, input.client_secret)
        } else if let Some(endpoint) = &server.registration {
            register_mcp_oauth_client(endpoint, &redirect_uri).map_err(|e| {
                event.lock().unwrap().fail(&e);
                (502, "The server refused to register Agentpack for sign-in.")
            })?
        } else if server.client_documents && loopback {
            if scopes.is_empty() {
                scopes = server.scopes;
            }
            (CLIENT_DOCUMENT.to_owned(), String::new())
        } else {
            return Err((400, "This server only signs in apps it already knows. Add its client ID in Settings, under Connections and secrets."));
        };
        let login_id = random_hex(12).map_err(|_| gateway::UNAVAILABLE)?;
        let state_nonce = random_hex(16).map_err(|_| gateway::UNAVAILABLE)?;
        let verifier = random_hex(32).map_err(|_| gateway::UNAVAILABLE)?;
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        let mut authorize =
            url::Url::parse(&server.auth_url).map_err(|_| (502, "The server didn't say how to sign in."))?;
        {
            let mut q = authorize.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &client_id)
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("state", &state_nonce)
                .append_pair("code_challenge", &challenge)
                .append_pair("code_challenge_method", "S256");
            if !scopes.is_empty() {
                q.append_pair("scope", &scopes.join(" "));
            }
            if client_id == CLIENT_DOCUMENT {
                q.append_pair("resource", &match_url);
            }
        }
        let authorize_url = authorize.to_string();
        let pending = PendingMcpLogin {
            id: login_id.clone(),
            account: account.clone(),
            state_nonce: state_nonce.clone(),
            match_url: match_url.clone(),
            label: label.clone(),
            return_to: input.return_to,
            status: "pending".into(),
            error: String::new(),
            credential_id: String::new(),
            code: None,
            callback_error: None,
        };
        logins.lock().unwrap().insert(login_id.clone(), pending);
        let home = home.to_path_buf();
        let login_id_t = login_id.clone();
        let client_cfg = McpOAuthClient {
            client_id,
            client_secret,
            auth_url: server.auth_url,
            token_url: server.token_url,
            auth_style: 1,
            scopes,
            redirect_url: redirect_uri,
            issuer: server.issuer,
            revocation_url: server.revocation_url,
        };
        let modules = input.modules;
        std::thread::spawn(move || {
            finish_mcp_oauth_login(
                logins,
                cond,
                home,
                login_id_t,
                account,
                match_url,
                label,
                verifier,
                client_cfg,
                modules,
                staged,
                logs,
            );
        });
        Ok(gateway::json_response(format!(
            "{}\n",
            json!({"login": login_id, "authorize_url": authorize_url})
        )))
    });
}

#[allow(clippy::too_many_arguments)]
fn finish_mcp_oauth_login(
    logins: Arc<Mutex<BTreeMap<String, PendingMcpLogin>>>,
    cond: Arc<Condvar>,
    home: std::path::PathBuf,
    login_id: String,
    account: String,
    match_url: String,
    label: String,
    verifier: String,
    client_cfg: McpOAuthClient,
    modules: Vec<String>,
    staged: bool,
    logs: Arc<Runtime>,
) {
    let task_name = if staged {
        "mcp_staged_login"
    } else {
        "mcp_login"
    };
    let deadline = std::time::Instant::now() + MCP_LOGIN_LIFETIME;
    let code_res: Result<String, String> = {
        let mut guard = logins.lock().unwrap();
        loop {
            let Some(entry) = guard.get(&login_id) else {
                break Err("login cancelled".into());
            };
            if let Some(err) = &entry.callback_error {
                break Err(err.clone());
            }
            if let Some(code) = &entry.code {
                break Ok(code.clone());
            }
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break Err("the sign-in was not completed in time".into());
            };
            let (g2, timeout) = cond.wait_timeout(guard, rem).unwrap();
            guard = g2;
            if timeout.timed_out() {
                break Err("the sign-in was not completed in time".into());
            }
        }
    };
    let outcome: Result<String, String> = code_res.and_then(|code| {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(30)))
                .build(),
        );
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("grant_type", "authorization_code")
            .append_pair("code", &code)
            .append_pair("redirect_uri", &client_cfg.redirect_url)
            .append_pair("client_id", &client_cfg.client_id)
            .append_pair("code_verifier", &verifier);
        if client_cfg.client_id == CLIENT_DOCUMENT {
            ser.append_pair("resource", &match_url);
        }
        if !client_cfg.client_secret.is_empty() {
            ser.append_pair("client_secret", &client_cfg.client_secret);
        }
        let body = ser.finish();
        let mut resp = agent
            .post(&client_cfg.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .send(body.as_bytes())
            .map_err(|_| "token exchange failed")?;
        if resp.status().as_u16() != 200 {
            return Err(format!("token exchange answered {}", resp.status().as_u16()));
        }
        let raw = resp.body_mut().read_to_vec().map_err(|_| "could not read token response")?;
        let parsed: Value = serde_json::from_slice(&raw).map_err(|_| "invalid token response")?;
        let access = parsed
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if access.is_empty() {
            return Err("token exchange returned no access token".into());
        }
        let now = DateTime::<Utc>::from(SystemTime::now());
        let expiry = parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|&s| s > 0)
            .map(|s| (now + chrono::Duration::seconds(s)).to_rfc3339())
            .unwrap_or_default();
        let tok = McpToken {
            access_token: access.to_owned(),
            token_type: parsed
                .get("token_type")
                .and_then(Value::as_str)
                .unwrap_or("Bearer")
                .to_owned(),
            refresh_token: parsed
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            issued_at: now.to_rfc3339(),
            expiry,
        };
        let db_lib = crate::libraries::load_pinned("db")?;
        let mut db = crate::state::bootstrap::open(&home, &db_lib)?;
        let mut node = String::new();
        let _ = bound_rows(
            &mut db,
            DB_PREPARE,
            b"SELECT node_id FROM local_node WHERE id=1",
            &[],
            1,
            |r| {
                node = db_string(r)?;
                Ok(())
            },
        );
        let created_at = crate::state::now_ms()?;
        let mut rec = McpRecord {
            client: client_cfg,
            state: McpCredentialState {
                generation: 1,
                status: MCP_STATUS_CONNECTED.into(),
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
                token: Some(tok),
                renewer: node.clone(),
                updated_at: now.to_rfc3339(),
                updated_by: node.clone(),
            },
        };
        let mut codec = SecretsCodec::load_pinned().ok();
        execute(&mut db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
        let save = (|| -> Result<String, String> {
            // An existing ID is referenced by project bindings and staged bridges.
            let mut existing = None;
            bound_rows(&mut db, DB_PREPARE, b"SELECT id FROM mcp_credentials
                WHERE account=? AND match=? AND kind='oauth' AND label=? COLLATE NOCASE
                ORDER BY created_at,id LIMIT 1",
                &[&text_param(&account), &text_param(&match_url), &text_param(&label)], 1, |row| {
                    existing = Some(db_string(row)?);
                    Ok(())
                })?;
            let renewing = existing.is_some();
            let (id, seal_revision) = if let Some(id) = existing {
                let row = load_mcp_row(&mut db, &id).map_err(|error| error.1)?.ok_or("MCP connection disappeared")?;
                let (previous, seal_revision) = open_mcp_record(&home, &mut codec, &row)?;
                rec.state.generation = previous.state.generation.checked_add(1).ok_or("MCP credential generation overflow")?;
                (id, seal_revision)
            } else {
                (format!("mcpc-{}", random_hex(12)?), None)
            };
            let (c_raw, s_raw) = encode_mcp_storage(&home, &mut codec, &account, &id, seal_revision,
                &rec, staged || seal_revision.is_some())?;
            if renewing {
                execute(&mut db, DB_EXEC, &[b"UPDATE mcp_credentials SET client=?,state=? WHERE id=?",
                    &text_param(&c_raw), &text_param(&s_raw), &text_param(&id)])?;
            } else {
                execute(&mut db, DB_EXEC, &[b"INSERT INTO mcp_credentials(id, match, kind, label, account, client, state, created_node, created_at) VALUES (?, ?, 'oauth', ?, ?, ?, ?, ?, ?)",
                    &text_param(&id), &text_param(&match_url), &text_param(&label), &text_param(&account),
                    &text_param(&c_raw), &text_param(&s_raw), &text_param(&node), &integer(created_at)])?;
            }
            for m in &modules {
                execute(
                    &mut db,
                    DB_EXEC,
                    &[
                        b"INSERT INTO mcp_credential_approvals(credential_id, module, created_at) VALUES (?, ?, ?) ON CONFLICT(credential_id, module) DO NOTHING",
                        &text_param(&id),
                        &text_param(m),
                        &integer(created_at),
                    ],
                )?;
            }
            Ok(id)
        })();
        match save {
            Ok(id) => {
                execute(&mut db, DB_EXEC, &[b"COMMIT"])?;
                write_index(&mut db, &home).map_err(|error| error.1)?;
                Ok(id)
            }
            Err(e) => {
                let _ = execute(&mut db, DB_EXEC, &[b"ROLLBACK"]);
                Err(e)
            }
        }
    });
    let mut map = logins.lock().unwrap();
    if let Some(entry) = map.get_mut(&login_id) {
        match outcome {
            Ok(cred_id) => {
                entry.status = MCP_STATUS_CONNECTED.into();
                entry.credential_id = cred_id;
            }
            Err(err) => {
                entry.status = "failed".into();
                entry.error = err.clone();
                let mut ev = Event::new(&logs.node, "gateway", "gateway", task_name, "");
                ev.fail(&err);
                logs.record(ev);
            }
        }
    }
    drop(map);
    cond.notify_all();
}

/// How a server signs people in.
struct McpOAuthServer {
    auth_url: String,
    token_url: String,
    issuer: String,
    revocation_url: String,
    registration: Option<String>,
    /// Takes an https client ID that names the client's published document.
    client_documents: bool,
    scopes: Vec<String>,
}

fn discover_mcp_oauth(server_url: &str) -> Result<McpOAuthServer, String> {
    let parsed = url::Url::parse(server_url).map_err(|e| e.to_string())?;
    let origin = format!(
        "{}://{}{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default(),
        parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
    );
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let mut auth_origin = origin.clone();
    let mut scopes = Vec::new();
    if let Ok(mut res) = agent
        .get(&format!("{origin}/.well-known/oauth-protected-resource"))
        .call()
    {
        if res.status().as_u16() == 200 {
            if let Ok(b) = res.body_mut().read_to_vec() {
                if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                    if let Some(first) = v
                        .get("authorization_servers")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                        .and_then(Value::as_str)
                    {
                        auth_origin = first.trim_end_matches('/').to_owned();
                    }
                    scopes.extend(v["scopes_supported"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                }
            }
        }
    }
    let meta_url = format!("{auth_origin}/.well-known/oauth-authorization-server");
    let mut res = agent.get(&meta_url).call().map_err(|e| e.to_string())?;
    if res.status().as_u16() != 200 {
        return Err(format!("OAuth metadata returned {}", res.status().as_u16()));
    }
    let b = res.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let meta: Value = serde_json::from_slice(&b).map_err(|_| "invalid OAuth metadata")?;
    let auth_url = meta
        .get("authorization_endpoint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing authorization_endpoint")?
        .to_owned();
    let token_url = meta
        .get("token_endpoint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing token_endpoint")?
        .to_owned();
    let issuer = meta
        .get("issuer")
        .and_then(Value::as_str)
        .unwrap_or(&auth_origin)
        .to_owned();
    let revocation = meta
        .get("revocation_endpoint")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let reg = meta
        .get("registration_endpoint")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Ok(McpOAuthServer {
        auth_url,
        token_url,
        issuer,
        revocation_url: revocation,
        registration: reg,
        client_documents: meta["client_id_metadata_document_supported"] == true,
        scopes,
    })
}

fn register_mcp_oauth_client(
    reg_url: &str,
    redirect_uri: &str,
) -> Result<(String, String), String> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let body = serde_json::to_vec(&json!({
        "client_name": "Agentpack",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    }))
    .map_err(|e| e.to_string())?;
    let mut res = agent
        .post(reg_url)
        .header("Content-Type", "application/json")
        .send(&body)
        .map_err(|e| e.to_string())?;
    let code = res.status().as_u16();
    if code != 200 && code != 201 {
        return Err(format!("OAuth client registration returned {code}"));
    }
    let raw = res.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_slice(&raw).map_err(|_| "invalid client registration JSON")?;
    let cid = v
        .get("client_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("client registration returned no client_id")?
        .to_owned();
    let csec = v
        .get("client_secret")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok((cid, csec))
}

pub(in crate::gateway) fn serve_get_mcp_login(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("login")?;
    let map = g.credentials.mcp.logins.lock().unwrap();
    let Some(entry) = map.get(&id).filter(|e| e.account == account.email) else {
        return Err((404, "MCP login not found"));
    };
    let mut obj = serde_json::Map::new();
    obj.insert("status".into(), json!(entry.status));
    if !entry.error.is_empty() {
        obj.insert("error".into(), json!(entry.error));
    }
    if !entry.credential_id.is_empty() {
        obj.insert("credential_id".into(), json!(entry.credential_id));
    }
    Ok(gateway::json_response(format!("{}\n", Value::Object(obj))))
}

pub(in crate::gateway) fn serve_mcp_oauth_callback(g: &mut Gateway, request: Request, call: &Call) {
    let state = call.arg("state").unwrap_or_default();
    let code = call.arg("code").unwrap_or_default();
    let oauth_err = call.arg("error").unwrap_or_default();
    let logins = g.credentials.mcp.logins.clone();
    let cond = g.credentials.mcp.login_cond.clone();
    let id = {
        let mut map = logins.lock().unwrap();
        let Some(entry) = map
            .values_mut()
            .find(|entry| !state.is_empty() && entry.state_nonce == state)
        else {
            return call.finish(
                request,
                Ok(mcp_result(400, "Sign-in could not be completed.", None)),
            );
        };
        if entry.status == "pending" && entry.code.is_none() && entry.callback_error.is_none() {
            if !oauth_err.is_empty() {
                entry.callback_error = Some("OAuth provider declined sign-in".into());
            } else if code.is_empty() {
                entry.callback_error = Some("missing authorization code".into());
            } else {
                entry.code = Some(code.to_owned());
            }
        }
        entry.id.clone()
    };
    cond.notify_all();
    call.background(g, request, move |_, _| {
        let (map, _) = cond
            .wait_timeout_while(logins.lock().unwrap(), Duration::from_secs(30), |map| {
                map.get(&id).is_some_and(|entry| entry.status == "pending")
            })
            .unwrap();
        Ok(match map.get(&id) {
            Some(entry) if entry.status == MCP_STATUS_CONNECTED => {
                mcp_result(200, "", Some(&entry.label))
            }
            Some(entry) if entry.status == "pending" => mcp_result(
                200,
                "Sign-in is still in progress. You can close this tab.",
                None,
            ),
            _ => mcp_result(200, "Sign-in could not be completed.", None),
        })
    });
}

fn mcp_result(status: u16, message: &str, server: Option<&str>) -> Reply {
    use gateway::mcp::oauth::{html, html_page};
    let body = if let Some(server) = server {
        format!(
            r#"<p>Signed in to {}. You can close this tab.</p><p><a href="{VAULT_LINK}">Open Agentpack</a></p>"#,
            html(server)
        )
    } else {
        format!("<p>{}</p>", html(message))
    };
    html_page(
        status,
        "MCP sign-in",
        &body,
        "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
    )
}

pub(in crate::gateway) fn serve_add_mcp_server(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        name: String,
        #[serde(default)]
        url: String,
    }
    let _account = super::require_enabled_account(g.db, call)?;
    let input: Input = super::read_json(request)?;
    if input.name.trim().is_empty() {
        return Err((400, "MCP server name is required"));
    }
    if !input.url.is_empty() {
        canonical_mcp_url(&input.url).map_err(|_| (400, "invalid MCP server URL"))?;
    }
    Ok(gateway::json_response(format!(
        "{}\n",
        json!({"name": input.name.trim(), "saved": true})
    )))
}

pub(in crate::gateway) fn serve_project_mcp_login(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        directory: String,
        url: String,
        #[serde(default)]
        credential: String,
    }
    let account = super::require_enabled_account(g.db, call)?;
    let input: Input = super::read_json(request)?;
    if !std::path::Path::new(&input.directory).is_absolute() {
        return Err((400, "project directory must be absolute"));
    }
    let canonical = canonical_mcp_url(&input.url).map_err(|_| (400, "invalid MCP server URL"))?;
    if !input.credential.is_empty() {
        let Some(row) = load_mcp_row(g.db, &input.credential)? else {
            return Err((404, "MCP credential not found"));
        };
        if row.account != account.email {
            return Err((404, "MCP credential not found"));
        }
    }
    let key = format!("project_mcp_login:{}:{canonical}", input.directory);
    gateway::transaction(g.db, true, |db| {
        if input.credential.is_empty() {
            execute(
                db,
                DB_EXEC,
                &[
                    b"DELETE FROM node_settings WHERE key=?",
                    &text_param(&key),
                ],
            )
        } else {
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO node_settings(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    &text_param(&key),
                    &text_param(&input.credential),
                ],
            )
        }
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    Ok(gateway::json_response("{\"ok\":true}\n".into()))
}

fn secret_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphabetic() && !c.is_numeric() && c != '_')
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// How many of `words`, which follow "use", name `info`. Inside a message the name must be called a secret.
fn requested_secret(words: &[String], info: &McpCredentialInfo, inside: bool) -> usize {
    let boundary = |n: usize| {
        words.get(n).map_or(!inside, |word| {
            matches!(word.as_str(), "secret" | "secrets" | "credential" | "credentials")
                || !inside && matches!(word.as_str(), "for" | "to" | "from" | "without" | "please" | "pls")
        })
    };
    let mut label = secret_words(&info.label);
    let n = label.len();
    if n > 0 && n <= words.len() && boundary(n) {
        let mut target = words[..n].to_vec();
        label.sort_unstable();
        target.sort_unstable();
        if label == target {
            return n;
        }
    }
    usize::from(
        boundary(1)
            && info
                .names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(&words[0])),
    )
}

/// The words after each "use …" by which a person may name a secret, and whether they stand inside the message.
fn secret_requests(text: &str) -> Vec<(Vec<String>, bool)> {
    use regex_lite::Regex;
    use std::sync::LazyLock;
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:(?:can|could|would|will)\s+you\s+)?(?:please[,\s]+)?use\s+(?:(?:my|the)\s+)?",
        )
        .unwrap()
    });
    static INSIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:[.,;:!?\n]|\b(?:and|then|so|just|now|please|pls)\s)\s*use\s+(?:(?:my|the)\s+)?",
        )
        .unwrap()
    });
    static REFUSAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:do\s+not|don['’]t|never)\s+(?:actually\s+)?use\b").unwrap()
    });
    let text = text.trim();
    if REFUSAL.is_match(text) {
        return Vec::new();
    }
    let start = REQUEST.find(text).map(|verb| (verb.end(), false));
    let inside = INSIDE.find_iter(text).map(|verb| (verb.end(), true));
    start
        .into_iter()
        .chain(inside)
        .map(|(at, inside)| (secret_words(text[at..].split('\n').next().unwrap_or_default()), inside))
        .filter(|(words, _)| !words.is_empty())
        .collect()
}

/// The one connection these words name; none when two fit equally.
fn named_secret<'a>(words: &[String], inside: bool, infos: &'a [McpCredentialInfo]) -> Option<&'a str> {
    let mut selected = None;
    let mut longest = 0;
    for info in infos {
        let n = requested_secret(words, info, inside);
        if n > longest {
            selected = Some(info.id.as_str());
            longest = n;
        } else if n == longest {
            selected = None;
        }
    }
    selected
}

pub(in crate::gateway) fn note_named_secrets(
    g: &mut Gateway,
    id: &str,
    account: &str,
    text: &str,
) -> Result<(), Failure> {
    let requests = secret_requests(text);
    if requests.is_empty() {
        return Ok(());
    }
    let mut infos = Vec::new();
    for row in account_rows(g.db, account)?
        .into_iter()
        .filter(|row| row.kind == "env")
    {
        infos.push(info_from_row(g.db, &row)?);
    }
    let known = chat_secrets(g.db, id)?;
    let mut granted = known.clone();
    granted.extend(requests.iter().filter_map(|(words, inside)| named_secret(words, *inside, &infos)).map(str::to_owned));
    if granted != known {
        let ids = serde_json::to_string(&granted).map_err(|_| gateway::UNAVAILABLE)?;
        gateway::mesh::save(g.db, &chat_secrets_key(id), &ids)?;
    }
    Ok(())
}

fn chat_secrets_key(id: &str) -> String {
    format!("chat_secrets:{id}")
}

/// The connections a person named in this chat: IDs only, kept across restarts. Ownership is rechecked on each command.
pub(in crate::gateway) fn chat_secrets(db: &mut Handle, id: &str) -> Result<BTreeSet<String>, Failure> {
    let ids = gateway::mesh::setting(db, &chat_secrets_key(id))?;
    Ok(serde_json::from_str(&ids).unwrap_or_default())
}

/// The session owner's agent approvals and masked chat grants for startup and commands.
pub(in crate::gateway) fn serve_session_agent_env(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    let session_id = match call.param("id") {
        Ok(id) => id,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let git_only = call.arg("git") == Some("1");
    let masks_only = call.arg("masks") == Some("1");
    let masked = call.arg("masked") == Some("1");
    call.background(g, request, move |home, _| {
        let mut db = gateway::sessions::connection().map_err(|_| gateway::UNAVAILABLE)?;
        let grants = if masked { Some(chat_secrets(&mut db, &session_id)?).filter(|ids| !ids.is_empty()) } else { None };
        session_agent_env(&mut db, home, &session_id, git_only, masks_only, grants.as_ref())
    });
}

fn session_agent_env(
    db: &mut Handle,
    home: &Path,
    session_id: &str,
    git_only: bool,
    masks_only: bool,
    grants: Option<&BTreeSet<String>>,
) -> Result<Reply, Failure> {
    let (env, masked, credentials) = session_env(db, home, session_id, git_only, masks_only, grants, None)?;
    let mut body = json!({"env": env, "masked": masked});
    if !credentials.is_empty() {
        body["credentials"] = json!(credentials);
    }
    let mut reply = gateway::json_response(format!("{body}\n"));
    if git_only {
        // A command worker discards responses from gateways that ignored its git-only filter.
        reply = gateway::add(reply, "X-Agentpack-Agent-Env", "git");
    }
    Ok(reply)
}

/// The variables, masked names and connection IDs a session's agent gets. A `requester` other than the owner gets none.
pub(in crate::gateway) fn session_env(
    db: &mut Handle,
    home: &Path,
    session_id: &str,
    git_only: bool,
    masks_only: bool,
    grants: Option<&BTreeSet<String>>,
    requester: Option<&str>,
) -> Result<(BTreeMap<String, String>, BTreeSet<String>, Vec<String>), Failure> {
    let info = gateway::saved_sessions::lookup(db, session_id, false, "")?
        .ok_or((404, "session not found"))?;
    let mut account = String::new();
    let mut incarnation = String::new();
    if let Some(owner) = info.started_by().filter(|o| {
        info.transport != "shell" && info.writable_by_account(&o.user, &o.incarnation, true)
    }) {
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT email, incarnation FROM users WHERE email=? AND disabled=0",
            &[&text_param(&owner.user)],
            2,
            |row| {
                account = db_string(row)?;
                incarnation = db_string(row)?;
                Ok(())
            },
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
    }
    if requester.is_some_and(|email| email != account) {
        account.clear();
    }
    let named = grants.filter(|_| {
        info.transport == "acp" && info.writable_by_account(&account, &incarnation, true)
    });
    let has_grants = named.is_some();
    let ids = serde_json::to_string(&named).map_err(|_| gateway::UNAVAILABLE)?;
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let mut credentials = Vec::new();
    let mut masked: BTreeSet<String> = BTreeSet::new();
    let mut codec = SecretsCodec::load_pinned().ok();

    if (!git_only || has_grants) && !account.is_empty() {
        let mut rows = Vec::new();
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT m.id, m.match, m.kind, m.label, m.account, m.client, m.state, m.created_node, m.created_at
              FROM mcp_credentials m
              WHERE m.account=? AND m.kind='env' AND
                ((? AND EXISTS(SELECT 1 FROM mcp_credential_approvals a WHERE a.credential_id=m.id AND a.module='agentpack:agents'))
                 OR m.id IN (SELECT value FROM json_each(?)))
              ORDER BY m.created_at, m.id",
            &[&text_param(&account), &integer(i64::from(!git_only)), &text_param(&ids)],
            9,
            |row| {
                rows.push(McpCredentialRow {
                    id: db_string(row)?,
                    match_url: db_string(row)?,
                    kind: db_string(row)?,
                    label: db_string(row)?,
                    account: db_string(row)?,
                    client_raw: db_string(row)?,
                    state_raw: db_string(row)?,
                    created_node: db_string(row)?,
                    created_at: take_integer(row)?,
                });
                Ok(())
            },
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
        for row in &rows {
            let env_entries: BTreeMap<String, Zeroizing<String>> = if is_sealed_cell(&row.state_raw)
            {
                let cell: McpSealedCell =
                    serde_json::from_str(&row.state_raw).map_err(|_| gateway::UNAVAILABLE)?;
                let mesh_key =
                    load_mesh_secret_key(home).map_err(|_| gateway::UNAVAILABLE)?;
                let rec = mcp_seal_record(&row.account, &row.id, cell.envelope.seal_revision);
                codec
                    .as_mut()
                    .ok_or(gateway::UNAVAILABLE)?
                    .static_mcp_delivery(
                        &rec,
                        &mesh_key,
                        &cell.envelope.sealed_payload,
                        cell.generation,
                    )
                    .map_err(|_| gateway::UNAVAILABLE)?
                    .ok_or(gateway::UNAVAILABLE)?
                    .env
            } else {
                let (record, _) = open_mcp_record(home, &mut codec, row)
                    .map_err(|_| gateway::UNAVAILABLE)?;
                record
                    .state
                    .env
                    .into_iter()
                    .map(|(k, v)| (k, Zeroizing::new(v)))
                    .collect()
            };
            let mut used = false;
            for (k, v) in env_entries {
                if valid_env_name(&k) && !reserved_agent_env(&k) {
                    used = true;
                    masked.insert(k.clone());
                    if !masks_only {
                        env.insert(k, v.to_string());
                    }
                }
            }
            if used {
                credentials.push(row.id.clone());
            }
        }
    }

    if !account.is_empty() {
        if let Ok((git_env, git_masked)) =
            session_git_env(db, home, &mut codec, session_id, &account)
        {
            for m in git_masked {
                masked.insert(m);
            }
            if !masks_only {
                for (k, v) in git_env {
                    env.insert(k, v);
                }
            }
        }
    }

    Ok((env, masked, credentials))
}

pub(crate) fn spawn_mcp_credentials_loop(
    home: std::path::PathBuf,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    logs: Arc<Runtime>,
    locks: RefreshLocks,
    check: SettledCheck,
) {
    use std::sync::atomic::Ordering;
    if !super::may_touch_agent_credentials(&home, &logs, "mcp_credentials") {
        return;
    }
    let started = std::time::Instant::now();
    let catchup_window = std::env::var("AGENTPACK_CATCHUP_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(180));
    let interval = std::env::var("AGENTPACK_MCP_SYNC_INTERVAL_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(60));
    std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            if started.elapsed() >= catchup_window {
                if let Ok(db_lib) = crate::libraries::load_pinned("db") {
                    if let Ok(mut db) = crate::state::bootstrap::open(&home, &db_lib) {
                        let mut codec = SecretsCodec::load_pinned().ok();
                        let mut ids = Vec::new();
                        let _ = bound_rows(
                            &mut db,
                            DB_PREPARE,
                            b"SELECT id FROM mcp_credentials WHERE kind='oauth'",
                            &[],
                            1,
                            |row| {
                                ids.push(db_string(row)?);
                                Ok(())
                            },
                        );
                        for id in &ids {
                            let lock = locks.of(id);
                            let _guard = lock.lock().unwrap();
                            let settled = check(&mut db);
                            let Ok(Some(row)) = load_mcp_row(&mut db, id) else {
                                continue;
                            };
                            if let Err(err) = refresh_one_mcp_credential(
                                &mut db, &home, &mut codec, &row, 0, false, settled,
                            ) {
                                let mut ev = Event::new(
                                    &logs.node,
                                    "gateway",
                                    "gateway",
                                    "mcp_credentials",
                                    "",
                                );
                                ev.attrs["credential_id"] = json!(row.id);
                                ev.fail(&err);
                                logs.record(ev);
                            }
                        }
                    }
                }
            }
            let end = std::time::Instant::now() + interval;
            while !stopped.load(Ordering::Relaxed) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

#[test]
fn a_server_that_registers_no_app_takes_the_published_client_document() {
    let document: Value = serde_json::from_str(include_str!("../../../../../docs/app/mcp-client.json")).unwrap();
    assert_eq!(document["client_id"], CLIENT_DOCUMENT);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let served = origin.clone();
    let net = std::thread::spawn(move || {
        use std::io::{BufRead, BufReader, Write};
        for body in [
            json!({"authorization_servers": [served], "scopes_supported": ["voices"]}),
            json!({"authorization_endpoint": "https://a.invalid/authorize", "token_endpoint": "https://a.invalid/token",
                "client_id_metadata_document_supported": true}),
        ] {
            let mut socket = listener.accept().unwrap().0;
            for line in BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let body = body.to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let server = discover_mcp_oauth(&format!("{origin}/v1/mcp")).unwrap();
    net.join().unwrap();
    assert!(server.client_documents && server.registration.is_none());
    assert_eq!(server.scopes, ["voices"]);
}

#[test]
fn a_person_names_a_secret_first_or_calls_it_one_later() {
    let info = |id: &str, label: &str| McpCredentialInfo { id: id.into(), label: label.into(), ..Default::default() };
    let infos = [info("apple", "Apple"), info("openai", "OpenAI Key (personal)")];
    let named = |text: &str| secret_requests(text).iter().filter_map(|(words, inside)| named_secret(words, *inside, &infos)).collect::<Vec<_>>();
    assert_eq!(named("use Apple for release"), ["apple"]);
    assert_eq!(named("use Apple secret pls fix it"), ["apple"]);
    assert_eq!(named("this is a bug and use Apple secret pls"), ["apple"]);
    assert_eq!(named("Use my personal OpenAI key"), ["openai"]);
    for text in ["and use Apple devices", "use Apple devices", "do not use Apple secret", "how to use Apple secret", "the Apple secret"] {
        assert!(named(text).is_empty(), "{text}");
    }
}

#[test]
fn a_stale_copy_never_spends_another_machines_refresh_token() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../target/debug").join(format!("{}ap_db{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX));
    if !path.exists() {
        return;
    }
    let lib = crate::libraries::open_test_lib(&path, "libap_db").unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut db = crate::state::bootstrap::open(home.path(), &lib).unwrap();
    let now = DateTime::<Utc>::from(SystemTime::now());
    let at = |minutes| (now + chrono::Duration::minutes(minutes)).to_rfc3339();
    let row = McpCredentialRow { created_node: "renewer".into(), ..Default::default() };
    // Overdue by far, as on a laptop that slept through the renewal.
    let mut state = McpCredentialState {
        renewer: "renewer".into(),
        token: Some(McpToken { issued_at: at(-90), expiry: at(-30), ..Default::default() }),
        ..Default::default()
    };
    let stale = Settled { renewer: true, takeover: false };
    for due_only in [true, false] {
        let mut may = |local: &str, settled| renewal(&mut db, local, &row, &state, due_only, settled).unwrap();
        assert_eq!(may("laptop", stale), ("renewer".into(), false));
        assert_eq!(may("laptop", Settled::YES), ("renewer".into(), true));
        assert_eq!(may("renewer", stale), ("renewer".into(), true));
        assert_eq!(may("renewer", Settled::NO), ("renewer".into(), false));
    }
    state.updated_at = at(-5);
    assert!(refused_lately(&state));
    state.updated_at = at(-61);
    assert!(!refused_lately(&state));
}

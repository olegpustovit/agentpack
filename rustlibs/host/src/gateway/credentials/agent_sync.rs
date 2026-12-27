//! Agent sign-in replication, renewal turns, lending/borrowing, and reload-after-sign-in
//! (gateway.agent_credentials, gateway.reload_sessions, gateway.reload_signed_out_chats).

use super::harnesses::{
    ALL_HARNESSES, AgentLoans, HarnessKind, RefreshOutcome, atomic_write_private, borrow_omp,
    borrow_opencode, sync_local_grok_sign_in,
};
use super::secrets::{
    AGENT_CREDENTIAL_LIMIT, AgentSignIn, SecretRecord, SecretsCodec, VAULT_SEAL_FORMAT,
    VaultEnvelope, decode_agent_sign_in_json, load_mesh_secret_key,
};
use super::vault_fence::{is_sealed_cell, vault_authority_staged};
use crate::libraries::Handle;
use crate::state::obs::{Event, runtime::Runtime};
use crate::state::{
    DB_EXEC, DB_PREPARE, bound_rows, db_string, execute, integer, take_integer, text_param,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub(crate) const RENEWAL_STEP: Duration = Duration::from_secs(5 * 60);

/// Whether this machine's copy of a rotating sign-in is current enough to renew it. A machine that just woke may
/// still hold a refresh token that another one has spent; presenting it makes the server revoke the sign-in everywhere.
#[derive(Clone, Copy)]
pub(crate) struct Settled {
    /// As the machine that normally renews it.
    pub(crate) renewer: bool,
    /// In place of that machine, when it is late.
    pub(crate) takeover: bool,
}
impl Settled {
    pub(crate) const NO: Self = Self { renewer: false, takeover: false };
    pub(crate) const YES: Self = Self { renewer: true, takeover: true };
    pub(crate) fn allows(self, late: Duration) -> bool {
        if late.is_zero() { self.renewer } else { self.takeover }
    }
}
pub(crate) type SettledCheck = Arc<dyn Fn(&mut Handle) -> Settled + Send + Sync>;
static SYNC: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SignInRevision {
    pub(crate) key: String,
    pub(crate) rev: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SealedAgentCell {
    #[serde(flatten)]
    pub(crate) envelope: VaultEnvelope,
    pub(crate) rev: i64,
    pub(crate) modified: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) node: String,
    #[serde(default)]
    pub(crate) signed_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SharedSignIn {
    pub(crate) harness: String,
    pub(crate) state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) publisher_node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) renewer_node: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) refresh_error_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MainRoles {
    pub(crate) main_node: String,
    pub(crate) acting_main: bool,
}

impl MainRoles {
    pub(crate) fn load(db: &mut Handle, self_node: &str) -> Result<Self, String> {
        let mut main_node = String::new();
        let mut released = false;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT coalesce((SELECT value FROM mesh_settings WHERE key='main_node'),''), EXISTS(SELECT 1 FROM main_release WHERE epoch>=coalesce((SELECT CAST(value AS INTEGER) FROM mesh_settings WHERE key='main_epoch'),0))",
            &[],
            2,
            |row| {
                main_node = db_string(row)?;
                released = take_integer(row)? != 0;
                Ok(())
            },
        )?;
        let acting_main = !main_node.is_empty() && main_node == self_node && !released;
        Ok(Self {
            main_node,
            acting_main,
        })
    }

    pub(crate) fn acts_as_main(&self, node: &str) -> bool {
        !self.main_node.is_empty() && self.main_node == node && self.acting_main
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct InstalledCredential {
    pub(crate) hash: Vec<u8>,
    pub(crate) rev: i64,
}

pub(crate) fn read_local_agent_sign_in(path: &Path) -> Result<(AgentSignIn, bool), String> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((AgentSignIn::default(), true));
        }
        Err(e) => return Err(e.to_string()),
    };
    if !meta.is_file() || meta.len() > AGENT_CREDENTIAL_LIMIT as u64 {
        return Ok((AgentSignIn::default(), false));
    }
    let data = fs::read(path).map_err(|e| e.to_string())?;
    if data.len() > AGENT_CREDENTIAL_LIMIT || serde_json::from_slice::<Value>(&data).is_err() {
        return Ok((AgentSignIn::default(), false));
    }
    Ok((
        AgentSignIn {
            data: Some(Zeroizing::new(data)),
            ..AgentSignIn::default()
        },
        true,
    ))
}

pub(crate) fn install_agent_sign_in(
    sign_in: &AgentSignIn,
    path: &Path,
    expected: &AgentSignIn,
    backup: bool,
) -> Result<bool, String> {
    if backup && expected.present() {
        let mut bak = path.as_os_str().to_os_string();
        bak.push(".bak");
        atomic_write_private(Path::new(&bak), expected.bytes())?;
    }
    let current = match fs::read(path) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let current_bytes = current.as_deref().unwrap_or(&[]);
    if current_bytes != expected.bytes() {
        return Ok(false);
    }
    atomic_write_private(path, sign_in.bytes())?;
    Ok(true)
}

pub(crate) fn agent_seal_record(key: &str) -> SecretRecord<'_> {
    SecretRecord {
        table: "agent_credentials",
        account: "mesh",
        row: key,
        revision: 0,
    }
}

pub(crate) fn open_sealed_agent(
    codec: &mut SecretsCodec,
    mesh_key: &[u8; 32],
    key: &str,
    value: &[u8],
) -> Result<(SealedAgentCell, AgentSignIn), String> {
    let cell: SealedAgentCell =
        serde_json::from_slice(value).map_err(|_| "invalid sealed agent sign-in")?;
    if cell.envelope.seal_format != VAULT_SEAL_FORMAT || cell.envelope.seal_revision == 0 {
        return Err("invalid sealed agent sign-in".into());
    }
    let mut rec = agent_seal_record(key);
    rec.revision = cell.envelope.seal_revision;
    let plain = codec.open(&rec, mesh_key, &cell.envelope.sealed_payload)?;
    let mut opt = Some(codec);
    let shared = decode_agent_sign_in_with_ref(&mut opt, &plain)?;
    if shared.rev != cell.rev
        || shared.modified != cell.modified
        || shared.node != cell.node
        || shared.present() != cell.signed_in
    {
        return Err("sealed agent sign-in metadata mismatch".into());
    }
    Ok((cell, shared))
}

fn decode_agent_sign_in_with_ref(
    codec: &mut Option<&mut SecretsCodec>,
    raw: &[u8],
) -> Result<AgentSignIn, String> {
    #[derive(Deserialize)]
    struct Wire {
        #[serde(default)]
        data: Option<Value>,
        #[serde(default)]
        rev: i64,
        #[serde(default)]
        modified: i64,
        #[serde(default)]
        node: String,
    }
    let wire: Wire = serde_json::from_slice(raw).map_err(|_| "invalid agent sign-in")?;
    let data = match wire.data {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let decoded = if let Some(c) = codec.as_deref_mut() {
                if !s.contains('\\') {
                    c.agent_sign_in_decode(s.as_bytes())?
                } else {
                    use base64::Engine;
                    Zeroizing::new(
                        base64::engine::general_purpose::STANDARD
                            .decode(s.as_bytes())
                            .map_err(|_| "invalid agent sign-in")?,
                    )
                }
            } else {
                use base64::Engine;
                Zeroizing::new(
                    base64::engine::general_purpose::STANDARD
                        .decode(s.as_bytes())
                        .map_err(|_| "invalid agent sign-in")?,
                )
            };
            Some(decoded)
        }
        _ => return Err("invalid agent sign-in".into()),
    };
    Ok(AgentSignIn {
        data,
        rev: wire.rev,
        modified: wire.modified,
        node: wire.node,
    })
}

pub(crate) fn seal_agent(
    codec: &mut SecretsCodec,
    mesh_key: &[u8; 32],
    key: &str,
    previous: Option<&[u8]>,
    shared: &AgentSignIn,
) -> Result<Vec<u8>, String> {
    let mut revision = 0u64;
    if let Some(prev) = previous {
        let (cell, _) = open_sealed_agent(codec, mesh_key, key, prev)?;
        if cell.rev > shared.rev || (cell.rev == shared.rev && !cell.signed_in && shared.present())
        {
            return Err("agent sign-in revision changed before publish".into());
        }
        revision = cell.envelope.seal_revision;
    }
    if revision == u64::MAX {
        return Err("sealed credential revision exhausted".into());
    }
    let harness_name = key.split('/').next().unwrap_or_default();
    let expires_at = HarnessKind::from_name(harness_name)
        .filter(|h| h.freshness_expires() && shared.present())
        .and_then(|h| h.freshness(shared.bytes()))
        .map(|dt| dt.to_rfc3339());
    let mut rec = agent_seal_record(key);
    rec.revision = revision + 1;
    let body = shared.encode_legacy()?;
    let payload = codec.seal(&rec, mesh_key, &body)?;
    let cell = SealedAgentCell {
        envelope: VaultEnvelope {
            seal_format: VAULT_SEAL_FORMAT,
            seal_revision: rec.revision,
            sealed_payload: payload,
        },
        rev: shared.rev,
        modified: shared.modified,
        node: shared.node.clone(),
        signed_in: shared.present(),
        expires_at,
    };
    serde_json::to_vec(&cell).map_err(|e| e.to_string())
}

pub(crate) fn load_shared_agent_sign_in(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    key: &str,
) -> Result<(AgentSignIn, bool), String> {
    let mut raw: Option<String> = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT value FROM agent_credentials WHERE key=?",
        &[&text_param(key)],
        1,
        |row| {
            raw = Some(db_string(row)?);
            Ok(())
        },
    )?;
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok((AgentSignIn::default(), false));
    };
    if is_sealed_cell(&raw) {
        let mesh_key = load_mesh_secret_key(home)?;
        let c = codec
            .as_mut()
            .ok_or("libap_secrets is required to open sealed agent sign-ins")?;
        let (_, shared) = open_sealed_agent(c, &mesh_key, key, raw.as_bytes())?;
        return Ok((shared, true));
    }
    let shared = decode_agent_sign_in_json(codec, raw.as_bytes())?;
    Ok((shared, false))
}

pub(crate) fn load_installed_credential(
    db: &mut Handle,
    key: &str,
) -> Result<Option<InstalledCredential>, String> {
    let mut out = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT hash, rev FROM agent_credential_installs WHERE key=?",
        &[&text_param(key)],
        2,
        |row| {
            let [kind] = crate::state::take::<1>(row)?;
            let len = u32::from_le_bytes(crate::state::take(row)?) as usize;
            let (hash, rest) = row.split_at_checked(len).ok_or("invalid hash cell")?;
            *row = rest;
            if !matches!(kind, 3 | 4) {
                return Err("invalid hash cell".into());
            }
            let rev = take_integer(row)?;
            out = Some(InstalledCredential {
                hash: hash.to_vec(),
                rev,
            });
            Ok(())
        },
    )?;
    Ok(out)
}

pub(crate) fn record_agent_install(
    db: &mut Handle,
    key: &str,
    credential: &AgentSignIn,
) -> Result<(), String> {
    let digest = credential.digest();
    let mut blob = Vec::with_capacity(1 + 32);
    blob.push(4);
    blob.extend_from_slice(&digest);
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO agent_credential_installs(key, hash, rev) VALUES (?, ?, ?) ON CONFLICT(key) DO UPDATE SET hash=excluded.hash, rev=excluded.rev",
            &text_param(key),
            &blob,
            &integer(credential.rev),
        ],
    )
}

pub(crate) fn persist_agent_sign_in(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    key: &str,
    credential: &AgentSignIn,
    sealed: bool,
) -> Result<(), String> {
    let encoded = if sealed {
        let mut prev: Option<String> = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT value FROM agent_credentials WHERE key=?",
            &[&text_param(key)],
            1,
            |row| {
                prev = Some(db_string(row)?);
                Ok(())
            },
        )?;
        let prev_bytes = prev
            .as_deref()
            .filter(|s| is_sealed_cell(s))
            .map(str::as_bytes);
        let mesh_key = load_mesh_secret_key(home)?;
        let c = codec
            .as_mut()
            .ok_or("libap_secrets is required to seal agent sign-ins")?;
        let bytes = seal_agent(c, &mesh_key, key, prev_bytes, credential)?;
        String::from_utf8(bytes).map_err(|_| "invalid UTF-8 sealed agent cell")?
    } else {
        let bytes = credential.encode_legacy()?;
        String::from_utf8(bytes.to_vec()).map_err(|_| "invalid UTF-8 agent cell")?
    };
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO agent_credentials(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            &text_param(key),
            &text_param(&encoded),
        ],
    )?;
    if credential.present() {
        record_agent_install(db, key, credential)?;
    }
    Ok(())
}

/// Compute how long past due this machine waits before renewing a rotating sign-in:
/// 0 for the renewer (Main when present, else publisher), then one 5-minute step per
/// peer before this node in sorted mesh_nodes order.
pub(crate) fn renewal_turn(
    db: &mut Handle,
    roles: &MainRoles,
    publisher: &str,
    self_node: &str,
) -> Result<Duration, String> {
    let renewer = if !roles.main_node.is_empty() {
        roles.main_node.as_str()
    } else {
        publisher
    };
    if renewer == self_node && (roles.main_node.is_empty() || roles.acts_as_main(self_node)) {
        return Ok(Duration::ZERO);
    }
    let mut nodes = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT node_id FROM mesh_nodes ORDER BY node_id",
        &[],
        1,
        |row| {
            nodes.push(db_string(row)?);
            Ok(())
        },
    )?;
    let mut turn: u64 = 1;
    for other in nodes {
        if other == self_node {
            break;
        }
        if other != renewer {
            turn += 1;
        }
    }
    Ok(Duration::from_secs(turn * RENEWAL_STEP.as_secs()))
}

/// Publish only a credential file produced by this login. A native keyring login can leave an
/// older shared file in place, and replication can install a peer's file while the browser is open.
pub(super) fn share_completed_login(
    home: &Path,
    harness: HarnessKind,
    path: &Path,
    before: [u8; 32],
    logs: &Runtime,
) -> Result<bool, String> {
    let _sync = SYNC.lock().unwrap();
    let (mut local, _) = read_local_agent_sign_in(path)?;
    if !local.present() || !harness.valid_credential(local.bytes()) || before == local.digest() {
        return Ok(false);
    }
    let library = crate::libraries::load_pinned("db")?;
    let mut db = crate::state::bootstrap::open(home, &library)?;
    let mut codec = SecretsCodec::load_pinned().ok();
    let key = harness.credential_key(path);
    let node = local_node(&mut db)?;
    let (shared, sealed) = load_shared_agent_sign_in(&mut db, home, &mut codec, &key)?;
    if local.same(&shared) {
        return Ok(shared.node == node);
    }
    local.rev = shared.rev + 1;
    local.modified = crate::state::now_ms()?;
    local.node = node;
    let sealed = sealed || vault_authority_staged(&mut db)?;
    persist_agent_sign_in(&mut db, home, &mut codec, &key, &local, sealed)?;
    borrow_agent_credentials(home, Some(logs));
    Ok(true)
}

fn local_node(db: &mut Handle) -> Result<String, String> {
    let mut node = String::new();
    bound_rows(db, DB_PREPARE, b"SELECT node_id FROM local_node WHERE id=1", &[], 1, |row| {
        node = db_string(row)?;
        Ok(())
    })?;
    if node.is_empty() { return Err("gateway node is unavailable".into()); }
    Ok(node)
}

fn sync_one_agent_credential(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    harness: HarnessKind,
    path: &Path,
    self_node: &str,
    settled: Settled,
    refresh_failed: &Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
    logs: Option<&Runtime>,
) -> Result<bool, String> {
    let key = harness.credential_key(path);
    let (mut shared, sealed) = load_shared_agent_sign_in(db, home, codec, &key)?;
    let (mut local, readable) = read_local_agent_sign_in(path)?;
    if !readable {
        return Ok(false);
    }
    let installed_rec = load_installed_credential(db, &key)?;
    let known = installed_rec.is_some();
    let record = installed_rec.unwrap_or_default();
    let local_usable = local.present() && harness.valid_credential(local.bytes());
    let shared_usable = shared.present() && harness.valid_credential(shared.bytes());
    let local_digest = local.digest();
    let shared_digest = shared.digest();
    let mut local_changed = local_digest.as_slice() != record.hash.as_slice();
    let mut shared_newer =
        shared.rev != record.rev || shared_digest.as_slice() != record.hash.as_slice();
    let signed_out = !shared.present() && shared.rev > 0;
    let roles = MainRoles::load(db, self_node)?;
    if !known {
        local_changed = !shared_usable && !signed_out;
        shared_newer = shared_usable;
    }
    let changed_for_bak = local_changed;
    if local_changed && !signed_out && local_usable && shared_usable {
        if let (Some(mine), Some(theirs)) = (
            harness.freshness(local.bytes()),
            harness.freshness(shared.bytes()),
        ) {
            if mine < theirs {
                local_changed = false;
                shared_newer = true;
            }
        }
    }
    let same = local.same(&shared);
    let now_ms = crate::state::now_ms()?;
    let seal_writes = sealed || vault_authority_staged(db).unwrap_or(false);

    if local_usable && local_changed && !same && !signed_out {
        local.rev = shared.rev + 1;
        local.modified = now_ms;
        local.node = self_node.to_owned();
        persist_agent_sign_in(db, home, codec, &key, &local, seal_writes)?;
        return Ok(false);
    }
    if shared_usable && (!local_usable || (shared_newer && !local_changed)) && !same {
        if !install_agent_sign_in(&shared, path, &local, !known || changed_for_bak)? {
            return Ok(false);
        }
        record_agent_install(db, &key, &shared)?;
        return Ok(true);
    }
    if (shared.node.is_empty()
        || (harness.has_refresh() && shared.node != self_node && roles.acts_as_main(self_node)))
        && local_usable
        && same
    {
        shared.node = self_node.to_owned();
        persist_agent_sign_in(db, home, codec, &key, &shared, seal_writes)?;
        return Ok(false);
    }
    if local_usable && same && (!known || local_changed || shared_newer) {
        record_agent_install(db, &key, &shared)?;
        return Ok(false);
    }
    if harness.has_refresh() && local_usable && same {
        let rev_key = SignInRevision {
            key: key.clone(),
            rev: shared.rev,
        };
        if refresh_failed.lock().unwrap().contains_key(&rev_key) {
            return Ok(false);
        }
        let late = renewal_turn(db, &roles, &shared.node, self_node)?;
        if !settled.allows(late) {
            return Ok(false);
        }
        match harness.refresh_credential(local.bytes(), late) {
            RefreshOutcome::NotDue => return Ok(false),
            RefreshOutcome::Refused(code) => {
                refresh_failed
                    .lock()
                    .unwrap()
                    .insert(rev_key, DateTime::<Utc>::from(SystemTime::now()));
                return Err(format!("token refresh refused ({code})"));
            }
            RefreshOutcome::Transient(err) => return Err(err),
            RefreshOutcome::Renewed(bytes) => {
                refresh_failed.lock().unwrap().remove(&rev_key);
                let renewed = AgentSignIn {
                    data: Some(bytes),
                    rev: shared.rev + 1,
                    modified: crate::state::now_ms()?,
                    node: self_node.to_owned(),
                };
                // File goes BEFORE the table so a crash never publishes a spent token.
                let install_res = install_agent_sign_in(&renewed, path, &local, false);
                let publish_res =
                    persist_agent_sign_in(db, home, codec, &key, &renewed, seal_writes);
                if let Err(install_err) = install_res {
                    local.rev = renewed.rev;
                    let _ = record_agent_install(db, &key, &local);
                    return Err(match publish_res {
                        Ok(()) => install_err,
                        Err(pub_err) => format!("{pub_err}; {install_err}"),
                    });
                }
                if let Some(rt) = logs {
                    let mut ev = Event::new(self_node, "gateway", "gateway", "agent_renewal", "");
                    ev.attrs["harness"] = json!(harness.target_name());
                    ev.attrs["late"] = json!(format!("{}s", late.as_secs()));
                    rt.record(ev);
                }
                publish_res?;
                return Ok(install_res.unwrap_or(false));
            }
        }
    }
    Ok(false)
}

pub(crate) fn sync_all_agent_credentials(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    settled: Settled,
    refresh_failed: &Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
    logs: Option<&Runtime>,
) -> bool {
    if !super::owns_agent_credentials(home) {
        return false;
    }
    let _sync = SYNC.lock().unwrap();
    let Ok(self_node) = local_node(db) else {
        return false;
    };
    let mut any_installed = false;
    for harness in ALL_HARNESSES {
        let Some(path) = harness.credential_file(home) else {
            continue;
        };
        match sync_one_agent_credential(
            db,
            home,
            codec,
            harness,
            &path,
            &self_node,
            settled,
            refresh_failed,
            logs,
        ) {
            Ok(installed) => {
                any_installed |= installed;
                if installed {
                    reload_signed_out_chats(db, harness, logs);
                }
            }
            Err(err) => {
                if let Some(rt) = logs {
                    let mut ev =
                        Event::new(&self_node, "gateway", "gateway", "agent_credentials", "");
                    ev.attrs["harness"] = json!(harness.target_name());
                    ev.fail(&err);
                    rt.record(ev);
                }
            }
        }
    }
    if borrow_agent_credentials(home, logs) {
        any_installed = true;
    }
    any_installed
}

pub(crate) fn borrow_agent_credentials(home: &Path, logs: Option<&Runtime>) -> bool {
    let mut loans = AgentLoans::default();
    for harness in [HarnessKind::Codex, HarnessKind::Grok] {
        let Some(path) = harness.credential_file(home) else {
            continue;
        };
        let Ok(data) = fs::read(&path) else {
            continue;
        };
        if !harness.valid_credential(&data) {
            continue;
        }
        if let Some((provider, token)) = harness.lend(&data) {
            loans.by_provider.insert(provider, token);
        }
    }
    let mut changed = false;
    for (name, res) in [
        ("opencode", borrow_opencode(&loans, home)),
        ("omp", borrow_omp(&loans)),
        ("grok", sync_local_grok_sign_in(home)),
    ] {
        match res {
            Ok(wrote) => changed |= wrote,
            Err(err) => {
                if let Some(rt) = logs {
                    let mut ev = Event::new("local", "gateway", "gateway", "agent_borrow", "");
                    ev.attrs["harness"] = json!(name);
                    ev.fail(&err);
                    rt.record(ev);
                }
            }
        }
    }
    changed
}

pub(crate) fn stop_sharing_agent_credential(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    harness: HarnessKind,
) -> Result<(), String> {
    let Some(path) = harness.credential_file(home) else {
        return harness.logout(home);
    };
    let key = harness.credential_key(&path);
    let (shared, sealed) = load_shared_agent_sign_in(db, home, codec, &key)?;
    harness.logout(home)?;
    let empty = AgentSignIn {
        data: None,
        rev: shared.rev + 1,
        modified: crate::state::now_ms()?,
        node: String::new(),
    };
    let seal_writes = sealed || vault_authority_staged(db).unwrap_or(false);
    persist_agent_sign_in(db, home, codec, &key, &empty, seal_writes)
}

pub(crate) fn shared_sign_ins(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    refresh_failed: &Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
) -> Result<Vec<SharedSignIn>, String> {
    let mut self_node = String::new();
    let _ = bound_rows(
        db,
        DB_PREPARE,
        b"SELECT node_id FROM local_node WHERE id=1",
        &[],
        1,
        |row| {
            self_node = db_string(row)?;
            Ok(())
        },
    );
    let roles = MainRoles::load(db, &self_node)?;
    let now = DateTime::<Utc>::from(SystemTime::now());
    let mut result = Vec::new();
    for harness in ALL_HARNESSES {
        let Some(path) = harness.credential_file(home) else {
            continue;
        };
        let key = harness.credential_key(&path);
        let mut raw: Option<String> = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT value FROM agent_credentials WHERE key=?",
            &[&text_param(&key)],
            1,
            |row| {
                raw = Some(db_string(row)?);
                Ok(())
            },
        )?;
        let mut row = SharedSignIn {
            harness: harness.target_name().into(),
            state: "none".into(),
            publisher_node: String::new(),
            updated_at: None,
            expires_at: None,
            renewer_node: String::new(),
            refresh_error_at: None,
        };
        let Some(raw) = raw.filter(|s| !s.is_empty()) else {
            result.push(row);
            continue;
        };
        let cell = if is_sealed_cell(&raw) {
            let parsed: SealedAgentCell =
                serde_json::from_str(&raw).map_err(|_| "invalid sealed agent sign-in metadata")?;
            if parsed.envelope.seal_format != VAULT_SEAL_FORMAT
                || parsed.envelope.seal_revision == 0
            {
                return Err("invalid sealed agent sign-in metadata".into());
            }
            parsed
        } else {
            let legacy = decode_agent_sign_in_json(codec, raw.as_bytes())?;
            let exp = (harness.freshness_expires() && legacy.present())
                .then(|| harness.freshness(legacy.bytes()))
                .flatten()
                .map(|dt| dt.to_rfc3339());
            let signed_in = legacy.present();
            SealedAgentCell {
                envelope: VaultEnvelope::default(),
                rev: legacy.rev,
                modified: legacy.modified,
                node: legacy.node,
                signed_in,
                expires_at: exp,
            }
        };
        if cell.modified > 0 {
            if let Some(dt) = DateTime::from_timestamp_millis(cell.modified) {
                row.updated_at = Some(dt.to_rfc3339());
            }
        }
        if !cell.signed_in {
            if cell.rev > 0 {
                row.state = "stopped".into();
            }
            result.push(row);
            continue;
        }
        row.state = "shared".into();
        row.publisher_node = cell.node.clone();
        row.expires_at = cell.expires_at.clone();
        if harness.has_refresh() {
            row.renewer_node = if !roles.main_node.is_empty() {
                roles.main_node.clone()
            } else {
                cell.node.clone()
            };
            if let Some(at) = refresh_failed.lock().unwrap().get(&SignInRevision {
                key: key.clone(),
                rev: cell.rev,
            }) {
                row.refresh_error_at = Some(at.to_rfc3339());
            }
        }
        let expired = row
            .expires_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| dt.with_timezone(&Utc) < now);
        if expired || row.refresh_error_at.is_some() {
            row.state = "expired".into();
        }
        result.push(row);
    }
    Ok(result)
}

pub(crate) fn reload_signed_out_chats(
    db: &mut Handle,
    harness: HarnessKind,
    logs: Option<&Runtime>,
) {
    let day_ago_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64 - 24 * 3600 * 1000)
        .unwrap_or(0);
    let mut waiting = Vec::new();
    let _ = bound_rows(
        db,
        DB_PREPARE,
        b"SELECT s.id FROM sessions s
          WHERE s.transport='acp' AND s.harness=? AND s.closed_at=0 AND s.archived_at=0
            AND (s.ended_at=0 OR s.ended_at>?)
            AND (SELECT json_extract(body,'$.payload.code')='auth_required'
                 FROM conversation_events n WHERE n.session_id=s.id AND n.kind='notice'
                 ORDER BY n.seq DESC LIMIT 1)",
        &[&text_param(harness.target_name()), &integer(day_ago_ms)],
        1,
        |row| {
            waiting.push(db_string(row)?);
            Ok(())
        },
    );
    if !waiting.is_empty() {
        if let Some(rt) = logs {
            let mut ev = Event::new("local", "gateway", "gateway", "reload_signed_out_chats", "");
            ev.attrs["harness"] = json!(harness.target_name());
            ev.attrs["count"] = json!(waiting.len());
            rt.record(ev);
        }
    }
}

pub(crate) fn reload_sessions_for_credential(
    db: &mut Handle,
    credential_id: &str,
    logs: Option<&Runtime>,
) {
    let mut ids = Vec::new();
    let _ = bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id FROM sessions WHERE closed_at=0 AND archived_at=0 AND ended_at=0",
        &[],
        1,
        |row| {
            ids.push(db_string(row)?);
            Ok(())
        },
    );
    if !ids.is_empty() {
        if let Some(rt) = logs {
            let mut ev = Event::new("local", "gateway", "gateway", "reload_sessions", "");
            ev.attrs["credential_id"] = json!(credential_id);
            ev.attrs["active_sessions"] = json!(ids.len());
            rt.record(ev);
        }
    }
}


pub(in crate::gateway) fn install_before_resume(
    refresh_failed: Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
) -> impl Fn(&mut Handle, &Path, &Runtime) + Send + Sync {
    move |db, home, logs| {
        let mut codec = SecretsCodec::load_pinned().ok();
        sync_all_agent_credentials(
            db,
            home,
            &mut codec,
            Settled::NO,
            &refresh_failed,
            Some(logs),
        );
    }
}

/// Background loop for gateway.agent_credentials: syncs agent sign-ins, runs due
/// rotating renewals (once settled), and lends tokens to OpenCode/OMP.
pub(crate) fn spawn_agent_credentials_loop(
    home: std::path::PathBuf,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    refresh_failed: Arc<Mutex<BTreeMap<SignInRevision, DateTime<Utc>>>>,
    logs: Arc<Runtime>,
    check: SettledCheck,
) -> Option<std::sync::mpsc::SyncSender<()>> {
    use std::sync::{atomic::Ordering, mpsc};
    if !super::may_touch_agent_credentials(&home, &logs, "agent_credentials") {
        return None;
    }
    let started = std::time::Instant::now();
    let catchup_window = std::env::var("AGENTPACK_CATCHUP_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(180));
    let interval = std::env::var("AGENTPACK_AGENT_SYNC_INTERVAL_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(60));
    let (wake, signals) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            if let Ok(db_lib) = crate::libraries::load_pinned("db") {
                if let Ok(mut db) = crate::state::bootstrap::open(&home, &db_lib) {
                    let mut codec = super::secrets::SecretsCodec::load_pinned().ok();
                    // Every pass looks, because a long gap between looks is how a sleep shows.
                    let settled = check(&mut db);
                    let settled = if started.elapsed() >= catchup_window { settled } else { Settled::NO };
                    let _ = sync_all_agent_credentials(
                        &mut db,
                        &home,
                        &mut codec,
                        settled,
                        &refresh_failed,
                        Some(&logs),
                    );
                }
            }
            let end = std::time::Instant::now() + interval;
            while !stopped.load(Ordering::Relaxed) && std::time::Instant::now() < end {
                let wait = end.saturating_duration_since(std::time::Instant::now());
                match signals.recv_timeout(wait.min(Duration::from_millis(100))) {
                    Ok(()) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                }
            }
        }
    });
    Some(wake)
}

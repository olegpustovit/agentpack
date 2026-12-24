//! Port of internal/vaultfence + Vault readiness, history validation, legacy MCP
//! sealing/proofs, login/rotation recovery authorities, and `ap gateway vault-*` CLI.

use super::secrets::{
    check_secret_write_preflight, hex_decode, hmac_sha256, load_mesh_secret_key,
    mesh_secret_capability, random_base32_text, sealed_secret_capability, SecretCapability,
    VaultEnvelope, VAULT_READER_REVISION, VAULT_SEAL_FORMAT,
};
use base64::Engine;
use crate::gateway::{self, http::Call, lifecycle, Failure, Gateway, Reply, Request};
use crate::libraries::{self, Handle};
use crate::state::{
    bound_rows, db_string, execute, integer, take_integer, text_param, DB_EXEC, DB_PREPARE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

pub(crate) const ERR_DENIED: &str = "vault authority denied operation";
pub(crate) const ERR_BUSY: &str = "vault authority has an unresolved operation";
pub(crate) const ERR_STATE: &str = "vault authority operation changed phase";
pub(crate) const ERR_UNAVAILABLE: &str = "vault authority is unavailable";
pub(crate) const ERR_OAUTH_EXCHANGE_UNKNOWN: &str =
    "staged OAuth exchange has an unknown provider outcome";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Membership,
    Removal,
    Rotation,
    Write,
    OAuthExchange,
}

impl Kind {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Membership => "membership",
            Self::Removal => "removal",
            Self::Rotation => "rotation",
            Self::Write => "write",
            Self::OAuthExchange => "oauth_exchange",
        }
    }

    pub(crate) fn from_str(s: &str) -> Option<Self> {
        match s {
            "membership" => Some(Self::Membership),
            "removal" => Some(Self::Removal),
            "rotation" => Some(Self::Rotation),
            "write" => Some(Self::Write),
            "oauth_exchange" => Some(Self::OAuthExchange),
            _ => None,
        }
    }

    pub(crate) fn is_secret_op(&self) -> bool {
        matches!(self, Self::Write | Self::Rotation | Self::OAuthExchange)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Reserved,
    Started,
    Finished,
    Canceled,
}

impl Phase {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Started => "started",
            Self::Finished => "finished",
            Self::Canceled => "canceled",
        }
    }

    pub(crate) fn from_str(s: &str) -> Option<Self> {
        match s {
            "reserved" => Some(Self::Reserved),
            "started" => Some(Self::Started),
            "finished" => Some(Self::Finished),
            "canceled" => Some(Self::Canceled),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct Reader {
    #[serde(flatten)]
    pub(crate) capability: SecretCapability,
    pub(crate) revision: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Member {
    pub(crate) id: String,
    pub(crate) reader: Reader,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Operation {
    #[serde(rename = "ID")]
    pub(crate) id: String,
    #[serde(rename = "Kind")]
    pub(crate) kind: Kind,
    #[serde(rename = "Subject")]
    pub(crate) subject: String,
    #[serde(rename = "Generation")]
    pub(crate) generation: i64,
}

impl Operation {
    pub(crate) fn new(kind: Kind, subject: impl Into<String>, generation: i64) -> Result<Self, String> {
        Ok(Self {
            id: random_base32_text()?,
            kind,
            subject: subject.into(),
            generation,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Grant {
    #[serde(flatten)]
    pub(crate) operation: Operation,
    #[serde(rename = "Epoch")]
    pub(crate) epoch: i64,
    #[serde(rename = "Phase")]
    pub(crate) phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OAuthExchangeReceipt {
    pub(crate) actor: String,
    pub(crate) operation: String,
    pub(crate) epoch: i64,
}

pub(crate) fn oauth_exchange_operation(login_id: &str) -> Result<Operation, String> {
    if login_id.len() != 24
        || !login_id
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(ERR_DENIED.into());
    }
    Ok(Operation {
        id: format!("mcp-login:{login_id}"),
        kind: Kind::OAuthExchange,
        subject: login_id.to_owned(),
        generation: 0,
    })
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256
}

/// Staged fixed Vault authority backed by an isolated SQLite database via libap_db.
pub(crate) struct Authority {
    db: Handle,
    pub(crate) id: String,
    pub(crate) reader: Reader,
}

impl Authority {
    pub(crate) fn initialize(
        mut db: Handle,
        id: &str,
        reader: Reader,
    ) -> Result<Self, String> {
        if id.is_empty()
            || reader.revision == 0
            || check_secret_write_preflight(&reader.capability, &[], &BTreeMap::new()).is_err()
        {
            return Err(ERR_DENIED.into());
        }
        in_tx(&mut db, |db| {
            for stmt in [
                b"CREATE TABLE IF NOT EXISTS vault_authority(id TEXT PRIMARY KEY NOT NULL, singleton INTEGER NOT NULL DEFAULT 1 UNIQUE CHECK(singleton=1), epoch INTEGER NOT NULL CHECK(typeof(epoch)='integer' AND epoch>0),revision INTEGER NOT NULL,version INTEGER NOT NULL,key_id TEXT NOT NULL)".as_slice(),
                b"CREATE TABLE IF NOT EXISTS vault_authority_members(id TEXT PRIMARY KEY NOT NULL)".as_slice(),
                b"CREATE TABLE IF NOT EXISTS vault_authority_operations(id TEXT PRIMARY KEY NOT NULL,actor TEXT NOT NULL,kind TEXT NOT NULL,subject TEXT NOT NULL,generation INTEGER NOT NULL,epoch INTEGER NOT NULL,phase TEXT NOT NULL CHECK(phase IN ('reserved','started','finished','canceled')))".as_slice(),
                b"CREATE UNIQUE INDEX IF NOT EXISTS vault_authority_single_operation ON vault_authority_operations((1)) WHERE phase IN ('reserved','started')".as_slice(),
            ] {
                execute(db, DB_EXEC, &[stmt])?;
            }
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO vault_authority(id,epoch,revision,version,key_id) VALUES(?,1,?,?,?)",
                    &text_param(id),
                    &integer(i64::from(reader.revision)),
                    &integer(i64::from(reader.capability.version)),
                    &text_param(&reader.capability.key_id),
                ],
            )
        })?;
        Ok(Self {
            db,
            id: id.to_owned(),
            reader,
        })
    }

    pub(crate) fn open(mut db: Handle, id: &str, reader: Reader) -> Result<Self, String> {
        let mut pinned = String::new();
        let mut expected = Reader::default();
        let mut found = false;
        bound_rows(
            &mut db,
            DB_PREPARE,
            b"SELECT id,revision,version,key_id FROM vault_authority",
            &[],
            4,
            |row| {
                pinned = db_string(row)?;
                expected.revision = u8::try_from(take_integer(row)?).map_err(|_| "invalid revision")?;
                expected.capability.version =
                    u8::try_from(take_integer(row)?).map_err(|_| "invalid version")?;
                expected.capability.key_id = db_string(row)?;
                found = true;
                Ok(())
            },
        )?;
        if !found || pinned != id || expected != reader {
            return Err(ERR_DENIED.into());
        }
        Ok(Self {
            db,
            id: id.to_owned(),
            reader,
        })
    }

    pub(crate) fn replace_members(&mut self, epoch: i64, members: &[Member]) -> Result<(), String> {
        let mut ids = Vec::with_capacity(members.len());
        for m in members {
            if !valid_id(&m.id) || m.reader != self.reader || ids.contains(&m.id) {
                return Err(ERR_DENIED.into());
            }
            ids.push(m.id.clone());
        }
        in_tx(&mut self.db, |db| {
            let current = authority_epoch(db)?;
            if current != epoch {
                return Err(ERR_STATE.into());
            }
            require_idle(db)?;
            execute(db, DB_EXEC, &[b"DELETE FROM vault_authority_members"])?;
            for id in &ids {
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"INSERT INTO vault_authority_members(id) VALUES (?)",
                        &text_param(id),
                    ],
                )?;
            }
            execute(db, DB_EXEC, &[b"UPDATE vault_authority SET epoch=epoch+1"])
        })
    }

    pub(crate) fn begin(
        &mut self,
        actor: &str,
        op: Operation,
        reader: &Reader,
        verified_epoch: i64,
    ) -> Result<Grant, String> {
        match op.kind {
            Kind::Membership | Kind::Removal | Kind::Write if op.generation != 0 => {
                return Err(ERR_DENIED.into());
            }
            Kind::Rotation if op.generation <= 0 => return Err(ERR_DENIED.into()),
            Kind::OAuthExchange => {
                if oauth_exchange_operation(&op.subject).ok().as_ref() != Some(&op) {
                    return Err(ERR_DENIED.into());
                }
            }
            _ => {}
        }
        if !valid_id(&op.id) || !valid_id(&op.subject) || reader != &self.reader {
            return Err(ERR_DENIED.into());
        }
        in_tx(&mut self.db, |db| {
            require_member(db, actor)?;
            if let Some(prior) = read_grant(db, actor, &op.id)? {
                if prior.operation != op {
                    return Err(ERR_STATE.into());
                }
                return Ok(prior);
            }
            if op.kind == Kind::Membership {
                require_member(db, &op.subject)?;
            }
            if op.kind == Kind::Rotation {
                let mut published = false;
                bound_rows(
                    db,
                    DB_PREPARE,
                    b"SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE kind='rotation' AND phase='finished' AND subject=? AND generation>=?)",
                    &[&text_param(&op.subject), &integer(op.generation)],
                    1,
                    |row| {
                        published = take_integer(row)? != 0;
                        Ok(())
                    },
                )?;
                if published {
                    return Err(ERR_STATE.into());
                }
            }
            require_idle(db)?;
            let epoch = authority_epoch(db)?;
            if verified_epoch != 0 && verified_epoch != epoch {
                return Err(ERR_STATE.into());
            }
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO vault_authority_operations(id,actor,kind,subject,generation,epoch,phase) VALUES (?,?,?,?,?,?,'reserved') ON CONFLICT(id) DO NOTHING",
                    &text_param(&op.id),
                    &text_param(actor),
                    &text_param(op.kind.as_str()),
                    &text_param(&op.subject),
                    &integer(op.generation),
                    &integer(epoch),
                ],
            )?;
            read_grant(db, actor, &op.id)?.ok_or_else(|| ERR_STATE.into())
        })
    }

    pub(crate) fn transition(
        &mut self,
        actor: &str,
        op: &Operation,
        expected_epoch: i64,
        action: &str,
    ) -> Result<Grant, String> {
        in_tx(&mut self.db, |db| {
            require_member(db, actor)?;
            let mut g = read_grant(db, actor, &op.id)?.ok_or_else(|| ERR_STATE.to_owned())?;
            if &g.operation != op || (action != "status" && expected_epoch != g.epoch) {
                return Err(ERR_STATE.into());
            }
            let (from, to) = match action {
                "status" => return Ok(g),
                "start" => (Phase::Reserved, Some(Phase::Started)),
                "authorize" => (Phase::Started, None),
                "finish" => (Phase::Started, Some(Phase::Finished)),
                "cancel" => (Phase::Reserved, Some(Phase::Canceled)),
                _ => return Err(ERR_DENIED.into()),
            };
            if let Some(target) = to {
                if g.phase == target && matches!(target, Phase::Finished | Phase::Canceled) {
                    return Ok(g);
                }
            }
            if g.phase != from {
                return Err(ERR_STATE.into());
            }
            let epoch = authority_epoch(db)?;
            if g.epoch != epoch {
                return Err(ERR_STATE.into());
            }
            if let Some(target) = to {
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"UPDATE vault_authority_operations SET phase=? WHERE id=? AND actor=?",
                        &text_param(target.as_str()),
                        &text_param(&op.id),
                        &text_param(actor),
                    ],
                )?;
                if target == Phase::Finished
                    && matches!(g.operation.kind, Kind::Membership | Kind::Removal)
                {
                    execute(db, DB_EXEC, &[b"UPDATE vault_authority SET epoch=epoch+1"])?;
                }
                g.phase = target;
            }
            Ok(g)
        })
    }

    pub(crate) fn serve(&mut self, actor: &str, peer: &str, reader: &Reader) -> Result<(), String> {
        if reader != &self.reader {
            return Err(ERR_DENIED.into());
        }
        in_tx(&mut self.db, |db| {
            require_member(db, actor)?;
            require_member(db, peer)?;
            let mut changing = false;
            bound_rows(
                db,
                DB_PREPARE,
                b"SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE kind IN ('membership','removal') AND phase IN ('reserved','started'))",
                &[],
                1,
                |row| {
                    changing = take_integer(row)? != 0;
                    Ok(())
                },
            )?;
            if changing {
                return Err(ERR_BUSY.into());
            }
            Ok(())
        })
    }
}

fn in_tx<T>(db: &mut Handle, f: impl FnOnce(&mut Handle) -> Result<T, String>) -> Result<T, String> {
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    match f(db) {
        Ok(v) => {
            execute(db, DB_EXEC, &[b"COMMIT"])?;
            Ok(v)
        }
        Err(e) => {
            let _ = execute(db, DB_EXEC, &[b"ROLLBACK"]);
            Err(e)
        }
    }
}

fn authority_epoch(db: &mut Handle) -> Result<i64, String> {
    let mut epoch = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT epoch FROM vault_authority",
        &[],
        1,
        |row| {
            epoch = Some(take_integer(row)?);
            Ok(())
        },
    )?;
    epoch.ok_or_else(|| ERR_UNAVAILABLE.into())
}

fn require_member(db: &mut Handle, id: &str) -> Result<(), String> {
    let mut enrolled = false;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT EXISTS(SELECT 1 FROM vault_authority_members WHERE id=?)",
        &[&text_param(id)],
        1,
        |row| {
            enrolled = take_integer(row)? != 0;
            Ok(())
        },
    )?;
    if !enrolled {
        return Err(ERR_DENIED.into());
    }
    Ok(())
}

fn require_idle(db: &mut Handle) -> Result<(), String> {
    let mut active = false;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT EXISTS(SELECT 1 FROM vault_authority_operations WHERE phase IN ('reserved','started'))",
        &[],
        1,
        |row| {
            active = take_integer(row)? != 0;
            Ok(())
        },
    )?;
    if active {
        return Err(ERR_BUSY.into());
    }
    Ok(())
}

fn read_grant(db: &mut Handle, actor: &str, id: &str) -> Result<Option<Grant>, String> {
    let mut out = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT kind,subject,generation,epoch,phase FROM vault_authority_operations WHERE id=? AND actor=?",
        &[&text_param(id), &text_param(actor)],
        5,
        |row| {
            let kind_s = db_string(row)?;
            let subject = db_string(row)?;
            let generation = take_integer(row)?;
            let epoch = take_integer(row)?;
            let phase_s = db_string(row)?;
            let kind = Kind::from_str(&kind_s).ok_or("invalid authority kind")?;
            let phase = Phase::from_str(&phase_s).ok_or("invalid authority phase")?;
            out = Some(Grant {
                operation: Operation {
                    id: id.to_owned(),
                    kind,
                    subject,
                    generation,
                },
                epoch,
                phase,
            });
            Ok(())
        },
    )?;
    Ok(out)
}

/// Inspects a serialized replication log snapshot for sealed credential cells and
/// returns the single SecretCapability required to read all of them.
pub(crate) fn vault_history_reader(snapshot: &[u8]) -> Result<SecretCapability, String> {
    #[derive(Deserialize)]
    struct Change {
        #[serde(rename = "Table", alias = "table", default)]
        table: String,
        #[serde(rename = "Column", alias = "column", default)]
        column: String,
        #[serde(rename = "Value", alias = "value", default)]
        value: SqliteValue,
    }
    #[derive(Default, Deserialize)]
    struct SqliteValue {
        #[serde(rename = "Type", alias = "type", default)]
        kind: String,
        #[serde(rename = "Data", alias = "data", default)]
        data: Value,
    }
    let changes: Vec<Change> =
        serde_json::from_slice(snapshot).map_err(|_| "invalid state log snapshot")?;
    let mut required = SecretCapability::default();
    for change in changes {
        let is_cred = matches!(
            (change.table.as_str(), change.column.as_str()),
            ("agent_credentials", "value")
                | ("git_identities", "secret")
                | ("mcp_credentials", "state")
        );
        if !is_cred {
            continue;
        }
        let cell: Vec<u8> = match change.value.kind.as_str() {
            "text" => change
                .value
                .data
                .as_str()
                .ok_or("invalid credential log cell")?
                .as_bytes()
                .to_vec(),
            "blob" => {
                let s = change
                    .value
                    .data
                    .as_str()
                    .ok_or("invalid credential log cell")?;
                use base64::Engine;
                base64::engine::general_purpose::STANDARD
                    .decode(s.as_bytes())
                    .map_err(|_| "invalid credential log cell")?
            }
            _ => continue,
        };
        let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&cell) else {
            continue;
        };
        if !map.contains_key("seal_format") {
            continue;
        }
        let envelope: VaultEnvelope = serde_json::from_slice(&cell)
            .map_err(|_| "peer has no matching sealed history reader")?;
        if envelope.seal_format != VAULT_SEAL_FORMAT || envelope.seal_revision == 0 {
            return Err("peer has no matching sealed history reader".into());
        }
        let cap = sealed_secret_capability(&envelope.sealed_payload)
            .map_err(|_| "peer has no matching sealed history reader")?;
        if required.version != 0 && required != cap {
            return Err("peer has no matching sealed history reader".into());
        }
        required = cap;
    }
    Ok(required)
}

pub(crate) fn mcp_snapshot_proof(key: &[u8; 32], nonce: &[u8; 32], digest: &[u8; 32]) -> [u8; 32] {
    hmac_sha256(
        key,
        &[b"agentpack vault legacy MCP proof v1\x00", nonce, digest],
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultProvision {
    #[serde(rename = "AuthorityID")]
    authority_id: String,
    #[serde(rename = "Endpoint")]
    #[allow(dead_code)]
    endpoint: String,
    #[serde(rename = "Pin")]
    #[allow(dead_code)]
    pin: String,
    #[serde(rename = "Member")]
    #[allow(dead_code)]
    member: VaultTlsFiles,
    #[serde(rename = "Server")]
    server: Option<VaultServerProvision>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultServerProvision {
    #[serde(rename = "Listen")]
    #[allow(dead_code)]
    listen: String,
    #[serde(rename = "StateHome")]
    state_home: String,
    #[serde(rename = "TLS")]
    #[allow(dead_code)]
    tls: VaultTlsFiles,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VaultTlsFiles {
    #[serde(rename = "Certificate")]
    #[allow(dead_code)]
    certificate: String,
    #[serde(rename = "Key")]
    #[allow(dead_code)]
    key: String,
    #[serde(rename = "CA")]
    #[allow(dead_code)]
    ca: String,
}

fn read_vault_provision(path: &Path) -> Result<VaultProvision, String> {
    if !path.is_absolute() {
        return Err("vault provisioning file requires an absolute path".into());
    }
    let meta = fs::metadata(path).map_err(|_| "cannot open vault provisioning file")?;
    if !meta.is_file() || meta.len() > 16384 {
        return Err("invalid vault provisioning file".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .map_err(|_| "cannot open vault provisioning file")?
        .take(16385)
        .read_to_end(&mut data)
        .map_err(|_| "invalid vault provisioning file")?;
    if data.len() > 16384 {
        return Err("invalid vault provisioning file".into());
    }
    serde_json::from_slice(&data).map_err(|_| "invalid vault provisioning file".into())
}

/// Offline CLI: `ap gateway vault-init PROVISION_FILE NODE_ID [NODE_ID...]`
pub(crate) fn cli_vault_init(args: &[std::ffi::OsString]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("expected gateway vault-init PROVISION_FILE NODE_ID [NODE_ID...]".into());
    }
    let home = lifecycle::home()?;
    let provision_path = PathBuf::from(&args[0]);
    let provision = read_vault_provision(&provision_path)?;
    let server = provision.server.ok_or(
        "vault authority initialization requires a separate state home, authority ID and roster",
    )?;
    let state_home = PathBuf::from(&server.state_home);
    if !state_home.is_absolute() || provision.authority_id.is_empty() {
        return Err(
            "vault authority initialization requires a separate state home, authority ID and roster"
                .into(),
        );
    }
    let key = load_mesh_secret_key(&home)?;
    let reader = Reader {
        capability: mesh_secret_capability(&key, true),
        revision: VAULT_READER_REVISION,
    };
    let mut nodes: Vec<String> = args[1..]
        .iter()
        .map(|s| {
            s.to_str()
                .map(str::to_owned)
                .ok_or_else(|| ERR_DENIED.to_owned())
        })
        .collect::<Result<_, _>>()?;
    nodes.sort();
    let before = nodes.len();
    nodes.dedup();
    if nodes.len() != before {
        return Err("duplicate Vault authority roster member".into());
    }
    let mut members = Vec::with_capacity(nodes.len());
    for id in nodes {
        if id.is_empty() || id.len() > 256 || id.starts_with("site:") {
            return Err(ERR_DENIED.into());
        }
        members.push(Member {
            id,
            reader: reader.clone(),
        });
    }
    fs::create_dir(&state_home).map_err(|e| format!("create vault authority home: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&state_home, fs::Permissions::from_mode(0o700));
    }
    let db_lib = libraries::load_pinned("db")?;
    let db = crate::state::bootstrap::open(&state_home, &db_lib)?;
    let mut authority = Authority::initialize(db, &provision.authority_id, reader)?;
    authority.replace_members(1, &members)?;
    Ok(())
}

/// CLI: `ap gateway vault-finish-login LOGIN_ID`
pub(crate) fn cli_vault_finish_login(args: &[std::ffi::OsString]) -> Result<(), String> {
    if args.len() != 1 || args[0].is_empty() {
        return Err("expected gateway vault-finish-login LOGIN_ID".into());
    }
    let id = args[0].to_str().ok_or("invalid login ID")?;
    let encoded = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
    let body = local_gateway_post(&format!("/api/mcp/logins/{encoded}/finish"), None)?;
    println!("{body}");
    Ok(())
}

/// CLI: `ap gateway vault-finish-rotation CREDENTIAL_ID` / `ap gateway vault-seal-mcp CREDENTIAL_ID`
pub(crate) fn cli_vault_credential_action(
    cmd: &str,
    args: &[std::ffi::OsString],
) -> Result<(), String> {
    if args.len() != 1 || args[0].is_empty() || args[0] == "." || args[0] == ".." {
        return Err(format!("expected gateway {cmd} CREDENTIAL_ID"));
    }
    let id = args[0].to_str().ok_or("invalid credential ID")?;
    let action = if cmd == "vault-seal-mcp" {
        "seal"
    } else {
        "finish-rotation"
    };
    let encoded = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
    let body = local_gateway_post(&format!("/api/mcp/credentials/{encoded}/{action}"), None)?;
    println!("{body}");
    Ok(())
}

pub(crate) fn local_gateway_call(
    method: &str,
    path: &str,
    json_body: Option<&[u8]>,
) -> Result<String, String> {
    let home = lifecycle::home()?;
    let (record, address) = lifecycle::load_node(&home.join("network"))?;
    let url = format!("http://{address}{path}");
    let auth = format!("Bearer {}", record.secret);
    // The longest route timeout: adding a global package downloads it.
    let client = lifecycle::local_client(Duration::from_secs(120));
    let mut response = match method {
        "GET" => client.get(&url).header("Authorization", &auth).call(),
        "POST" => {
            let req = client
                .post(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "PUT" => {
            let req = client
                .put(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "PATCH" => {
            let req = client
                .patch(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            match json_body {
                Some(b) => req.send(b),
                None => req.send_empty(),
            }
        }
        "DELETE" => {
            let req = client.delete(&url).header("Authorization", &auth);
            if let Some(b) = json_body {
                req.header("Content-Type", "application/json")
                    .force_send_body()
                    .send(b)
            } else {
                req.call()
            }
        }
        _ => return Err(format!("unsupported HTTP method {method}")),
    }
    .map_err(|e| format!("gateway request {method} {path}: {e}"))?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| e.to_string())?;
    if status >= 400 {
        return Err(text.trim().to_owned());
    }
    Ok(text.trim_end().to_owned())
}

fn local_gateway_post(path: &str, body: Option<&[u8]>) -> Result<String, String> {
    local_gateway_call("POST", path, body)
}

/// `GET /api/library/replication/vault-readiness`
pub(in crate::gateway) fn serve_vault_readiness(
    g: &mut Gateway,
    _request: &mut Request,
    _call: &Call,
) -> Result<Reply, Failure> {
    if std::env::var("AGENTPACK_STAGE_VAULT_READINESS").as_deref() != Ok("1") {
        return Err((404, "not found"));
    }
    let home = g.archive.home;
    let configured = vault_authority_staged(g.db).unwrap_or(false);
    let reply = match load_mesh_secret_key(home) {
        Ok(key) => {
            let cap = mesh_secret_capability(&key, true);
            match check_secret_write_preflight(&cap, &[], &BTreeMap::new()) {
                Ok(()) => json!({
                    "readers_ready": true,
                    "sealed_writes_enabled": configured,
                }),
                Err(reason) => {
                    g.logs.hook.fail_msg(&reason);
                    json!({
                        "readers_ready": false,
                        "sealed_writes_enabled": configured,
                        "reason": reason,
                    })
                }
            }
        }
        Err(reason) => {
            g.logs.hook.fail_msg(&reason);
            json!({
                "readers_ready": false,
                "sealed_writes_enabled": configured,
                "reason": reason,
            })
        }
    };
    let mut res = gateway::json_response(format!("{reply}\n"));
    res = gateway::add(res, "Cache-Control", "no-store");
    Ok(res)
}

/// `POST /api/sync/vault/mcp-proof` (mesh-only)
pub(in crate::gateway) fn serve_mcp_conversion_proof(
    g: &mut Gateway,
    request: &mut Request,
    _call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct ProofReq {
        id: String,
        #[serde(with = "super::secrets::base64_bytes")]
        nonce: Vec<u8>,
    }
    let req: ProofReq = super::read_json_limit(request, 1024)?;
    if req.id.is_empty() || req.nonce.len() != 32 || req.nonce.iter().all(|&b| b == 0) {
        return Err((400, "invalid MCP conversion challenge"));
    }
    if !vault_authority_staged(g.db).unwrap_or(false) {
        return Err((404, "not found"));
    }
    let key = load_mesh_secret_key(g.archive.home).map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (500, "gateway operation failed")
    })?;
    let mut row_client = None;
    let mut row_state = None;
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT client, state FROM mcp_credentials WHERE id=?",
        &[&text_param(&req.id)],
        2,
        |row| {
            row_client = Some(db_string(row)?);
            row_state = Some(db_string(row)?);
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    let (Some(client), Some(state)) = (row_client, row_state) else {
        return Err((404, "MCP credential not found"));
    };
    if is_sealed_cell(&state) {
        return Err((409, "MCP credential conversion requires matching state on every enrolled peer"));
    }
    let digest = legacy_mcp_digest(&client, &state);
    let nonce: [u8; 32] = req.nonce.try_into().unwrap();
    let proof = mcp_snapshot_proof(&key, &nonce, &digest);
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(proof);
    Ok(gateway::json_response(format!("\"{encoded}\"\n")))
}

/// `POST /api/mcp/credentials/{id}/seal`
pub(in crate::gateway) fn serve_convert_legacy_mcp(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    let id = call.param("id")?;
    if !vault_authority_staged(g.db).unwrap_or(false) {
        return Err((409, "sealed credential write requires a mesh write fence"));
    }
    let mut found = None;
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT account, client, state FROM mcp_credentials WHERE id=?",
        &[&text_param(&id)],
        3,
        |row| {
            found = Some((db_string(row)?, db_string(row)?, db_string(row)?));
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    let Some((owner_acct, client_json, state_json)) = found else {
        return Err((404, "MCP credential not found"));
    };
    if owner_acct != account.email {
        return Err((404, "MCP credential not found"));
    }
    if is_sealed_cell(&state_json) {
        return Ok(gateway::json_response("{\"sealed\":true}\n".into()));
    }
    let meta = check_legacy_mcp_conversion(&client_json, &state_json).map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (400, "invalid MCP credential state")
    })?;
    if !meta.convertible {
        return Err((400, "MCP conversion requires a renewable OAuth credential with a known authentication style"));
    }
    let key = load_mesh_secret_key(g.archive.home).map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (500, "gateway operation failed")
    })?;
    let mut codec = g.credentials.codec().map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (500, "gateway operation failed")
    })?;
    let payload_plain = format!("{{\"client\":{client_json},\"state\":{state_json}}}");
    let record = super::secrets::SecretRecord {
        table: "mcp_credentials",
        account: &account.email,
        row: &id,
        revision: 1,
    };
    let sealed_bytes = codec
        .seal(&record, &key, payload_plain.as_bytes())
        .map_err(|e| {
            g.logs.hook.fail_msg(&e);
            (500, "gateway operation failed")
        })?;
    let cell = json!({
        "seal_format": VAULT_SEAL_FORMAT,
        "seal_revision": 1,
        "sealed_payload": base64::engine::general_purpose::STANDARD.encode(&sealed_bytes),
        "generation": meta.generation,
        "status": meta.status,
        "issuer": meta.issuer,
        "expires_at": meta.expires_at,
        "names": meta.names,
    });
    let cell_str = serde_json::to_string(&cell).map_err(|_| gateway::UNAVAILABLE)?;
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE mcp_credentials SET client='', state=? WHERE id=? AND account=?",
                &text_param(&cell_str),
                &text_param(&id),
                &text_param(&account.email),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    Ok(gateway::json_response("{\"sealed\":true}\n".into()))
}

/// `POST /api/mcp/logins/{login}/finish`
pub(in crate::gateway) fn serve_finish_committed_mcp_login(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if !matches!(call.caller, gateway::http::Caller::Browser | gateway::http::Caller::Cli) {
        return Err((403, "the owning account is required to recover an OAuth login"));
    }
    let account = super::require_enabled_account(g.db, call)?;
    if !vault_authority_staged(g.db).unwrap_or(false) {
        return Err((404, "not found"));
    }
    let login_id = call.param("login")?;
    let mut cred_id = None;
    let res = bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT credential_id FROM mcp_login_commits WHERE login_id=? AND account=?",
        &[&text_param(&login_id), &text_param(&account.email)],
        1,
        |row| {
            cred_id = Some(db_string(row)?);
            Ok(())
        },
    );
    if res.is_err() || cred_id.is_none() {
        return Err((404, "no recoverable local MCP login commit"));
    }
    let cred_id = cred_id.unwrap();
    Ok(gateway::json_response(
        format!("{}\n", json!({"credential_id": cred_id})),
    ))
}

/// `POST /api/mcp/credentials/{id}/finish-rotation`
pub(in crate::gateway) fn serve_finish_committed_mcp_rotation(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = super::require_enabled_account(g.db, call)?;
    if !vault_authority_staged(g.db).unwrap_or(false) {
        return Err((404, "not found"));
    }
    let cred_id = call.param("id")?;
    let mut found = None;
    let res = bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT c.operation_id, c.generation FROM mcp_rotation_commits c JOIN mcp_credentials m ON m.id=c.credential_id WHERE c.credential_id=? AND m.account=? ORDER BY c.generation DESC LIMIT 1",
        &[&text_param(&cred_id), &text_param(&account.email)],
        2,
        |row| {
            found = Some((db_string(row)?, take_integer(row)?));
            Ok(())
        },
    );
    let Ok(()) = res else {
        return Err((404, "no recoverable local MCP rotation commit"));
    };
    let Some((op_id, generation)) = found else {
        return Err((404, "no recoverable local MCP rotation commit"));
    };
    Ok(gateway::json_response(
        format!("{}\n", json!({"operation_id": op_id, "reserved_generation": generation})),
    ))
}

pub(crate) fn vault_authority_staged(db: &mut Handle) -> Result<bool, String> {
    let mut staged = false;
    let _ = bound_rows(
        db,
        DB_PREPARE,
        b"SELECT value FROM mesh_settings WHERE key='vault_authority_staged'",
        &[],
        1,
        |row| {
            let v = db_string(row)?;
            staged = v == "1" || v == "true";
            Ok(())
        },
    );
    Ok(staged)
}

pub(crate) fn is_sealed_cell(state_json: &str) -> bool {
    serde_json::from_str::<Value>(state_json)
        .ok()
        .and_then(|v| v.get("seal_format").and_then(Value::as_i64))
        .is_some()
}

fn legacy_mcp_digest(client: &str, state: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(client.as_bytes());
    hasher.update([0]);
    hasher.update(state.as_bytes());
    hasher.finalize().into()
}

struct LegacyConversionMeta {
    generation: i64,
    status: String,
    issuer: String,
    expires_at: Option<String>,
    names: Vec<String>,
    convertible: bool,
}

fn check_legacy_mcp_conversion(client_json: &str, state_json: &str) -> Result<LegacyConversionMeta, String> {
    let client: Value = if client_json.is_empty() {
        json!({})
    } else {
        serde_json::from_str(client_json).map_err(|_| "unreadable MCP credential client")?
    };
    let state: Value =
        serde_json::from_str(state_json).map_err(|_| "unreadable MCP credential state")?;
    let generation = state.get("generation").and_then(Value::as_i64).unwrap_or(0);
    let status = state
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let issuer = client
        .get("issuer")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let auth_style = client.get("auth_style").and_then(Value::as_i64).unwrap_or(0);
    let mut names = BTreeSet::new();
    for field in ["headers", "env"] {
        if let Some(obj) = state.get(field).and_then(Value::as_object) {
            for k in obj.keys() {
                names.insert(k.clone());
            }
        }
    }
    let token = state.get("token").and_then(Value::as_object);
    let refresh = token
        .and_then(|t| t.get("refresh_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let expires_at = token
        .and_then(|t| t.get("expiry"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let convertible = generation > 0
        && generation < i64::MAX
        && !refresh.is_empty()
        && matches!(auth_style, 1 | 2);
    Ok(LegacyConversionMeta {
        generation,
        status,
        issuer,
        expires_at,
        names: names.into_iter().collect(),
        convertible,
    })
}

/// Ensure we can open an isolated Vault authority client over mTLS with SPKI pin verification.
#[allow(dead_code)]
pub(crate) fn verify_spki_pin(cert_der: &[u8], expected_pin_hex: &str) -> Result<(), String> {
    let expected = hex_decode(expected_pin_hex)?;
    if expected.len() != 32 {
        return Err(ERR_DENIED.into());
    }
    use sha2::{Digest, Sha256};
    let actual = Sha256::digest(cert_der);
    if actual.as_slice() != expected.as_slice() {
        return Err(ERR_DENIED.into());
    }
    Ok(())
}

/// Zeroizing helper for temporary sensitive strings.
#[allow(dead_code)]
pub(crate) fn zeroize_string(s: String) -> Zeroizing<String> {
    Zeroizing::new(s)
}

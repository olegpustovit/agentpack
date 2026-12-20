//! Git identities, SSH keygen/import/scan, GitHub device login, bindings, and
//! sealed delivery through libap_secrets (op 3 seal, op 4 open, op 7 redaction, op 12 delivery).

use super::harnesses::{atomic_write_private, user_home_dir};
use super::secrets::{
    load_mesh_secret_key, random_base32_text, random_hex, GitIdentityDelivery, SecretRecord,
    SecretsCodec, VaultEnvelope, VAULT_SEAL_FORMAT,
};
use super::vault_fence::{is_sealed_cell, vault_authority_staged};
use crate::gateway::{self, http::Call, Failure, Gateway, Reply, Request};
use crate::libraries::Handle;
use crate::state::obs::{runtime::Runtime, Event};
use crate::state::{
    bound_rows, db_string, execute, integer, take_integer, text_param, DB_EXEC, DB_PREPARE,
};
use base64::Engine;
use chrono::{DateTime, Utc};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

const GIT_IDENTITY_KEY_LIMIT: usize = 64 << 10;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct GitIdentitySecret {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) ssh_private: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) ssh_public: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) gh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) gh_login: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_verified_emails: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) gh_noreply: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_ssh_aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) key_on_github: bool,
    #[serde(default)]
    pub(crate) generation: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SealedGitIdentityCell {
    #[serde(flatten)]
    pub(crate) envelope: VaultEnvelope,
    pub(crate) generation: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) ssh_public: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) gh_login: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_verified_emails: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) gh_noreply: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) gh_ssh_aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) key_on_github: bool,
    #[serde(default)]
    pub(crate) gh_connected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitIdentityRow {
    pub(crate) id: String,
    pub(crate) account: String,
    pub(crate) label: String,
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) created_node: String,
    pub(crate) created_at: i64,
    pub(crate) secret_raw: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitIdentityInfo {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) email: String,
    #[serde(default)]
    pub(crate) uses: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) github: Option<GitIdentityGitHubInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) github_ssh_aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<GitIdentityKeyInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitIdentityGitHubInfo {
    #[serde(default)]
    pub(crate) login: String,
    #[serde(default)]
    pub(crate) verified_emails: Vec<String>,
    #[serde(default)]
    pub(crate) noreply: String,
    #[serde(default)]
    pub(crate) connected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitIdentityKeyInfo {
    pub(crate) fingerprint: String,
    pub(crate) public_key: String,
    pub(crate) on_github: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitIdentityBinding {
    pub(crate) account: String,
    pub(crate) scope: String,
    pub(crate) target: String,
    pub(crate) node_id: String,
    pub(crate) identity_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ResolvedGitIdentity {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) identity: String,
    pub(crate) via: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) target: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) remote: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) repo_email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) github_setup: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) can_push: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct GitHubProfile {
    pub(crate) login: String,
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) verified_emails: Vec<String>,
    #[serde(default)]
    pub(crate) noreply: String,
    #[serde(default)]
    pub(crate) scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct GitHubLoginStep {
    pub(crate) id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) code: String,
    pub(crate) state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) expires_at: Option<String>,
}

#[derive(Clone)]
pub(crate) struct GitHubLoginState {
    pub(crate) account: String,
    pub(crate) step: GitHubLoginStep,
    pub(crate) token: Zeroizing<String>,
    pub(crate) profile: Option<GitHubProfile>,
    pub(crate) cancelled: bool,
}

#[derive(Default)]
pub(crate) struct GitHubLogins {
    pub(crate) steps: Arc<Mutex<BTreeMap<String, GitHubLoginState>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScannedSshKey {
    pub(crate) path: String,
    pub(crate) fingerprint: String,
    pub(crate) state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) on_github: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ScannedGitIdentity {
    pub(crate) name: String,
    pub(crate) email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) github: String,
    pub(crate) keys: Vec<ScannedSshKey>,
}

pub(crate) fn git_identity_record<'a>(account: &'a str, id: &'a str, revision: u64) -> SecretRecord<'a> {
    SecretRecord {
        table: "git_identities",
        account,
        row: id,
        revision,
    }
}

pub(crate) fn ssh_key_fingerprint(public_key: &str) -> String {
    let mut parts = public_key.split_whitespace();
    let Some(_kind) = parts.next() else {
        return String::new();
    };
    let Some(blob_b64) = parts.next() else {
        return String::new();
    };
    let Ok(blob) = base64::engine::general_purpose::STANDARD.decode(blob_b64.as_bytes()) else {
        return String::new();
    };
    let digest = Sha256::digest(&blob);
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    )
}

pub(crate) fn generate_ssh_key() -> Result<(Zeroizing<String>, String), String> {
    let dir = tempfile::Builder::new()
        .prefix("ap-sshgen-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let priv_path = dir.path().join("id_ed25519");
    let pub_path = dir.path().join("id_ed25519.pub");
    let out = Command::new("ssh-keygen")
        .args(["-t", "ed25519", "-N", "", "-C", "", "-q", "-f"])
        .arg(&priv_path)
        .output()
        .map_err(|e| format!("run ssh-keygen: {e}"))?;
    if !out.status.success() {
        return Err("failed to generate SSH key".into());
    }
    let private = fs::read_to_string(&priv_path).map_err(|e| e.to_string())?;
    let public = fs::read_to_string(&pub_path)
        .map_err(|e| e.to_string())?
        .trim()
        .to_owned();
    Ok((Zeroizing::new(private), public))
}

pub(crate) fn parse_ssh_private_key(raw: &str) -> Result<(Zeroizing<String>, String), String> {
    let normalized = format!("{}\n", raw.replace("\r\n", "\n").trim());
    if normalized.len() > GIT_IDENTITY_KEY_LIMIT || !normalized.contains("PRIVATE KEY") {
        return Err("enter a valid SSH private key".into());
    }
    let dir = tempfile::Builder::new()
        .prefix("ap-sshparse-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let priv_path = dir.path().join("key");
    atomic_write_private(&priv_path, normalized.as_bytes())?;
    let out = Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(&priv_path)
        .output()
        .map_err(|e| format!("run ssh-keygen: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
        if stderr.contains("passphrase") || stderr.contains("incorrect") {
            return Err("SSH private keys with a passphrase cannot be used".into());
        }
        return Err("enter a valid SSH private key".into());
    }
    let public = String::from_utf8(out.stdout)
        .map_err(|_| "enter a valid SSH private key")?
        .trim()
        .to_owned();
    if ssh_key_fingerprint(&public).is_empty() {
        return Err("enter a valid SSH private key".into());
    }
    Ok((Zeroizing::new(normalized), public))
}

pub(crate) fn valid_git_identity_text(value: &str) -> bool {
    !value.is_empty() && value.len() <= 254 && !value.contains(['\r', '\n', '\0'])
}

pub(crate) fn valid_git_identity_email(value: &str) -> bool {
    valid_git_identity_text(value) && email_address::EmailAddress::is_valid(value)
}

pub(crate) fn git_remote_key(origin: &str) -> String {
    let origin = origin.trim();
    let (host, path) = if origin.contains("://") {
        let Ok(remote) = url::Url::parse(origin) else {
            return String::new();
        };
        if !matches!(remote.scheme(), "ssh" | "git" | "http" | "https") {
            return String::new();
        }
        let Some(host) = remote.host_str() else {
            return String::new();
        };
        (host.to_owned(), remote.path().trim_start_matches('/').to_owned())
    } else {
        let Some((left, right)) = origin.split_once(':') else {
            return String::new();
        };
        let host = if let Some((_, after)) = left.split_once('@') {
            after
        } else if left.contains('.') {
            left
        } else {
            return String::new();
        };
        (host.to_owned(), right.to_owned())
    };
    let trimmed = path.strip_suffix(".git").unwrap_or(&path);
    let Some((owner, repo)) = trimmed.split_once('/') else {
        return String::new();
    };
    let part_re = Regex::new(r"^[A-Za-z0-9._-]+$").unwrap();
    if !part_re.is_match(&host)
        || !part_re.is_match(owner)
        || !part_re.is_match(repo)
        || matches!(owner, "." | "..")
        || matches!(repo, "." | "..")
    {
        return String::new();
    }
    format!("{}/{owner}/{repo}", host.to_ascii_lowercase())
}

pub(crate) fn parse_git_identity_remote_binding(spec: &str) -> Option<(&'static str, String)> {
    let spec = spec.trim();
    if spec.is_empty()
        || spec.contains("://")
        || spec.contains('\\')
        || spec.starts_with('/')
        || spec.starts_with("./")
        || spec.starts_with("../")
    {
        return None;
    }
    let part_re = Regex::new(r"^[A-Za-z0-9._-]+$").unwrap();
    if let Some(prefix) = spec.strip_suffix("/*") {
        let (host, owner) = prefix.split_once('/')?;
        if host.contains('.')
            && part_re.is_match(host)
            && part_re.is_match(owner)
            && !matches!(owner, "." | "..")
        {
            return Some(("owner", format!("{}/{owner}", host.to_ascii_lowercase())));
        }
        return None;
    }
    let parts: Vec<&str> = spec.split('/').collect();
    if parts.len() == 3
        && parts[0].contains('.')
        && parts
            .iter()
            .all(|p| part_re.is_match(p) && !matches!(*p, "." | ".."))
    {
        return Some((
            "repo",
            format!("{}/{}/{}", parts[0].to_ascii_lowercase(), parts[1], parts[2]),
        ));
    }
    None
}

fn secret_metadata(
    secret_raw: &str,
) -> (
    String,
    String,
    Vec<String>,
    String,
    Vec<String>,
    Vec<String>,
    bool,
    bool,
) {
    if is_sealed_cell(secret_raw) {
        if let Ok(cell) = serde_json::from_str::<SealedGitIdentityCell>(secret_raw) {
            return (
                cell.ssh_public,
                cell.gh_login,
                cell.gh_verified_emails,
                cell.gh_noreply,
                cell.gh_scopes,
                cell.gh_ssh_aliases,
                cell.key_on_github,
                cell.gh_connected,
            );
        }
    }
    if let Ok(sec) = serde_json::from_str::<GitIdentitySecret>(secret_raw) {
        let connected = !sec.gh_token.is_empty();
        return (
            sec.ssh_public,
            sec.gh_login,
            sec.gh_verified_emails,
            sec.gh_noreply,
            sec.gh_scopes,
            sec.gh_ssh_aliases,
            sec.key_on_github,
            connected,
        );
    }
    Default::default()
}

pub(crate) fn public_git_identity(row: &GitIdentityRow, uses: i64) -> GitIdentityInfo {
    let (
        ssh_public,
        gh_login,
        gh_verified_emails,
        gh_noreply,
        gh_scopes,
        gh_ssh_aliases,
        key_on_github,
        gh_connected,
    ) = secret_metadata(&row.secret_raw);
    let key = (!ssh_public.is_empty()).then(|| GitIdentityKeyInfo {
        fingerprint: ssh_key_fingerprint(&ssh_public),
        public_key: ssh_public,
        on_github: key_on_github,
    });
    let github = (!gh_login.is_empty()).then(|| GitIdentityGitHubInfo {
        login: gh_login,
        verified_emails: gh_verified_emails,
        noreply: gh_noreply,
        connected: gh_connected,
        scopes: gh_scopes,
    });
    GitIdentityInfo {
        id: row.id.clone(),
        label: row.label.clone(),
        name: row.name.clone(),
        email: row.email.clone(),
        uses,
        github,
        github_ssh_aliases: gh_ssh_aliases,
        key,
    }
}

fn encode_git_secret(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    account: &str,
    id: &str,
    previous_raw: Option<&str>,
    secret: &GitIdentitySecret,
    sealed: bool,
) -> Result<String, String> {
    if !sealed {
        return serde_json::to_string(secret).map_err(|e| e.to_string());
    }
    let prev_rev = previous_raw
        .filter(|s| is_sealed_cell(s))
        .and_then(|s| serde_json::from_str::<SealedGitIdentityCell>(s).ok())
        .map(|c| c.envelope.seal_revision)
        .unwrap_or(0);
    let mesh_key = load_mesh_secret_key(home)?;
    let c = codec
        .as_mut()
        .ok_or("libap_secrets is required to seal git identity secrets")?;
    let plain = Zeroizing::new(serde_json::to_vec(secret).map_err(|e| e.to_string())?);
    let rec = git_identity_record(account, id, prev_rev + 1);
    let payload = c.seal(&rec, &mesh_key, &plain)?;
    let cell = SealedGitIdentityCell {
        envelope: VaultEnvelope {
            seal_format: VAULT_SEAL_FORMAT,
            seal_revision: rec.revision,
            sealed_payload: payload,
        },
        generation: secret.generation,
        ssh_public: secret.ssh_public.clone(),
        gh_login: secret.gh_login.clone(),
        gh_verified_emails: secret.gh_verified_emails.clone(),
        gh_noreply: secret.gh_noreply.clone(),
        gh_scopes: secret.gh_scopes.clone(),
        gh_ssh_aliases: secret.gh_ssh_aliases.clone(),
        key_on_github: secret.key_on_github,
        gh_connected: !secret.gh_token.is_empty(),
    };
    serde_json::to_string(&cell).map_err(|e| e.to_string())
}

fn open_git_secret(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    account: &str,
    id: &str,
    secret_raw: &str,
) -> Result<GitIdentitySecret, String> {
    if !is_sealed_cell(secret_raw) {
        return serde_json::from_str(secret_raw)
            .map_err(|_| "unreadable git identity secret".into());
    }
    let cell: SealedGitIdentityCell =
        serde_json::from_str(secret_raw).map_err(|_| "invalid sealed git identity")?;
    let mesh_key = load_mesh_secret_key(home)?;
    let c = codec
        .as_mut()
        .ok_or("libap_secrets is required to open sealed git identities")?;
    let rec = git_identity_record(account, id, cell.envelope.seal_revision);
    let plain = c.open(&rec, &mesh_key, &cell.envelope.sealed_payload)?;
    let secret: GitIdentitySecret =
        serde_json::from_slice(&plain).map_err(|_| "invalid sealed credential payload")?;
    if secret.generation != cell.generation {
        return Err("invalid sealed git identity generation".into());
    }
    Ok(secret)
}

/// Deliver a Git identity's secrets strictly through libap_secrets op 12 (when sealed).
pub(crate) fn deliver_git_identity(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    row: &GitIdentityRow,
) -> Result<GitIdentityDelivery, String> {
    if is_sealed_cell(&row.secret_raw) {
        let cell: SealedGitIdentityCell =
            serde_json::from_str(&row.secret_raw).map_err(|_| "invalid sealed git identity")?;
        let mesh_key = load_mesh_secret_key(home)?;
        let c = codec
            .as_mut()
            .ok_or("libap_secrets is required for sealed git identity delivery")?;
        let rec = git_identity_record(&row.account, &row.id, cell.envelope.seal_revision);
        if let Some(delivery) = c.git_identity_delivery(
            &rec,
            &mesh_key,
            &cell.envelope.sealed_payload,
            cell.generation,
        )? {
            return Ok(delivery);
        }
        let sec = open_git_secret(home, codec, &row.account, &row.id, &row.secret_raw)?;
        return Ok(GitIdentityDelivery {
            ssh_private: Zeroizing::new(sec.ssh_private),
            ssh_public: sec.ssh_public,
            gh_token: Zeroizing::new(sec.gh_token),
            gh_login: sec.gh_login,
            aliases: sec.gh_ssh_aliases,
        });
    }
    let sec: GitIdentitySecret =
        serde_json::from_str(&row.secret_raw).map_err(|_| "unreadable git identity secret")?;
    Ok(GitIdentityDelivery {
        ssh_private: Zeroizing::new(sec.ssh_private),
        ssh_public: sec.ssh_public,
        gh_token: Zeroizing::new(sec.gh_token),
        gh_login: sec.gh_login,
        aliases: sec.gh_ssh_aliases,
    })
}

fn require_git_owner(db: &mut Handle, call: &Call) -> Result<String, Failure> {
    let acct = gateway::account(db, call)?;
    if !acct.owner || acct.email.is_empty() {
        return Err((403, "an enabled owner account is required for git identities"));
    }
    Ok(acct.email)
}

pub(in crate::gateway) fn load_identities(
    db: &mut Handle,
    account: &str,
) -> Result<Vec<GitIdentityRow>, Failure> {
    let mut rows = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id, account, label, name, email, created_node, created_at, secret FROM git_identities WHERE account=? ORDER BY created_at, id",
        &[&text_param(account)],
        8,
        |row| {
            rows.push(GitIdentityRow {
                id: db_string(row)?,
                account: db_string(row)?,
                label: db_string(row)?,
                name: db_string(row)?,
                email: db_string(row)?,
                created_node: db_string(row)?,
                created_at: take_integer(row)?,
                secret_raw: db_string(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(rows)
}

pub(in crate::gateway) fn load_identity(
    db: &mut Handle,
    account: &str,
    id: &str,
) -> Result<Option<GitIdentityRow>, Failure> {
    let mut out = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id, account, label, name, email, created_node, created_at, secret FROM git_identities WHERE account=? AND id=?",
        &[&text_param(account), &text_param(id)],
        8,
        |row| {
            out = Some(GitIdentityRow {
                id: db_string(row)?,
                account: db_string(row)?,
                label: db_string(row)?,
                name: db_string(row)?,
                email: db_string(row)?,
                created_node: db_string(row)?,
                created_at: take_integer(row)?,
                secret_raw: db_string(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(out)
}

fn load_bindings(db: &mut Handle, account: &str) -> Result<Vec<GitIdentityBinding>, Failure> {
    let mut out = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT account, scope, target, node_id, identity_id FROM git_identity_bindings WHERE account=? ORDER BY scope, target, node_id",
        &[&text_param(account)],
        5,
        |row| {
            out.push(GitIdentityBinding {
                account: db_string(row)?,
                scope: db_string(row)?,
                target: db_string(row)?,
                node_id: db_string(row)?,
                identity_id: db_string(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(out)
}

fn load_default_id(db: &mut Handle, account: &str) -> Result<String, Failure> {
    let mut out = String::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT identity_id FROM git_identity_defaults WHERE account=?",
        &[&text_param(account)],
        1,
        |row| {
            out = db_string(row)?;
            Ok(())
        },
    )
    .map_err(|_| gateway::UNAVAILABLE)?;
    Ok(out)
}

// Go's gitIdentityBinding: the longest folder binding on this node containing directory, else the
// repo binding, else the owner binding. GitHub remotes compare case-insensitively.
fn binding_for<'a>(bindings: &'a [GitIdentityBinding], directory: &str, node: &str, remote: &str) -> Option<&'a GitIdentityBinding> {
    let github = remote.starts_with("github.com/");
    let remote = if github { remote.to_lowercase() } else { remote.to_owned() };
    let owner = remote.rsplit_once('/').map_or("", |(owner, _)| owner);
    let (mut folder, mut repo, mut by_owner) = (None::<&GitIdentityBinding>, None, None);
    for b in bindings {
        let target = if github { b.target.to_lowercase() } else { b.target.clone() };
        match b.scope.as_str() {
            "folder" => {
                if directory.is_empty() || b.node_id != node || b.target.len() <= folder.map_or(0, |f| f.target.len()) {
                    continue;
                }
                if Path::new(directory).strip_prefix(&b.target).is_ok() {
                    folder = Some(b);
                }
            }
            "repo" if target == remote && !remote.is_empty() && b.node_id.is_empty() => repo = Some(b),
            "owner" if target == owner && !owner.is_empty() && b.node_id.is_empty() => by_owner = Some(b),
            _ => {}
        }
    }
    folder.or(repo).or(by_owner)
}

/// The GitHub token a Crew CI watch polls with, as Go's crewWakeGitHubToken: the identity bound to the
/// project's newest checkout (preferring this machine) by folder, repo or owner, else the default.
pub(crate) fn crew_github_token(db: &mut Handle, home: &Path, incarnation: &str, project_key: &str) -> Result<Zeroizing<String>, String> {
    let unavailable = || "project Git identity unavailable".to_owned();
    let mut email = None;
    bound_rows(db, DB_PREPARE, b"SELECT email FROM users WHERE incarnation=? AND disabled=0", &[&text_param(incarnation)], 1, |row| {
        email = Some(db_string(row)?);
        Ok(())
    })?;
    let email = email.ok_or_else(unavailable)?;
    let mut checkout = None;
    bound_rows(db, DB_PREPARE, b"SELECT CASE WHEN worktree_of<>'' THEN worktree_of ELSE directory END,node_id
        FROM sessions WHERE owner_email=? AND CASE WHEN json_valid(started_by) THEN json_extract(started_by,'$.incarnation') END=?
        AND project_key=? AND transport<>'shell' ORDER BY node_id=(SELECT node_id FROM local_node WHERE id=1) DESC,last_used DESC,id LIMIT 1",
        &[&text_param(&email), &text_param(incarnation), &text_param(project_key)], 2, |row| {
            checkout = Some((db_string(row)?, db_string(row)?));
            Ok(())
        })?;
    let (directory, node) = checkout.ok_or_else(unavailable)?;
    // The canonical project key folds GitHub names, while existing binding targets preserve case.
    let bindings: Vec<GitIdentityBinding> = load_bindings(db, &email).map_err(|_| unavailable())?.into_iter()
        .map(|mut b| { if b.scope != "folder" { b.target = b.target.to_lowercase() } b }).collect();
    let id = match binding_for(&bindings, &directory, &node, &project_key.to_lowercase()) {
        Some(b) => b.identity_id.clone(),
        None => load_default_id(db, &email).map_err(|_| unavailable())?,
    };
    if id.is_empty() {
        return Err(unavailable());
    }
    let row = load_identity(db, &email, &id).map_err(|_| unavailable())?.ok_or("GitHub identity missing")?;
    let mut codec = SecretsCodec::load_pinned().ok();
    let token = deliver_git_identity(home, &mut codec, &row)?.gh_token;
    if token.is_empty() || token.contains(['\r', '\n', '\0']) {
        return Err("git identity has no GitHub token".into());
    }
    Ok(token)
}

pub(in crate::gateway) fn move_github_token(
    db: &mut Handle,
    home: &Path,
    account: &gateway::lifecycle::LocalAccount,
    peer: &str,
    id: &str,
    origin: &str,
    trace: Arc<Mutex<Event>>,
) -> Result<Zeroizing<String>, String> {
    let empty = || Zeroizing::new(String::new());
    let Ok(url) = url::Url::parse(origin) else {
        return Ok(empty());
    };
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Ok(empty());
    }
    let remote = git_remote_key(origin);
    let (_, owner_repo) = remote.split_once('/').ok_or("invalid GitHub move origin")?;
    let (owner, _) = owner_repo
        .split_once('/')
        .ok_or("invalid GitHub move origin")?;
    let mut directory = String::new();
    let mut override_id = None;
    bound_rows(db, DB_PREPARE, b"SELECT CASE WHEN worktree_of<>'' THEN worktree_of ELSE directory END, git_identity FROM sessions
        WHERE id=? AND node_id=? AND json_valid(started_by) AND json_extract(started_by,'$.incarnation')=? AND json_extract(started_by,'$.user')=?",
        &[&text_param(id), &text_param(peer), &text_param(&account.incarnation), &text_param(&account.email)], 2, |row| {
            directory = db_string(row)?;
            if row.first() != Some(&5) {
                override_id = Some(db_string(row)?);
            }
            Ok(())
        })?;
    let unavailable = |_| "load account Git identity".to_owned();
    let bindings = load_bindings(db, &account.email).map_err(unavailable)?;
    let chosen = override_id.as_deref().or_else(|| {
        binding_for(&bindings, &directory, peer, &remote)
            .map(|binding| binding.identity_id.as_str())
    });
    let mut codec = SecretsCodec::load_pinned().ok();
    let valid = |token: &str| !token.is_empty() && !token.contains(['\r', '\n', '\0']);
    if chosen.is_none() {
        let mut candidates = Vec::new();
        for row in load_identities(db, &account.email).map_err(unavailable)? {
            let identity = deliver_git_identity(home, &mut codec, &row)?;
            if valid(&identity.gh_token) {
                if identity.gh_login.eq_ignore_ascii_case(owner) {
                    return Ok(identity.gh_token);
                }
                candidates.push((row.id, identity.gh_login, identity.gh_token));
            }
        }
        if !candidates.is_empty() {
            if let Some(token) = gateway::sessions::github::organization_token(trace, owner, candidates) {
                return Ok(token);
            }
        }
    }
    let id = match chosen {
        Some(id) => id.to_owned(),
        None => load_default_id(db, &account.email).map_err(unavailable)?,
    };
    if id.is_empty() {
        return Ok(empty());
    }
    let Some(row) = load_identity(db, &account.email, &id).map_err(unavailable)? else {
        return Ok(empty());
    };
    let material = deliver_git_identity(home, &mut codec, &row)?;
    Ok(if valid(&material.gh_token) {
        material.gh_token
    } else {
        empty()
    })
}

fn git_identity_folder(path: &str) -> String {
    let mut clean = PathBuf::new();
    for component in Path::new(path).components() {
        if component == std::path::Component::ParentDir && clean.is_absolute() {
            clean.pop();
        } else {
            clean.push(component.as_os_str());
        }
    }
    fs::canonicalize(&clean).unwrap_or(clean).to_string_lossy().into_owned()
}

pub(crate) fn resolve_git_identity_for_path(
    db: &mut Handle,
    account: &str,
    path: &str,
) -> Result<ResolvedGitIdentity, Failure> {
    GitSelection::read(db, account)?.resolve(path)
}

struct GitSelection {
    node: String,
    bindings: Vec<GitIdentityBinding>,
    default: Result<String, Failure>,
}

impl GitSelection {
    fn read(db: &mut Handle, account: &str) -> Result<Self, Failure> {
        Ok(Self {
            node: super::node_id(db)?,
            bindings: load_bindings(db, account)?,
            default: load_default_id(db, account),
        })
    }

    fn resolve(self, path: &str) -> Result<ResolvedGitIdentity, Failure> {
        let clean_path = git_identity_folder(path);
        let origin = Command::new("git")
            .args([
                "-C",
                &clean_path,
                "config",
                "--local",
                "--get",
                "remote.origin.url",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        let remote = git_remote_key(&origin);
        if let Some(b) = binding_for(&self.bindings, &clean_path, &self.node, &remote) {
            return Ok(ResolvedGitIdentity {
                identity: b.identity_id.clone(),
                via: if b.identity_id.is_empty() {
                    "machine".into()
                } else {
                    b.scope.clone()
                },
                target: b.target.clone(),
                remote,
                ..Default::default()
            });
        }
        let default_id = self.default?;
        if !default_id.is_empty() {
            return Ok(ResolvedGitIdentity {
                identity: default_id,
                via: "default".into(),
                remote,
                ..Default::default()
            });
        }
        Ok(ResolvedGitIdentity {
            via: "machine".into(),
            remote,
            ..Default::default()
        })
    }
}

/// Build Git identity environment variables for a session owned by account.
/// Writes SSH private key to AGENTPACK_HOME/git-identities/<id>.key (0600) and
/// masks the GitHub token. Never returns secrets for another account.
pub(crate) fn session_git_env(
    db: &mut Handle,
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    session_id: &str,
    account: &str,
) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let mut dir = String::new();
    let mut override_id = String::new();
    let mut session_user = String::new();
    let mut found = false;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT directory, coalesce(git_identity,''), coalesce(nullif(json_extract(started_by,'$.user'),''), owner_email, '') FROM sessions WHERE id=?",
        &[&text_param(session_id)],
        3,
        |row| {
            dir = db_string(row)?;
            override_id = db_string(row)?;
            session_user = db_string(row)?;
            found = true;
            Ok(())
        },
    )?;
    if !found || (!session_user.is_empty() && session_user != account) {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    let identity_id = if !override_id.is_empty() {
        override_id
    } else {
        resolve_git_identity_for_path(db, account, &dir)
            .map(|r| r.identity)
            .unwrap_or_default()
    };
    if identity_id.is_empty() {
        return Ok((BTreeMap::new(), Vec::new()));
    }
    let Some(row) = load_identity(db, account, &identity_id).map_err(|_| "load identity failed")?
    else {
        return Ok((BTreeMap::new(), Vec::new()));
    };
    let delivery = deliver_git_identity(home, codec, &row)?;
    let mut env = BTreeMap::new();
    let mut masked = Vec::new();
    env.insert("GIT_AUTHOR_NAME".into(), row.name.clone());
    env.insert("GIT_COMMITTER_NAME".into(), row.name.clone());
    env.insert("GIT_AUTHOR_EMAIL".into(), row.email.clone());
    env.insert("GIT_COMMITTER_EMAIL".into(), row.email.clone());
    if !delivery.ssh_private.is_empty() {
        let key_dir = home.join("git-identities");
        let key_path = key_dir.join(format!("{}.key", row.id));
        atomic_write_private(&key_path, delivery.ssh_private.as_bytes())?;
        env.insert(
            "GIT_SSH_COMMAND".into(),
            format!(
                "ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new",
                key_path.display()
            ),
        );
    }
    if !delivery.gh_token.is_empty() {
        env.insert("GH_TOKEN".into(), delivery.gh_token.to_string());
        env.insert("GITHUB_TOKEN".into(), delivery.gh_token.to_string());
        masked.push("GH_TOKEN".into());
        masked.push("GITHUB_TOKEN".into());
    }
    Ok((env, masked))
}

pub(in crate::gateway) fn serve_list_git_identities(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let rows = load_identities(g.db, &account)?;
    let bindings = load_bindings(g.db, &account)?;
    let default_id = load_default_id(g.db, &account)?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    for b in &bindings {
        if !b.identity_id.is_empty() {
            *counts.entry(b.identity_id.clone()).or_insert(0) += 1;
        }
    }
    let identities: Vec<GitIdentityInfo> = rows
        .iter()
        .map(|r| public_git_identity(r, *counts.get(&r.id).unwrap_or(&0)))
        .collect();
    let mut body = serde_json::Map::new();
    if !default_id.is_empty() {
        body.insert("default".into(), json!(default_id));
    }
    body.insert("identities".into(), json!(identities));
    body.insert("bindings".into(), json!(bindings));
    Ok(gateway::json_response(format!("{}\n", Value::Object(body))))
}

pub(in crate::gateway) fn serve_create_git_identity(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        #[serde(default)]
        label: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        email: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        private_key: String,
        #[serde(default)]
        github_login: String,
        #[serde(default)]
        upload: bool,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    let name = input.name.trim().to_owned();
    let email = input.email.trim().to_owned();
    let label = if input.label.trim().is_empty() {
        name.clone()
    } else {
        input.label.trim().to_owned()
    };
    if !valid_git_identity_text(&name)
        || !valid_git_identity_text(&label)
        || !valid_git_identity_email(&email)
    {
        return Err((
            400,
            "a name and valid email are required; labels, names and emails must fit on one line",
        ));
    }
    let mut secret = GitIdentitySecret {
        generation: 1,
        ..Default::default()
    };
    match input.key.as_str() {
        "create" => {
            let (priv_key, pub_key) = generate_ssh_key().map_err(|e| {
                g.logs.hook.fail_msg(&e);
                gateway::UNAVAILABLE
            })?;
            secret.ssh_private = priv_key.to_string();
            secret.ssh_public = pub_key;
        }
        "paste" => {
            let (priv_key, pub_key) = parse_ssh_private_key(&input.private_key)
                .map_err(|_| (400, "invalid SSH private key"))?;
            secret.ssh_private = priv_key.to_string();
            secret.ssh_public = pub_key;
        }
        "" | "none" => {}
        _ => return Err((400, "key must be create, paste or none")),
    }
    if !input.github_login.is_empty() {
        let completed =
            completed_github_login(&g.credentials.github_logins, &account, &input.github_login)
                .ok_or((410, "GitHub sign-in is unavailable"))?;
        secret.gh_token = completed.token.to_string();
        if let Some(p) = completed.profile {
            secret.gh_login = p.login;
            secret.gh_verified_emails = p.verified_emails;
            secret.gh_noreply = p.noreply;
            secret.gh_scopes = p.scopes;
        }
    }
    if input.upload && !secret.ssh_public.is_empty() && !secret.gh_token.is_empty() {
        let mut codec = g.credentials.codec().ok();
        upload_github_ssh_key(&secret.gh_token, &label, &secret.ssh_public, &mut codec).map_err(
            |e| {
                g.logs.hook.fail_msg(&e);
                (502, "failed to upload SSH key to GitHub")
            },
        )?;
        secret.key_on_github = true;
    }
    let node = super::node_id(g.db)?;
    let id = format!("giti-{}", random_hex(16).map_err(|_| gateway::UNAVAILABLE)?);
    let created_at = crate::state::now_ms().map_err(|_| gateway::UNAVAILABLE)?;
    let sealed = vault_authority_staged(g.db).unwrap_or(false);
    let mut codec = g.credentials.codec().ok();
    let secret_raw = encode_git_secret(
        g.archive.home,
        &mut codec,
        &account,
        &id,
        None,
        &secret,
        sealed,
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
                b"INSERT INTO git_identities(id, account, label, name, email, created_node, created_at, secret) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                &text_param(&id),
                &text_param(&account),
                &text_param(&label),
                &text_param(&name),
                &text_param(&email),
                &text_param(&node),
                &integer(created_at),
                &text_param(&secret_raw),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    let row = GitIdentityRow {
        id,
        account,
        label,
        name,
        email,
        created_node: node,
        created_at,
        secret_raw,
    };
    let info = public_git_identity(&row, 0);
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&info).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_update_git_identity(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Patch {
        label: Option<String>,
        name: Option<String>,
        email: Option<String>,
    }
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    let patch: Patch = super::read_json(request)?;
    let Some(mut row) = load_identity(g.db, &account, &id)? else {
        return Err((404, "git identity unavailable"));
    };
    if let Some(l) = patch.label {
        let l = l.trim().to_owned();
        if !valid_git_identity_text(&l) {
            return Err((400, "invalid git identity label"));
        }
        row.label = l;
    }
    if let Some(n) = patch.name {
        let n = n.trim().to_owned();
        if !valid_git_identity_text(&n) {
            return Err((400, "invalid git identity name"));
        }
        row.name = n;
    }
    if let Some(e) = patch.email {
        let e = e.trim().to_owned();
        if !valid_git_identity_email(&e) {
            return Err((400, "invalid git identity email"));
        }
        row.email = e;
    }
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE git_identities SET label=?, name=?, email=? WHERE account=? AND id=?",
                &text_param(&row.label),
                &text_param(&row.name),
                &text_param(&row.email),
                &text_param(&account),
                &text_param(&id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_delete_git_identity(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    if load_identity(g.db, &account, &id)?.is_none() {
        return Err((404, "git identity unavailable"));
    }
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM git_identity_bindings WHERE account=? AND identity_id=?",
                &text_param(&account),
                &text_param(&id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM git_identity_defaults WHERE account=? AND identity_id=?",
                &text_param(&account),
                &text_param(&id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM git_identities WHERE account=? AND id=?",
                &text_param(&account),
                &text_param(&id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    let _ = fs::remove_file(
        g.archive
            .home
            .join("git-identities")
            .join(format!("{id}.key")),
    );
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_set_git_identity_default(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        id: Option<String>,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    let id = input.id.unwrap_or_default();
    if !id.is_empty() && load_identity(g.db, &account, &id)?.is_none() {
        return Err((404, "git identity unavailable"));
    }
    gateway::transaction(g.db, true, |db| {
        if id.is_empty() {
            execute(
                db,
                DB_EXEC,
                &[
                    b"DELETE FROM git_identity_defaults WHERE account=?",
                    &text_param(&account),
                ],
            )
        } else {
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO git_identity_defaults(account, identity_id) VALUES (?, ?) ON CONFLICT(account) DO UPDATE SET identity_id=excluded.identity_id",
                    &text_param(&account),
                    &text_param(&id),
                ],
            )
        }
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

fn mutate_git_secret(
    g: &mut Gateway,
    account: &str,
    id: &str,
    edit: impl FnOnce(&mut GitIdentitySecret) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let Some(row) = load_identity(g.db, account, id)? else {
        return Err((404, "git identity unavailable"));
    };
    let was_sealed = is_sealed_cell(&row.secret_raw);
    let mut codec = g.credentials.codec().ok();
    let mut secret = open_git_secret(g.archive.home, &mut codec, account, id, &row.secret_raw)
        .map_err(|e| {
            g.logs.hook.fail_msg(&e);
            gateway::UNAVAILABLE
        })?;
    edit(&mut secret)?;
    secret.generation += 1;
    let seal = was_sealed || vault_authority_staged(g.db).unwrap_or(false);
    let encoded = encode_git_secret(
        g.archive.home,
        &mut codec,
        account,
        id,
        Some(&row.secret_raw),
        &secret,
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
                b"UPDATE git_identities SET secret=? WHERE account=? AND id=?",
                &text_param(&encoded),
                &text_param(account),
                &text_param(id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })
}

pub(in crate::gateway) fn serve_replace_git_identity_key(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Default, Deserialize)]
    struct Input {
        #[serde(default)]
        upload: bool,
    }
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request).unwrap_or_default();
    let (priv_key, pub_key) = generate_ssh_key().map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    mutate_git_secret(g, &account, &id, |sec| {
        sec.ssh_private = priv_key.to_string();
        sec.ssh_public = pub_key.clone();
        sec.key_on_github = false;
        Ok(())
    })?;
    if input.upload {
        let _ = upload_identity_key_to_github(g, &account, &id);
    }
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_git_identity_resolve(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    let account = match require_git_owner(g.db, call) {
        Ok(account) => account,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let path = call.arg("path").unwrap_or_default().to_owned();
    if !Path::new(&path).is_absolute() {
        return call.finish(request, Err((400, "absolute path required")));
    }
    resolve_off_handler(g, request, call, &account, path);
}

pub(in crate::gateway) fn serve_session_git_identity(
    g: &mut Gateway,
    request: Request,
    call: &Call,
) {
    let params = require_git_owner(g.db, call).and_then(|account| Ok((account, call.param("id")?)));
    let (account, session_id) = match params {
        Ok(params) => params,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let mut session = None;
    if bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT directory, coalesce(git_identity,'') FROM sessions WHERE id=?",
        &[&text_param(&session_id)],
        2,
        |row| {
            session = Some((db_string(row)?, db_string(row)?));
            Ok(())
        },
    ).is_err() {
        return call.finish(request, Err(gateway::UNAVAILABLE));
    }
    match session {
        None => call.finish(request, Ok(gateway::json_response("{\"via\":\"machine\"}\n".into()))),
        Some((dir, identity)) if identity.is_empty() => resolve_off_handler(g, request, call, &account, dir),
        Some((_, identity)) => call.finish(request, identity_reply(ResolvedGitIdentity {
            identity,
            via: "session".into(),
            ..Default::default()
        })),
    }
}

fn resolve_off_handler(g: &mut Gateway, request: Request, call: &Call, account: &str, path: String) {
    let selection = match GitSelection::read(g.db, account) {
        Ok(selection) => selection,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    call.background(g, request, move |_, _| identity_reply(selection.resolve(&path)?));
}

fn identity_reply(resolved: ResolvedGitIdentity) -> Result<Reply, Failure> {
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&resolved).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_set_git_identity_binding(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        path: String,
        scope: String,
        identity: Option<String>,
        #[serde(default)]
        #[allow(dead_code)]
        replace: bool,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    if !Path::new(&input.path).is_absolute() {
        return Err((400, "absolute path required"));
    }
    let identity_id = input.identity.unwrap_or_default();
    if !identity_id.is_empty() && load_identity(g.db, &account, &identity_id)?.is_none() {
        return Err((404, "git identity unavailable"));
    }
    let node = super::node_id(g.db)?;
    let clean = git_identity_folder(&input.path);
    let (scope, target, node_id) = match input.scope.as_str() {
        "folder" => ("folder", clean, node),
        "repo" | "owner" => {
            let origin = Command::new("git")
                .args([
                    "-C",
                    &clean,
                    "config",
                    "--local",
                    "--get",
                    "remote.origin.url",
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default();
            let remote = git_remote_key(&origin);
            if remote.is_empty() {
                return Err((400, "folder has no supported git remote"));
            }
            if input.scope == "repo" {
                ("repo", remote, String::new())
            } else {
                let (owner_t, _) = remote.rsplit_once('/').ok_or((400, "invalid remote"))?;
                ("owner", owner_t.to_owned(), String::new())
            }
        }
        _ => return Err((400, "scope must be folder, repo, or owner")),
    };
    upsert_binding(g.db, &account, scope, &target, &node_id, &identity_id)?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_delete_git_identity_bindings(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        path: String,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    let node = super::node_id(g.db)?;
    let clean = git_identity_folder(&input.path);
    gateway::transaction(g.db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"DELETE FROM git_identity_bindings WHERE account=? AND scope='folder' AND target=? AND node_id=?",
                &text_param(&account),
                &text_param(&clean),
                &text_param(&node),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_change_git_identity_target_binding(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        scope: String,
        target: String,
        identity: Option<String>,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    let node = super::node_id(g.db)?;
    let (scope, target, node_id) = match input.scope.as_str() {
        "folder" => {
            if !Path::new(&input.target).is_absolute() {
                return Err((400, "folder target must be an absolute path"));
            }
            let clean = git_identity_folder(&input.target);
            ("folder", clean, node)
        }
        "repo" | "owner" => {
            let spec = if input.scope == "owner" {
                format!("{}/*", input.target.trim_end_matches("/*"))
            } else {
                input.target.clone()
            };
            let Some((s, t)) = parse_git_identity_remote_binding(&spec) else {
                return Err((400, "invalid git binding target"));
            };
            (s, t, String::new())
        }
        _ => return Err((400, "scope must be folder, repo, or owner")),
    };
    if request.method() == &tiny_http::Method::Delete {
        gateway::transaction(g.db, true, |db| {
            execute(
                db,
                DB_EXEC,
                &[
                    b"DELETE FROM git_identity_bindings WHERE account=? AND scope=? AND target=? AND node_id=?",
                    &text_param(&account),
                    &text_param(scope),
                    &text_param(&target),
                    &text_param(&node_id),
                ],
            )
            .map_err(|_| gateway::UNAVAILABLE)
        })?;
    } else {
        let identity_id = input.identity.unwrap_or_default();
        if !identity_id.is_empty() && load_identity(g.db, &account, &identity_id)?.is_none() {
            return Err((404, "git identity unavailable"));
        }
        upsert_binding(g.db, &account, scope, &target, &node_id, &identity_id)?;
    }
    Ok(gateway::json_response("{}\n".into()))
}

fn upsert_binding(
    db: &mut Handle,
    account: &str,
    scope: &str,
    target: &str,
    node_id: &str,
    identity_id: &str,
) -> Result<(), Failure> {
    gateway::transaction(db, true, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO git_identity_bindings(account, scope, target, node_id, identity_id) VALUES (?, ?, ?, ?, ?) ON CONFLICT(account, scope, target, node_id) DO UPDATE SET identity_id=excluded.identity_id",
                &text_param(account),
                &text_param(scope),
                &text_param(target),
                &text_param(node_id),
                &text_param(identity_id),
            ],
        )
        .map_err(|_| gateway::UNAVAILABLE)
    })
}

pub(in crate::gateway) fn serve_start_github_login(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Default, Deserialize)]
    struct Input {
        #[serde(default)]
        #[allow(dead_code)]
        method: String,
        #[serde(default)]
        scopes: Vec<String>,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request).unwrap_or_default();
    let scopes = if input.scopes.is_empty() {
        vec!["read:user".into(), "user:email".into(), "repo".into()]
    } else {
        input.scopes
    };
    let client_id = std::env::var("AGENTPACK_GITHUB_CLIENT_ID")
        .unwrap_or_else(|_| "178c6fc778ccc68e1d6a".into());
    let base_url =
        std::env::var("AGENTPACK_GITHUB_URL").unwrap_or_else(|_| "https://github.com".into());
    let api_url = std::env::var("AGENTPACK_GITHUB_API_URL")
        .unwrap_or_else(|_| "https://api.github.com".into());
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", &client_id)
        .append_pair("scope", &scopes.join(" "))
        .finish();
    let mut resp = agent
        .post(&format!("{}/login/device/code", base_url.trim_end_matches('/')))
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form.as_bytes())
        .map_err(|e| {
            g.logs.hook.fail_msg(&e.to_string());
            (502, "GitHub device sign-in request failed")
        })?;
    let body = resp.body_mut().read_to_vec().map_err(|_| gateway::UNAVAILABLE)?;
    let parsed: Value =
        serde_json::from_slice(&body).map_err(|_| (502, "invalid GitHub response"))?;
    let device_code = parsed
        .get("device_code")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let user_code = parsed
        .get("user_code")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let verify_uri = parsed
        .get("verification_uri")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let expires_in = parsed.get("expires_in").and_then(Value::as_u64).unwrap_or(900);
    let interval = parsed
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .max(1);
    if device_code.is_empty() || user_code.is_empty() || verify_uri.is_empty() {
        return Err((502, "GitHub device sign-in returned no code"));
    }
    let step_id = format!("gh-{}", random_base32_text().map_err(|_| gateway::UNAVAILABLE)?);
    let expires_at =
        DateTime::<Utc>::from(SystemTime::now() + Duration::from_secs(expires_in)).to_rfc3339();
    let step = GitHubLoginStep {
        id: step_id.clone(),
        url: verify_uri,
        code: user_code,
        state: "waiting".into(),
        error: String::new(),
        expires_at: Some(expires_at),
    };
    {
        let mut map = g.credentials.github_logins.steps.lock().unwrap();
        map.insert(
            step_id.clone(),
            GitHubLoginState {
                account,
                step: step.clone(),
                token: Zeroizing::new(String::new()),
                profile: None,
                cancelled: false,
            },
        );
    }
    let steps = Arc::clone(&g.credentials.github_logins.steps);
    let logs = g.logs.hook.logs();
    let id_for_thread = step_id.clone();
    std::thread::spawn(move || {
        poll_github_device_login(
            steps,
            id_for_thread,
            base_url,
            api_url,
            client_id,
            device_code,
            scopes,
            Duration::from_secs(interval),
            Duration::from_secs(expires_in),
            logs,
        );
    });
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&step).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

#[allow(clippy::too_many_arguments)]
fn poll_github_device_login(
    steps: Arc<Mutex<BTreeMap<String, GitHubLoginState>>>,
    step_id: String,
    base_url: String,
    api_url: String,
    client_id: String,
    device_code: String,
    scopes: Vec<String>,
    mut interval: Duration,
    lifetime: Duration,
    logs: Arc<Runtime>,
) {
    let deadline = std::time::Instant::now() + lifetime;
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let token_ep = format!(
        "{}/login/oauth/access_token",
        base_url.trim_end_matches('/')
    );
    let mut final_err: Option<String> = None;
    let mut final_tok: Option<Zeroizing<String>> = None;
    let mut final_profile: Option<GitHubProfile> = None;

    while std::time::Instant::now() < deadline {
        std::thread::sleep(interval);
        if steps
            .lock()
            .unwrap()
            .get(&step_id)
            .is_none_or(|s| s.cancelled)
        {
            final_err = Some("GitHub sign-in was cancelled".into());
            break;
        }
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &client_id)
            .append_pair("device_code", &device_code)
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:device_code")
            .finish();
        let Ok(mut resp) = agent
            .post(&token_ep)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .send(form.as_bytes())
        else {
            continue;
        };
        let Ok(body) = resp.body_mut().read_to_vec() else {
            continue;
        };
        let Ok(v) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if let Some(tok) = v
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let tok_z = Zeroizing::new(tok.to_owned());
            let mut codec = SecretsCodec::load_pinned().ok();
            match fetch_github_profile(&api_url, &tok_z, &scopes, &mut codec) {
                Ok(prof) => {
                    final_tok = Some(tok_z);
                    final_profile = Some(prof);
                }
                Err(e) => final_err = Some(e),
            }
            break;
        }
        match v.get("error").and_then(Value::as_str).unwrap_or_default() {
            "authorization_pending" => {}
            "slow_down" => interval += Duration::from_secs(5),
            "expired_token" => {
                final_err = Some("GitHub sign-in expired".into());
                break;
            }
            "access_denied" => {
                final_err = Some("GitHub sign-in was denied".into());
                break;
            }
            other if !other.is_empty() => {
                final_err = Some(format!("GitHub sign-in failed: {other}"));
                break;
            }
            _ => {}
        }
    }
    if final_tok.is_none() && final_err.is_none() {
        final_err = Some("GitHub sign-in timed out".into());
    }
    let mut map = steps.lock().unwrap();
    if let Some(entry) = map.get_mut(&step_id) {
        if let (Some(tok), Some(prof)) = (final_tok, final_profile) {
            entry.token = tok;
            entry.profile = Some(prof);
            entry.step.state = "done".into();
        } else {
            entry.step.state = "failed".into();
            entry.step.error = final_err.unwrap_or_else(|| "GitHub sign-in failed".into());
            let mut ev = Event::new(&logs.node, "gateway", "gateway", "github_login", "");
            ev.fail(&entry.step.error);
            logs.record(ev);
        }
    }
}

fn fetch_github_profile(
    api_url: &str,
    token: &str,
    scopes: &[String],
    codec: &mut Option<SecretsCodec>,
) -> Result<GitHubProfile, String> {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let auth = format!("Bearer {token}");
    let mut resp = agent
        .get(&format!("{}/user", api_url.trim_end_matches('/')))
        .header("Authorization", &auth)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "agentpack")
        .call()
        .map_err(|e| redact_gh_err(&e.to_string(), token, codec))?;
    if resp.status().as_u16() != 200 {
        return Err(format!("GitHub /user returned {}", resp.status().as_u16()));
    }
    let body = resp.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let user: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let login = user
        .get("login")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let id = user.get("id").and_then(Value::as_i64).unwrap_or(0);
    let name = user
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let noreply = if id > 0 && !login.is_empty() {
        format!("{id}+{login}@users.noreply.github.com")
    } else {
        String::new()
    };
    let mut verified_emails = Vec::new();
    if let Ok(mut eres) = agent
        .get(&format!("{}/user/emails", api_url.trim_end_matches('/')))
        .header("Authorization", &auth)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "agentpack")
        .call()
    {
        if eres.status().as_u16() == 200 {
            if let Ok(ebody) = eres.body_mut().read_to_vec() {
                if let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&ebody) {
                    for item in arr {
                        if item.get("verified").and_then(Value::as_bool) == Some(true) {
                            if let Some(em) = item.get("email").and_then(Value::as_str) {
                                verified_emails.push(em.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(GitHubProfile {
        login,
        name,
        verified_emails,
        noreply,
        scopes: scopes.to_vec(),
    })
}

fn redact_gh_err(msg: &str, token: &str, codec: &mut Option<SecretsCodec>) -> String {
    if let Some(c) = codec.as_mut() {
        if let Ok(redacted) = c.redact_github(msg, token) {
            return redacted;
        }
    }
    msg.replace(token, "[redacted]")
}

fn upload_github_ssh_key(
    token: &str,
    title: &str,
    public_key: &str,
    codec: &mut Option<SecretsCodec>,
) -> Result<(), String> {
    let api_url = std::env::var("AGENTPACK_GITHUB_API_URL")
        .unwrap_or_else(|_| "https://api.github.com".into());
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let auth = format!("Bearer {token}");
    let body =
        serde_json::to_vec(&json!({"title": format!("agentpack: {title}"), "key": public_key}))
            .map_err(|e| e.to_string())?;
    let resp = agent
        .post(&format!("{}/user/keys", api_url.trim_end_matches('/')))
        .header("Authorization", &auth)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "agentpack")
        .header("Content-Type", "application/json")
        .send(&body)
        .map_err(|e| redact_gh_err(&e.to_string(), token, codec))?;
    let code = resp.status().as_u16();
    if code == 201 || code == 200 || code == 422 {
        return Ok(());
    }
    Err(format!("GitHub SSH key upload answered {code}"))
}

fn completed_github_login(
    logins: &GitHubLogins,
    account: &str,
    step_id: &str,
) -> Option<GitHubLoginState> {
    let map = logins.steps.lock().unwrap();
    map.get(step_id)
        .filter(|s| s.account == account && s.step.state == "done" && !s.token.is_empty())
        .cloned()
}

pub(in crate::gateway) fn serve_get_github_login(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let step_id = call.param("step")?;
    let map = g.credentials.github_logins.steps.lock().unwrap();
    let Some(entry) = map.get(&step_id).filter(|s| s.account == account) else {
        return Err((410, "GitHub sign-in not found"));
    };
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&entry.step).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_delete_github_login(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let step_id = call.param("step")?;
    let mut map = g.credentials.github_logins.steps.lock().unwrap();
    if let Some(entry) = map.get_mut(&step_id).filter(|s| s.account == account) {
        entry.cancelled = true;
    }
    map.remove(&step_id);
    Ok(tiny_http::Response::from_data(Vec::new()).with_status_code(204))
}

pub(in crate::gateway) fn serve_get_github_profile(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let step_id = call.param("step")?;
    let Some(entry) = completed_github_login(&g.credentials.github_logins, &account, &step_id)
    else {
        return Err((410, "GitHub sign-in is unavailable"));
    };
    let Some(profile) = entry.profile else {
        return Err((410, "GitHub sign-in is unavailable"));
    };
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&profile).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_attach_github_login(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        github_login: String,
    }
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request)?;
    let Some(completed) =
        completed_github_login(&g.credentials.github_logins, &account, &input.github_login)
    else {
        return Err((410, "GitHub sign-in is unavailable"));
    };
    mutate_git_secret(g, &account, &id, |sec| {
        sec.gh_token = completed.token.to_string();
        if let Some(p) = &completed.profile {
            sec.gh_login = p.login.clone();
            sec.gh_verified_emails = p.verified_emails.clone();
            sec.gh_noreply = p.noreply.clone();
            sec.gh_scopes = p.scopes.clone();
        }
        Ok(())
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_disconnect_github_identity(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    mutate_git_secret(g, &account, &id, |sec| {
        sec.gh_token.clear();
        sec.gh_login.clear();
        sec.gh_verified_emails.clear();
        sec.gh_noreply.clear();
        sec.gh_scopes.clear();
        sec.key_on_github = false;
        Ok(())
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(in crate::gateway) fn serve_set_github_ssh_aliases(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct Input {
        aliases: Vec<String>,
    }
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    let input: Input = super::read_json(request)?;
    let alias_re = Regex::new(r"^[a-z0-9][a-z0-9._-]{0,252}$").unwrap();
    let mut cleaned = BTreeSet::new();
    for raw in input.aliases {
        let a = raw.trim().to_ascii_lowercase();
        if a.is_empty() {
            continue;
        }
        if !alias_re.is_match(&a) || a == "github.com" {
            return Err((400, "invalid GitHub SSH host alias"));
        }
        cleaned.insert(a);
    }
    let aliases: Vec<String> = cleaned.into_iter().collect();
    mutate_git_secret(g, &account, &id, |sec| {
        sec.gh_ssh_aliases = aliases;
        Ok(())
    })?;
    Ok(gateway::json_response("{}\n".into()))
}

fn upload_identity_key_to_github(g: &mut Gateway, account: &str, id: &str) -> Result<(), Failure> {
    let Some(row) = load_identity(g.db, account, id)? else {
        return Err((404, "git identity unavailable"));
    };
    let mut codec = g.credentials.codec().ok();
    let delivery = deliver_git_identity(g.archive.home, &mut codec, &row).map_err(|e| {
        g.logs.hook.fail_msg(&e);
        gateway::UNAVAILABLE
    })?;
    if delivery.ssh_public.is_empty() || delivery.gh_token.is_empty() {
        return Err((
            400,
            "identity requires both an SSH key and a GitHub connection",
        ));
    }
    upload_github_ssh_key(
        &delivery.gh_token,
        &row.label,
        &delivery.ssh_public,
        &mut codec,
    )
    .map_err(|e| {
        g.logs.hook.fail_msg(&e);
        (502, "failed to upload SSH key to GitHub")
    })?;
    mutate_git_secret(g, account, id, |sec| {
        sec.key_on_github = true;
        Ok(())
    })
}

pub(in crate::gateway) fn serve_upload_git_identity_keys(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let account = require_git_owner(g.db, call)?;
    let id = call.param("id")?;
    upload_identity_key_to_github(g, &account, &id)?;
    Ok(gateway::json_response("{}\n".into()))
}

pub(crate) fn scan_machine_ssh_keys(home: &Path) -> Vec<ScannedSshKey> {
    let ssh_dir = home.join(".ssh");
    let Ok(entries) = fs::read_dir(&ssh_dir) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        let Some(stem) = name_str.strip_suffix(".pub") else {
            continue;
        };
        if stem.is_empty() || stem == "." || stem == ".." || stem.contains(['/', '\\', '\0']) {
            continue;
        }
        let priv_path = ssh_dir.join(stem);
        let pub_path = ssh_dir.join(name_str);
        let mut info = ScannedSshKey {
            path: priv_path.to_string_lossy().into_owned(),
            fingerprint: String::new(),
            state: "unreadable".into(),
            on_github: None,
        };
        let Ok(pub_meta) = fs::symlink_metadata(&pub_path) else {
            keys.push(info);
            continue;
        };
        if !pub_meta.is_file() || pub_meta.len() > GIT_IDENTITY_KEY_LIMIT as u64 {
            keys.push(info);
            continue;
        }
        let Ok(pub_text) = fs::read_to_string(&pub_path) else {
            keys.push(info);
            continue;
        };
        info.fingerprint = ssh_key_fingerprint(&pub_text);
        if info.fingerprint.is_empty() {
            keys.push(info);
            continue;
        }
        let Ok(priv_meta) = fs::symlink_metadata(&priv_path) else {
            keys.push(info);
            continue;
        };
        if !priv_meta.is_file() || priv_meta.len() > GIT_IDENTITY_KEY_LIMIT as u64 {
            keys.push(info);
            continue;
        }
        if let Ok(priv_text) = fs::read_to_string(&priv_path) {
            match parse_ssh_private_key(&priv_text) {
                Ok((_, derived_pub)) if ssh_key_fingerprint(&derived_pub) == info.fingerprint => {
                    info.state = "importable".into();
                }
                Err(e) if e.contains("passphrase") => {
                    info.state = "passphrase".into();
                }
                _ => {}
            }
        }
        keys.push(info);
    }
    keys.sort_by(|a, b| a.path.cmp(&b.path));
    keys
}

pub(in crate::gateway) fn serve_scan_git_identities(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let _account = require_git_owner(g.db, call)?;
    let home = user_home_dir().ok_or(gateway::UNAVAILABLE)?;
    let git_cfg = |key: &str| -> String {
        Command::new("git")
            .args(["config", "--global", "--get", key])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let scanned = ScannedGitIdentity {
        name: git_cfg("user.name"),
        email: git_cfg("user.email"),
        github: String::new(),
        keys: scan_machine_ssh_keys(&home),
    };
    Ok(gateway::json_response(format!(
        "{}\n",
        serde_json::to_string(&scanned).map_err(|_| gateway::UNAVAILABLE)?
    )))
}

pub(in crate::gateway) fn serve_git_identity_scan_key(
    g: &mut Gateway,
    _request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let _account = require_git_owner(g.db, call)?;
    let path = call.arg("path").unwrap_or_default();
    let home = user_home_dir().ok_or(gateway::UNAVAILABLE)?;
    let ssh_dir = home.join(".ssh");
    let target = Path::new(path);
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if !target.is_absolute()
        || path.contains('\0')
        || name.is_empty()
        || target != ssh_dir.join(name)
    {
        return Err((400, "choose a key from the machine's SSH scan"));
    }
    let keys = scan_machine_ssh_keys(&home);
    if !keys
        .iter()
        .any(|k| k.path == path && k.state == "importable")
    {
        return Err((400, "the selected SSH key is not importable"));
    }
    let bytes = fs::read(target).map_err(|_| (400, "SSH key is no longer available"))?;
    let mut res = tiny_http::Response::from_data(bytes);
    res = gateway::add(res, "Content-Type", "application/octet-stream");
    res = gateway::add(res, "Cache-Control", "no-store");
    Ok(res)
}

pub(in crate::gateway) fn serve_import_git_identities(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    struct ImportKey {
        #[allow(dead_code)]
        node: String,
        path: String,
    }
    #[derive(Deserialize)]
    struct ImportItem {
        name: String,
        email: String,
        #[serde(default)]
        #[allow(dead_code)]
        github: String,
        key: Option<ImportKey>,
    }
    #[derive(Deserialize)]
    struct Input {
        #[serde(default)]
        default: String,
        items: Vec<ImportItem>,
    }
    let account = require_git_owner(g.db, call)?;
    let input: Input = super::read_json(request)?;
    let node = super::node_id(g.db)?;
    let sealed = vault_authority_staged(g.db).unwrap_or(false);
    let mut codec = g.credentials.codec().ok();
    let mut created = Vec::new();
    let mut default_id = String::new();
    for item in input.items {
        let name = item.name.trim().to_owned();
        let email = item.email.trim().to_owned();
        if !valid_git_identity_text(&name) || !valid_git_identity_email(&email) {
            return Err((400, "invalid git identity in import"));
        }
        let mut secret = GitIdentitySecret {
            generation: 1,
            ..Default::default()
        };
        if let Some(k) = &item.key {
            let home = user_home_dir().ok_or(gateway::UNAVAILABLE)?;
            let ssh_dir = home.join(".ssh");
            let p = Path::new(&k.path);
            if p.parent() == Some(ssh_dir.as_path()) {
                if let Ok(raw) = fs::read_to_string(p) {
                    if let Ok((priv_k, pub_k)) = parse_ssh_private_key(&raw) {
                        secret.ssh_private = priv_k.to_string();
                        secret.ssh_public = pub_k;
                    }
                }
            }
        }
        let id = format!("giti-{}", random_hex(16).map_err(|_| gateway::UNAVAILABLE)?);
        let created_at = crate::state::now_ms().map_err(|_| gateway::UNAVAILABLE)?;
        let secret_raw = encode_git_secret(
            g.archive.home,
            &mut codec,
            &account,
            &id,
            None,
            &secret,
            sealed,
        )
        .map_err(|_| gateway::UNAVAILABLE)?;
        gateway::transaction(g.db, true, |db| {
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO git_identities(id, account, label, name, email, created_node, created_at, secret) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    &text_param(&id),
                    &text_param(&account),
                    &text_param(&name),
                    &text_param(&name),
                    &text_param(&email),
                    &text_param(&node),
                    &integer(created_at),
                    &text_param(&secret_raw),
                ],
            )
            .map_err(|_| gateway::UNAVAILABLE)
        })?;
        if !input.default.is_empty() && input.default == email {
            default_id = id.clone();
        }
        let row = GitIdentityRow {
            id,
            account: account.clone(),
            label: name.clone(),
            name,
            email,
            created_node: node.clone(),
            created_at,
            secret_raw,
        };
        created.push(public_git_identity(&row, 0));
    }
    if !default_id.is_empty() {
        let _ = gateway::transaction(g.db, true, |db| {
            execute(
                db,
                DB_EXEC,
                &[
                    b"INSERT INTO git_identity_defaults(account, identity_id) VALUES (?, ?) ON CONFLICT(account) DO UPDATE SET identity_id=excluded.identity_id",
                    &text_param(&account),
                    &text_param(&default_id),
                ],
            )
            .map_err(|_| gateway::UNAVAILABLE)
        });
    }
    Ok(gateway::json_response(format!(
        "{}\n",
        json!({"identities": created})
    )))
}

#[cfg(test)]
mod crew_binding_tests {
    use super::*;

    #[test]
    fn crew_binding_prefers_the_longest_folder_then_repo_then_owner() {
        let b = |scope: &str, target: &str, node: &str, id: &str| GitIdentityBinding {
            account: "a".into(), scope: scope.into(), target: target.into(), node_id: node.into(), identity_id: id.into(),
        };
        let bindings = [b("owner", "github.com/acme", "", "owner"), b("repo", "github.com/Acme/App", "", "repo"),
            b("folder", "/src", "n1", "wide"), b("folder", "/src/app", "n1", "narrow"), b("folder", "/src/app/deeper", "n2", "other-node")];
        let id = |dir: &str, node: &str, remote: &str| binding_for(&bindings, dir, node, remote).map(|b| b.identity_id.as_str());
        assert_eq!(id("/src/app/deeper", "n1", "github.com/acme/app"), Some("narrow"));
        assert_eq!(id("/srcx", "n1", "github.com/acme/app"), Some("repo"));
        assert_eq!(id("", "n1", "github.com/ACME/other"), Some("owner"));
        assert_eq!(id("", "n1", "gitlab.com/acme/app"), None);
    }
}

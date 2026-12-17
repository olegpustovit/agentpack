use super::*;
use crate::gateway::credentials::{
    git_identities::{
        deliver_git_identity, valid_git_identity_email, valid_git_identity_text, GitIdentityRow,
    },
    harnesses::atomic_write_private,
    mcp::{
        mcp_seal_record, McpCredentialState, McpOAuthClient, McpSealedCell, MCP_STATUS_CONNECTED,
    },
    secrets::{load_mesh_secret_key, GitIdentityDelivery, SecretsCodec, VAULT_SEAL_FORMAT},
};
use base64::Engine;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const UNAVAILABLE: Failure = (500, "Cannot resolve app Vault bindings");
const NO_RUN: Failure = (404, "App run unavailable");
type Env = BTreeMap<String, Zeroizing<String>>;

pub(super) fn bindings(
    db: &mut Handle,
    project: &AppProject,
    account: &str,
) -> Result<BTreeMap<String, String>, Failure> {
    let mut bindings = BTreeMap::new();
    bound_rows(db, DB_PREPARE, b"SELECT name,credential_id FROM project_app_secret_bindings WHERE project_key=? AND account_id=?", &[&text_param(&project.key), &text_param(account)], 2, |row| {
        bindings.insert(db_string(row)?, db_string(row)?);
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    Ok(bindings)
}

fn decode_env(
    home: &Path,
    codec: &mut Option<SecretsCodec>,
    account: &str,
    id: &str,
    client: &str,
    state: &str,
) -> Result<(String, Env), Failure> {
    let stored: BTreeMap<String, &serde_json::value::RawValue> =
        serde_json::from_str(state).map_err(|_| UNAVAILABLE)?;
    if stored.contains_key("seal_format") {
        let cell: McpSealedCell = serde_json::from_str(state).map_err(|_| UNAVAILABLE)?;
        if !client.is_empty()
            || cell.envelope.seal_format != VAULT_SEAL_FORMAT
            || cell.envelope.seal_revision == 0
        {
            return Err(UNAVAILABLE);
        }
        let key = load_mesh_secret_key(home).map_err(|_| UNAVAILABLE)?;
        let record = mcp_seal_record(account, id, cell.envelope.seal_revision);
        let delivery = codec
            .as_mut()
            .ok_or(UNAVAILABLE)?
            .static_mcp_delivery(
                &record,
                &key,
                &cell.envelope.sealed_payload,
                cell.generation,
            )
            .map_err(|_| UNAVAILABLE)?
            .ok_or(UNAVAILABLE)?;
        return Ok((delivery.status, delivery.env));
    }
    if !client.is_empty() {
        serde_json::from_str::<McpOAuthClient>(client).map_err(|_| UNAVAILABLE)?;
    }
    let state: McpCredentialState = serde_json::from_str(state).map_err(|_| UNAVAILABLE)?;
    Ok((
        state.status,
        state
            .env
            .into_iter()
            .map(|(name, value)| (name, Zeroizing::new(value)))
            .collect(),
    ))
}

pub(super) fn value(
    g: &mut Gateway,
    account: &str,
    id: &str,
    name: &str,
) -> Option<Zeroizing<String>> {
    let mut rows = Vec::new();
    bound_rows(g.db, DB_PREPARE,
        b"SELECT id,client,state FROM mcp_credentials WHERE account=?1 AND kind='env' AND (?2='' OR id=?2)",
        &[&text_param(account), &text_param(id)], 3, |row| {
            rows.push((db_string(row)?, Zeroizing::new(db_string(row)?), Zeroizing::new(db_string(row)?)));
            Ok(())
        }).ok()?;
    let mut codec = g.credentials.codec().ok();
    let mut result = None;
    for (row_id, client, state) in rows {
        let (status, mut env) = decode_env(
            g.archive.home,
            &mut codec,
            account,
            &row_id,
            &client,
            &state,
        )
        .ok()?;
        if !id.is_empty() || status == MCP_STATUS_CONNECTED {
            if let Some(value) = env.remove(name) {
                if result.replace(value).is_some() {
                    return None;
                }
            }
        }
    }
    result
}

pub(super) fn bind(
    g: &mut Gateway,
    project: &AppProject,
    actor: &lifecycle::LocalAccount,
    name: &str,
    raw: Option<Value>,
) -> Result<Reply, Failure> {
    let config = project.config(g.db)?.1;
    let declare = (400, "Declare this Vault variable first");
    let credential: Option<String> =
        serde_json::from_value(raw.ok_or(declare)?).map_err(|_| declare)?;
    if !config.env.get(name).is_some_and(|entry| entry.secret) {
        return Err(declare);
    }
    let key = text_param(&project.key);
    let account = text_param(&actor.incarnation);
    let name_param = text_param(name);
    if let Some(id) = &credential {
        if value(g, &actor.email, id, name).is_none() {
            return Err((404, "Vault connection does not contain this variable"));
        }
        exec(g.db, &[b"INSERT INTO project_app_secret_bindings(project_key,account_id,name,credential_id) VALUES (?,?,?,?) ON CONFLICT(project_key,account_id,name) DO UPDATE SET credential_id=excluded.credential_id WHERE credential_id<>excluded.credential_id", &key, &account, &name_param, &text_param(id)])
    } else {
        exec(g.db, &[b"DELETE FROM project_app_secret_bindings WHERE project_key=? AND account_id=? AND name=?", &key, &account, &name_param])
    }.map_err(|_| (500, "Cannot save app binding"))?;
    super::super::json(
        json!({"name":name,"secret":true,"optional":false,"bound":credential.is_some()}),
    )
}

pub(super) fn git(
    g: &mut Gateway,
    account: &str,
    id: &str,
) -> Result<Option<(GitIdentityRow, GitIdentityDelivery)>, Failure> {
    if id.is_empty() {
        return Ok(None);
    }
    let mut row = None;
    bound_rows(g.db, DB_PREPARE, b"SELECT id,account,label,name,email,created_node,created_at,secret FROM git_identities WHERE account=? AND id=?", &[&text_param(account), &text_param(id)], 8, |r| {
        row = Some(GitIdentityRow { id: db_string(r)?, account: db_string(r)?, label: db_string(r)?, name: db_string(r)?, email: db_string(r)?, created_node: db_string(r)?, created_at: take_integer(r)?, secret_raw: db_string(r)? });
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    let row = row.ok_or(CREDENTIAL_NEEDED)?;
    let stored: BTreeMap<String, &serde_json::value::RawValue> =
        serde_json::from_str(&row.secret_raw).map_err(|_| UNAVAILABLE)?;
    if let Some(format) = stored.get("seal_format") {
        let revision = stored
            .get("seal_revision")
            .and_then(|raw| raw.get().parse::<u64>().ok());
        if format.get().parse::<i64>().ok() != Some(VAULT_SEAL_FORMAT)
            || revision.unwrap_or_default() == 0
        {
            return Err(UNAVAILABLE);
        }
    }
    let mut codec = g.credentials.codec().ok();
    let material =
        deliver_git_identity(g.archive.home, &mut codec, &row).map_err(|_| UNAVAILABLE)?;
    if material.gh_token.is_empty() || material.gh_token.contains(['\r', '\n', '\0']) {
        return Err(CREDENTIAL_NEEDED);
    }
    Ok(Some((row, material)))
}

fn git_env(
    home: &Path,
    row: &GitIdentityRow,
    material: &GitIdentityDelivery,
    env: &mut Env,
) -> Result<(), Failure> {
    const KEY_ERROR: Failure = (500, "Cannot prepare the app Git identity");
    if !valid_git_identity_text(&row.name) || !valid_git_identity_email(&row.email) {
        return Err(KEY_ERROR);
    }
    if !material.ssh_private.is_empty() {
        if row.id.contains(['/', '\\', '\0', ':'])
            || Path::new(&row.id)
                .file_name()
                .is_none_or(|name| name != row.id.as_str())
        {
            return Err(KEY_ERROR);
        }
        let digest = Sha256::digest(material.ssh_private.as_bytes());
        let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let mut path = home.to_owned();
        for part in ["git-identities", &row.id, &digest] {
            path.push(part);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                    Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => {
                        return Err(KEY_ERROR)
                    }
                    _ => {}
                }
                crate::state::bootstrap::ensure_private_home(&path).map_err(|_| KEY_ERROR)?;
            }
            #[cfg(windows)]
            crate::platform::private_directory(&path).map_err(|_| KEY_ERROR)?;
        }
        let key = path.join("id_ed25519");
        atomic_write_private(&key, material.ssh_private.as_bytes()).map_err(|_| KEY_ERROR)?;
        atomic_write_private(
            &key.with_extension("pub"),
            format!("{}\n", material.ssh_public).as_bytes(),
        )
        .map_err(|_| KEY_ERROR)?;
        let key_arg = key.to_string_lossy().replace('\'', "'\\''");
        env.insert(
            "GIT_SSH_COMMAND".into(),
            Zeroizing::new(format!(
                "ssh -i '{key_arg}' -o IdentitiesOnly=yes -o IdentityAgent=none"
            )),
        );
    }
    let credential = Zeroizing::new(format!("x-access-token:{}", material.gh_token.as_str()));
    let authorization =
        Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(credential.as_bytes()));
    for (key, value) in [
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "credential.helper"),
        ("GIT_CONFIG_VALUE_0", ""),
        ("GIT_CONFIG_KEY_1", "http.https://github.com/.extraHeader"),
        ("GITHUB_TOKEN", material.gh_token.as_str()),
        ("GH_TOKEN", material.gh_token.as_str()),
    ] {
        env.insert(key.into(), Zeroizing::new(value.into()));
    }
    env.insert(
        "GIT_CONFIG_VALUE_1".into(),
        Zeroizing::new(format!("Authorization: Basic {}", authorization.as_str())),
    );
    Ok(())
}

pub(super) fn values(
    g: &mut Gateway,
    project: &AppProject,
    config: &apps_config::Config,
    account: &str,
    incarnation: &str,
    has_git: bool,
) -> Result<(Env, Vec<String>), Failure> {
    let bindings = bindings(g.db, project, incarnation)?;
    let mut env = Env::new();
    let mut missing = Vec::new();
    for (name, entry) in &config.env {
        if !entry.secret || has_git && matches!(name.as_str(), "GH_TOKEN" | "GITHUB_TOKEN") {
            continue;
        }
        let id = bindings.get(name).map(String::as_str).unwrap_or_default();
        if let Some(value) = value(g, account, id, name) {
            env.insert(name.clone(), value);
        } else if !entry.optional {
            missing.push(name.clone());
        }
    }
    Ok((env, missing))
}

pub(in crate::gateway) fn environment(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    match deliver(g, request, call) {
        Ok(reply) => Ok(reply),
        Err((status, message)) => failure(g, status, message),
    }
}

fn deliver(g: &mut Gateway, request: &Request, call: &Call) -> Result<Reply, Failure> {
    let run = call.param("run")?;
    if call.arg("node").is_some() {
        return Err(NO_RUN);
    }
    let endpoint = worker::Endpoint::load(g.archive.home, &run).ok_or(NO_RUN)?;
    let token = unique_header(request, "Idempotency-Key")
        .map_err(|_| NO_RUN)?
        .ok_or(NO_RUN)?;
    if !bool::from(token.as_bytes().ct_eq(endpoint.secret.as_bytes())) {
        return Err(NO_RUN);
    }
    let sql = format!("{INSTANCE} WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND run_id=? AND state IN ('preparing','starting')");
    let a: Instance =
        serde_json::from_str(&scalar(g.db, sql.as_bytes(), &[&text_param(&run)])?.ok_or(NO_RUN)?)
            .map_err(|_| NO_RUN)?;
    let account = scalar(
        g.db,
        b"SELECT email FROM users WHERE incarnation=? AND role='owner' AND disabled=0",
        &[&text_param(&a.account_id)],
    )?
    .ok_or((404, "App run owner unavailable"))?;
    let changed = (409, "App project changed");
    let project =
        AppProject::resolve(&a.directory.to_string_lossy(), &a.node_id).map_err(|_| changed)?;
    if project.key != a.project_key {
        return Err(changed);
    }
    let config = project.config(g.db).map_err(|_| changed)?.1;
    let git_id = config
        .apps
        .get(&a.name)
        .map(|spec| spec.git_identity.as_str())
        .unwrap_or_default();
    if git_id != call.arg("git_identity").unwrap_or_default() {
        return Err((409, "App Git identity changed. Start the app again"));
    }
    let identity = git(g, &account, git_id)?;
    let (mut env, missing) = values(
        g,
        &project,
        &config,
        &account,
        &a.account_id,
        identity.is_some(),
    )?;
    if !missing.is_empty() {
        return Err((409, "App Vault environment unavailable"));
    }
    if let Some((row, material)) = identity {
        git_env(g.archive.home, &row, &material, &mut env)?;
    }
    let out: BTreeMap<&str, &str> = env
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    Ok(super::super::json(out)?
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap()))
}

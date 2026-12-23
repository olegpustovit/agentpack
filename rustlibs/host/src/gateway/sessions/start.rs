// POST /api/sessions: claim a chat start, record its row and first message, then launch its worker
// in the background (gateway.start_session).
use super::*;
use crate::state::obs;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use worker::conversation::{blobs, prompt as prompts};

// 28 MiB holds MaxBlobBytes of images as base64, plus the rest of the request.
const BODY: u64 = 28 << 20;
const MAX_IMAGES: usize = 32;
const MAX_BLOB_BYTES: usize = 20 << 20;
const START_CLAIMED: Failure = (409, "session ID already claimed");
const UNKNOWN_FOLDER: Failure = (400, "choose a recent folder from this node");
const STARTUP: Duration = Duration::from_secs(100);

#[derive(Deserialize, Default, serde::Serialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Input {
    #[serde(skip_serializing_if = "String::is_empty")]
    model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<serde_json::Map<String, Value>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    id: String,
    directory: String,
    harness: String,
    mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    transport: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent_session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    resume: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    parent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    place: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    first_message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_identity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    github: Option<github_start::Repository>,
    #[serde(skip_serializing_if = "String::is_empty")]
    worktree: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    worktree_name: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    carry: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    packages: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    mcp_servers: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    first_images: Vec<FirstImage>,
}

#[derive(Deserialize, Default, serde::Serialize)]
#[serde(deny_unknown_fields, default)]
struct FirstImage {
    name: String,
    width: i64,
    height: i64,
    #[serde(with = "base64_bytes")]
    data: Vec<u8>,
}

mod base64_bytes {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use serde::{Deserialize, Deserializer, Serializer};
    pub(super) fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }
    pub(super) fn deserialize<'d, D: Deserializer<'d>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = Option::<String>::deserialize(d)?.unwrap_or_default();
        STANDARD.decode(text).map_err(serde::de::Error::custom)
    }
}

// network.ChatStartOptions.Valid and ValidConfigSelections
fn valid_options(input: &Input) -> bool {
    let config = input.config.as_ref().is_none_or(|c| {
        c.len() <= 32
            && c.iter().all(|(k, v)| {
                !k.is_empty() && k.len() <= 128 && k != "$start" && v.to_string().len() <= 4096
            })
    });
    valid_choice(&input.model) && valid_choice(&input.effort) && config
}

pub(in crate::gateway) fn valid_choice(value: &str) -> bool {
    value.len() <= 512 && value.trim() == value && !value.chars().any(char::is_control)
}

// checkFirstImages
fn check_images(input: &Input) -> Result<(), Failure> {
    if input.first_images.is_empty() {
        return Ok(());
    }
    if input.transport != "acp" || input.id.is_empty() {
        return Err((400, "attachments need a chat with a request ID"));
    }
    if input.first_images.len() > MAX_IMAGES {
        return Err((400, "too many attachments"));
    }
    let mut total = 0;
    for image in &input.first_images {
        total += image.data.len();
        if total > MAX_BLOB_BYTES {
            return Err((400, "attachments are over 20 MiB"));
        }
        if image.width < 0 || image.height < 0 || image.data.is_empty() {
            return Err((400, "invalid attachment"));
        }
    }
    Ok(())
}

// clientSessionToken: session- and 32 lowercase hex digits.
fn client_token(id: &str) -> Option<&str> {
    id.strip_prefix("session-").filter(|t| {
        t.len() == 32
            && t.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

// session.Actor, in its JSON field order.
#[derive(serde::Serialize)]
struct Actor {
    kind: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    account: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    incarnation: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    user: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    node: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    stable_node_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent: String,
}

// Persist the verified account and starter, including the peer identity held by the mesh.
fn actor_json(db: &mut Handle, call: &Call) -> Result<(Value, lifecycle::LocalAccount), Failure> {
    let account = account(db, call)?;
    let host = || {
        hostname::get()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if let Some(mcp) = &call.actor {
        if mcp.chat.is_empty() {
            let actor = serde_json::json!({"kind":mcp.kind,"incarnation":account.incarnation,"user":account.email,"node":host()});
            return Ok((actor, account));
        }
        let source =
            saved_sessions::lookup(db, &mcp.chat, false, "")?.ok_or((404, "session not found"))?;
        let mut actor =
            serde_json::to_value(source.started_by().ok_or(LOGIN)?).map_err(|_| UNAVAILABLE)?;
        actor["agent"] = source.harness.into();
        return Ok((actor, account));
    }
    if let Some(peer) = &call.peer {
        let actor = Actor {
            kind: "peer".into(),
            account: !account.email.is_empty(),
            incarnation: account.incarnation.clone(),
            user: account.email.clone(),
            node: peer.name.clone(),
            stable_node_id: peer.node.clone(),
            agent: peer.agent.clone(),
        };
        return Ok((
            serde_json::to_value(actor).map_err(|_| UNAVAILABLE)?,
            account,
        ));
    }
    let actor = Actor {
        kind: if call.caller == Caller::Cli {
            "local"
        } else {
            "browser"
        }
        .into(),
        account: !matches!(call.caller, Caller::Browser),
        incarnation: account.incarnation.clone(),
        user: account.email.clone(),
        node: host(),
        stable_node_id: String::new(),
        agent: String::new(),
    };
    Ok((
        serde_json::to_value(&actor).map_err(|_| UNAVAILABLE)?,
        account,
    ))
}

// Value objects sort their keys; write session.Actor's own order.
fn ordered_actor(actor: &Value) -> Actor {
    let field = |k: &str| actor[k].as_str().unwrap_or_default().to_owned();
    Actor {
        kind: field("kind"),
        account: actor["account"] == true,
        incarnation: field("incarnation"),
        user: field("user"),
        node: field("node"),
        stable_node_id: field("stable_node_id"),
        agent: field("agent"),
    }
}

pub(in crate::gateway) fn start(g: &mut Gateway, mut request: Request, call: &Call) {
    let input = (|| {
        let mut input = read_input_limit::<Option<Input>>(&mut request, BODY)?.unwrap_or_default();
        input.name = normalize_name(&input.name)?;
        if !input.model.is_empty() || !input.effort.is_empty() || input.config.is_some() {
            if input.transport != "acp" || !valid_options(&input) {
                return Err((400, "agent options must be valid ACP choices for a chat"));
            }
        }
        check_images(&input)?;
        Ok(input)
    })();
    let mut input = match input {
        Ok(input) => input,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    if let Some(trace) = call.arg("retry_start").filter(|trace| !trace.is_empty()) {
        return retry_start(g, request, call, &input.id, trace);
    }
    if input.transport == "shell" {
        return shell::start(g, request, call, input);
    }
    if input.transport == "terminal" || (input.transport.is_empty() && input.id.is_empty()) {
        return terminal::start(g, request, call, input);
    }
    let result = (|| {
        if input.transport != "acp" {
            return Err((400, "invalid chat ID"));
        }
        if input.id.is_empty() {
            input.id = format!("session-{}", random_hex(16)?);
        }
        claim_chat(g, call, input, None)
    })();
    match result {
        Ok(None) => {}
        Ok(Some((reply, launch))) => {
            launch.spawn(g);
            call.finish(request, Ok(json_response(reply)));
        }
        Err(failure) => finish_start_error(request, call, failure),
    }
}

fn retry_start(g: &mut Gateway, request: Request, call: &Call, id: &str, trace: &str) {
    let result = (|| {
        client_token(id).ok_or((400, "invalid chat ID"))?;
        let row = saved_sessions::lookup(g.db, id, false, "")?.ok_or(START_CLAIMED)?;
        let viewer = account(g.db, call)?;
        if row.node_id != mesh::node_id(g.db)?
            || row.transport != "acp"
            || row.archived_at.is_some()
            || row.closed_at.is_some()
            || !row.writable_by_account(
                &viewer.email,
                &viewer.incarnation,
                call.caller == Caller::Cli,
            )
        {
            return Err(START_CLAIMED);
        }
        if row.ended_at.is_none() {
            return Ok((public(row)?, Launch::none()));
        }
        let mut stored = None;
        bound_rows(g.db, DB_PREPARE, b"SELECT s.ended_at,r.fingerprint FROM sessions s JOIN session_start_requests r ON r.session_id=s.id WHERE s.id=? AND s.directory='' AND s.ended_at>0", &[&text_param(id)], 2, |cells| {
            stored = Some((take_integer(cells)?, blob(cells)?));
            Ok(())
        }).map_err(|_| UNAVAILABLE)?;
        let (ended, claim) = stored.ok_or(START_CLAIMED)?;
        let plan: Input = serde_json::from_slice(
            claim
                .get(32..)
                .filter(|bytes| !bytes.is_empty())
                .ok_or(START_CLAIMED)?,
        )
        .map_err(|_| UNAVAILABLE)?;
        if plan.worktree.is_empty() && plan.github.is_none() {
            return Err(START_CLAIMED);
        }
        let directory = paths::clean(&plan.directory);
        let workspace = match workspace_start::select(g, call, &directory, &plan, "") {
            Ok(plan) => plan.ok_or(START_CLAIMED)?,
            Err((_, reason)) => workspace_start::Preparation::Failed(reason),
        };
        let mut retried = false;
        bound_rows(g.db, DB_PREPARE, b"UPDATE sessions SET conversation_state='starting',ended_at=0,last_used=?
            WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND ended_at=? AND directory='' AND archived_at=0 AND closed_at=0
            AND (SELECT json_extract(body,'$.payload.trace_id') FROM conversation_events WHERE session_id=? AND kind='notice'
            AND json_extract(body,'$.payload.code')='start_preparation_failed' ORDER BY seq DESC LIMIT 1)=? RETURNING 1", &[
                &integer(now_nanos()), &text_param(id), &integer(ended), &text_param(id), &text_param(trace)
            ], 1, |cells| {
                retried = take_integer(cells)? == 1;
                Ok(())
            }).map_err(|_| UNAVAILABLE)?;
        if !retried {
            return Err(START_CLAIMED);
        }
        let row = saved_sessions::lookup(g.db, id, false, "")?.ok_or(UNAVAILABLE)?;
        let mut launch = Launch::new(id, g.archive.home, None);
        launch.workspace = Some(workspace);
        Ok((public(row)?, launch))
    })();
    match result {
        Ok((reply, launch)) => {
            launch.spawn(g);
            call.finish(request, Ok(json_response(reply)));
        }
        Err(failure) => finish_start_error(request, call, failure),
    }
}

fn finish_start_error(request: Request, call: &Call, failure: Failure) {
    call.finish(request, Ok(start_error(failure)));
}

fn start_error((status, message): Failure) -> Reply {
    if status == 422 {
        let field = if (status, message) == workspace_start::GITHUB_PREPARATION {
            "github"
        } else {
            "worktree"
        };
        let body = saved_sessions::escape_json(
            &serde_json::json!({"error": message, "field": field}).to_string(),
        );
        return json_response(body + "\n").with_status_code(422);
    }
    error(status, message)
}

#[path = "github_start.rs"]
mod github_start;
#[path = "shell.rs"]
mod shell;
#[path = "terminal.rs"]
mod terminal;
#[path = "workspace_start.rs"]
mod workspace_start;

pub(in crate::gateway) fn random_hex(bytes: usize) -> Result<String, Failure> {
    let mut buf = vec![0; bytes];
    getrandom::fill(&mut buf).map_err(|_| UNAVAILABLE)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

fn claim_exists(db: &mut Handle, id: &str, fingerprint: &[u8]) -> Result<bool, Failure> {
    let mut existing = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT fingerprint FROM session_start_requests WHERE session_id=?",
        &[&text_param(id)],
        1,
        |row| {
            existing = Some(blob(row)?);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let Some(existing) = existing else {
        return Ok(false);
    };
    if existing.len() < 32 || existing[..32] != *fingerprint {
        return Err(START_CLAIMED);
    }
    Ok(true)
}

fn insert_claim(
    db: &mut Handle,
    id: &str,
    fingerprint: &[u8],
    plan: &[u8],
) -> Result<bool, Failure> {
    let id = text_param(id);
    let fingerprint = [&[4][..], fingerprint, plan].concat();
    let mut inserted = false;
    bound_rows(db, DB_PREPARE, b"INSERT INTO session_start_requests (session_id, fingerprint) SELECT ?, ? WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE id=?) ON CONFLICT(session_id) DO NOTHING RETURNING session_id", &[&id, &fingerprint, &id], 1, |row| {
        db_string(row)?;
        inserted = true;
        Ok(())
    }).map_err(|_| UNAVAILABLE)?;
    Ok(inserted)
}

fn read_claim(db: &mut Handle, id: &str, fingerprint: &[u8]) -> Result<Option<String>, Failure> {
    if !claim_exists(db, id, fingerprint)? {
        return Ok(None);
    }
    let row = saved_sessions::lookup(db, id, false, "")?.ok_or((404, "session not found"))?;
    // A replay answers the stored row, as session.StoredSession reads it.
    saved_sessions::render(&row).map(Some)
}

// A text or blob cell's bytes.
pub(super) fn blob(row: &mut &[u8]) -> Result<Vec<u8>, String> {
    let [kind] = crate::state::take::<1>(row)?;
    let length = u32::from_le_bytes(crate::state::take(row)?) as usize;
    let (value, rest) = row.split_at_checked(length).ok_or("invalid blob")?;
    *row = rest;
    if !matches!(kind, 3 | 4) {
        return Err("invalid blob".into());
    }
    Ok(value.to_vec())
}

fn public(mut row: SessionRow) -> Result<String, Failure> {
    row.reachable = true;
    saved_sessions::render(&row)
}

// A fork starts a new chat from another chat's native session (serveForkSession).
pub(super) struct Fork {
    pub id: String,
    pub directory: String,
    pub harness: String,
    pub mode: String,
    pub parent_id: String,
    pub name: String,
    pub tools: bool,
    pub session: String,
    pub definition_root: String,
    pub keep_native_subagents: bool,
    pub code_mode: bool,
    pub replace_shell: bool,
    pub account_private: bool,
}

pub(super) fn claim_fork(
    g: &mut Gateway,
    call: &Call,
    fork: Fork,
) -> Result<(String, Option<Launch>), Failure> {
    let input = Input {
        id: fork.id.clone(),
        directory: fork.directory.clone(),
        harness: fork.harness.clone(),
        mode: fork.mode.clone(),
        transport: "acp".into(),
        parent_id: fork.parent_id.clone(),
        name: fork.name.clone(),
        tools: Some(fork.tools),
        ..Input::default()
    };
    let (reply, launch) = claim_chat(g, call, input, Some(&fork))?.ok_or(UNAVAILABLE)?;
    Ok((reply, launch.worker.then_some(launch)))
}

fn validate_git_identity(
    db: &mut Handle,
    account: &lifecycle::LocalAccount,
    identity: Option<&str>,
) -> Result<(), Failure> {
    if let Some(identity) = identity.filter(|s| !s.is_empty()) {
        if account.email.is_empty() {
            return Err((
                400,
                "an enabled account is required to select a git identity",
            ));
        }
        let known = integer_query(
            db,
            b"SELECT 1 FROM git_identities WHERE id=? AND account=?",
            &[&text_param(identity), &text_param(&account.email)],
        )
        .map_err(|_| UNAVAILABLE)?;
        if known != Some(1) {
            return Err((400, "git identity unavailable for this account"));
        }
    }
    Ok(())
}

struct Workspace {
    folder_id: String,
    worktree_of: String,
    definition_root: String,
}

fn workspace(
    g: &mut Gateway,
    call: &Call,
    directory: &str,
    mut definition_root: String,
) -> Result<Workspace, Failure> {
    let roots = worktrees::trusted_workspaces(g.db, g.archive.home);
    let mut worktree_of = String::new();
    let in_worktree = roots
        .iter()
        .find(|f| worktrees::git::inside_worktrees(f, directory))
        .and_then(|folder| worktrees::git::worktree_main(folder, directory).ok());
    match in_worktree {
        Some(worktrees::git::LinkedWorktree { main, .. })
            if startable_directory(g, call, &main) =>
        {
            if definition_root.is_empty() {
                definition_root = worktrees::definition_root_for(g.db, &main);
            }
            worktree_of = main;
        }
        _ if startable_directory(g, call, directory) => {}
        _ => return Err(UNKNOWN_FOLDER),
    }
    let folder_id = presence::folder_id(Path::new(directory)).map_err(|_| UNKNOWN_FOLDER)?;
    Ok(Workspace {
        folder_id,
        worktree_of,
        definition_root,
    })
}

fn claim_chat(
    g: &mut Gateway,
    call: &Call,
    input: Input,
    fork: Option<&Fork>,
) -> Result<Option<(String, Launch)>, Failure> {
    let token = client_token(&input.id)
        .ok_or((400, "invalid chat ID"))?
        .to_owned();
    let (actor, account) = actor_json(g.db, call)?;
    let origin = call
        .actor
        .as_ref()
        .filter(|_| input.parent_id.is_empty())
        .map_or("", |a| a.chat.as_str());
    let fork_session = fork.map(|f| f.session.clone()).unwrap_or_default();
    let fingerprint: [u8; 32] = Sha256::digest(
        serde_json::to_vec(
            &serde_json::json!({"Actor": actor, "Input": input, "Fork": fork_session}),
        )
        .map_err(|_| UNAVAILABLE)?,
    )
    .into();
    if let Some(existing) = read_claim(g.db, &input.id, &fingerprint)? {
        return Ok(Some((existing, Launch::none())));
    }
    validate_git_identity(g.db, &account, input.git_identity.as_deref())?;
    if input.github.is_none() && (!input.packages.is_empty() || !input.mcp_servers.is_empty()) {
        return Err((400, "packages are added only to a new clone"));
    }
    let directory = if input.github.is_some() {
        String::new()
    } else {
        paths::clean(&input.directory)
    };
    let agent_session = if input.agent_session_id.is_empty() {
        input.resume.clone()
    } else {
        input.agent_session_id.clone()
    };
    let defaults: Value = serde_json::from_str(&transaction(g.db, false, |db| defaults(db))?)
        .map_err(|_| UNAVAILABLE)?;
    let tools = input.tools.unwrap_or(defaults["agentpack_tools"] == true);
    let (keep_native, code_mode, replace_shell) = match fork {
        Some(f) => (f.keep_native_subagents, f.code_mode, f.replace_shell),
        None => {
            let code = tools && defaults["code_mode"] == true && supports_code_mode(&input.harness);
            (defaults["replace_subagents"] != true, code, code)
        }
    };
    let source = if fork_session.is_empty() {
        &agent_session
    } else {
        &fork_session
    };
    if input.github.is_some() && !source.is_empty() {
        return Err((400, "a resumed conversation keeps its own folder"));
    }
    authorize_resume(g.db, &actor, &input.harness, source, &directory)?;
    let home = g.archive.home.to_owned();
    let pending = workspace_start::select(g, call, &directory, &input, &agent_session)?;
    let (directory, details, project_origin, project_key) = if let Some(repo) = &input.github {
        let origin = github_start::origin(repo);
        (
            String::new(),
            Workspace {
                folder_id: String::new(),
                worktree_of: String::new(),
                definition_root: String::new(),
            },
            origin.clone(),
            origin,
        )
    } else if pending.is_some() {
        let node = mesh::node_id(g.db)?;
        let main = Path::new(&directory);
        let origin = worktrees::git::line(main, &["remote", "get-url", "origin"])
            .ok()
            .and_then(|remote| projects::checkout::origin_key(&home, &remote))
            .unwrap_or_default();
        let key = if origin.is_empty() {
            projects::checkout::key(main, &node).unwrap_or_default()
        } else {
            origin.clone()
        };
        (
            String::new(),
            Workspace {
                folder_id: String::new(),
                worktree_of: directory,
                definition_root: String::new(),
            },
            origin,
            key,
        )
    } else {
        let details = workspace(
            g,
            call,
            &directory,
            fork.map(|f| f.definition_root.clone()).unwrap_or_default(),
        )?;
        // network.ProjectKey at start, so the chat groups with the folder's earlier chats.
        let node = mesh::node_id(g.db)?;
        let main = Path::new(&directory);
        let origin = projects::checkout::origin(main).unwrap_or_default();
        let key = if origin.is_empty() {
            projects::checkout::local_key(main, &node).unwrap_or_default()
        } else {
            origin.clone()
        };
        (directory, details, origin, key)
    };
    let Workspace {
        folder_id,
        worktree_of,
        definition_root,
    } = details;
    let now = now_nanos();
    let email = account.email.to_lowercase();
    let first_text = input.first_message.trim().to_owned();
    let mut first = serde_json::json!({});
    if !first_text.is_empty() {
        first["text"] = serde_json::json!({ "text": first_text });
    }
    if !input.first_images.is_empty() {
        first["images"] = input
            .first_images
            .iter()
            .map(|image| {
                let mut item = serde_json::json!({ "blob": format!("sha256:{}", blobs::digest(&image.data)), "name": sanitize_image_name(&image.name), "kind": "" });
                if image.width > 0 {
                    item["width"] = image.width.into();
                }
                if image.height > 0 {
                    item["height"] = image.height.into();
                }
                item
            })
            .collect();
    }
    let has_first = first != serde_json::json!({});
    first["queueId"] = token.clone().into();
    // A person's own first message names the Crew agents it mentions (FirstQueuedPrompt's mentions).
    if has_first && fork.is_none() {
        conversation::prompt_metadata(g, call, None, &mut first)?;
    }
    let mut wanted = input.config.clone().unwrap_or_default();
    if !input.model.is_empty() || !input.effort.is_empty() {
        let mut options = serde_json::Map::new();
        if !input.model.is_empty() {
            options.insert("model".into(), input.model.clone().into());
        }
        if !input.effort.is_empty() {
            options.insert("effort".into(), input.effort.clone().into());
        }
        wanted.insert("$start".into(), Value::Object(options));
    }
    let id = input.id.clone();
    // The transcript owns the prompt; a fork keeps its source for retries and resumes (startPlan).
    let plan = if pending.is_some() {
        serde_json::to_vec(&Input {
            directory: input.directory.clone(),
            worktree: input.worktree.clone(),
            worktree_name: input.worktree_name.clone(),
            carry: input.carry,
            github: input.github.clone(),
            packages: input.packages.clone(),
            mcp_servers: input.mcp_servers.clone(),
            transport: input.transport.clone(),
            ..Input::default()
        })
        .map_err(|_| UNAVAILABLE)?
    } else if fork_session.is_empty() {
        Vec::new()
    } else {
        serde_json::to_vec(&serde_json::json!({"directory": input.directory, "harness": "", "mode": "", "fork": fork_session})).map_err(|_| UNAVAILABLE)?
    };
    let inserted = transaction(g.db, true, |db| {
        if !insert_claim(db, &id, &fingerprint, &plan)? {
            return Ok(false);
        }
        let mut state = saved_sessions::Terminal::default();
        state.launch_step = pending.as_ref().map_or("startup", |plan| plan.step()).into();
        let state = serde_json::to_string(&state).map_err(|_| UNAVAILABLE)?;
        exec(
            db,
            &[
                INSERT_CHAT,
                &text_param(&id),
                &integer(now),
                &text_param(&folder_id),
                &text_param(&input.name),
                &text_param(&directory),
                &text_param(&definition_root),
                &text_param(&input.harness),
                &text_param(&input.mode),
                &text_param(&agent_session),
                &text_param(&state),
                &integer(now),
                &text_param(
                    &serde_json::to_string(&ordered_actor(&actor)).map_err(|_| UNAVAILABLE)?,
                ),
                &text_param(&worktree_of),
                &text_param(&project_origin),
                &text_param(&project_key),
                &text_param(&email),
                &text_param(&input.parent_id),
                &integer(tools.into()),
                &integer(keep_native.into()),
                &integer(code_mode.into()),
                &integer(replace_shell.into()),
                &input.git_identity.as_deref().map_or(vec![5], text_param),
                &text_param(""),
                &integer(fork.is_some_and(|f| f.account_private).into()),
                &text_param(origin),
            ],
        )?;
        if !wanted.is_empty() {
            exec(
                db,
                &[
                    b"UPDATE sessions SET wanted_config=json_patch(wanted_config,?) WHERE id=?",
                    &text_param(&Value::Object(wanted.clone()).to_string()),
                    &text_param(&id),
                ],
            )?;
        }
        if has_first {
            append_starting(db, &id, &first, now)?;
        }
        Ok(true)
    })?;
    if !inserted {
        return read_claim(g.db, &id, &fingerprint)?
            .map(|v| Some((v, Launch::none())))
            .ok_or(START_CLAIMED);
    }
    let mut row = saved_sessions::lookup(g.db, &id, false, "")?.ok_or(UNAVAILABLE)?;
    if let Err(cause) = store_first_images(g, &id, &input.first_images) {
        let trace = {
            let event = g.logs.hook.current.borrow();
            let mut event = event.lock().unwrap();
            event.session_id.clone_from(&id);
            event.fail(&cause);
            event.trace_id.clone()
        };
        let message = "The attached files could not be saved. Start the chat again.";
        if let Err(error) = reaper::record_start_failure(g.db, &row, message, None, &trace) {
            g.logs.hook.fail_msg(&error);
        }
        let ended = saved_sessions::lookup(g.db, &id, false, "")?.ok_or(UNAVAILABLE)?;
        return Ok(Some((saved_sessions::render(&ended)?, Launch::none())));
    }
    // The reply is the start as Go holds it in memory: no title or event stamp from the first message.
    row.title.clear();
    row.last_event_at = None;
    let reply = public(row)?;
    // noteNamedSecrets: only a person's own message (a browser, directly or forwarded) shares them.
    let person = call.caller == Caller::Browser
        || call
            .peer
            .as_ref()
            .is_some_and(|p| p.browser && p.agent.is_empty() && !p.email.is_empty());
    if person && !input.first_message.is_empty() {
        credentials::mcp::note_named_secrets(g, &id, &account.email, &input.first_message)?;
    }
    let mut launch = Launch::new(
        &id,
        &home,
        (!fork_session.is_empty()).then_some(fork_session),
    );
    launch.workspace = pending;
    Ok(Some((reply, launch)))
}

fn store_first_images(g: &mut Gateway, id: &str, images: &[FirstImage]) -> Result<(), String> {
    if images.is_empty() {
        return Ok(());
    }
    let dir = conversation::session_dir(g.archive.home, id).map_err(|(_, message)| message)?;
    for image in images {
        let sha = blobs::store(&dir, &image.data).map_err(|error| error.to_string())?;
        if let Err((_, message)) = blobs::advertise(g.db, id, &sha, image.data.len()) {
            g.logs.hook.fail_msg(message);
        }
    }
    Ok(())
}

// session.InsertSessionSQL for a chat that starts now.
const INSERT_CHAT: &[u8] = b"INSERT INTO sessions (id,last_used,folder_id,name,directory,definition_root,harness,mode,
    transport,agent_session_id,agent_capabilities,conversation_state,state,started_at,started_by,title,worktree_of,project_origin,project_key,node_id,owner_email,parent_id,tools,keep_native_subagents,code_mode,replace_shell,closed_at,git_identity,crew_link,account_private,origin_id)
    VALUES (?,?,?,?,?,?,?,?,'acp',?,'null','starting',?,?,?,'',?,?,?,(SELECT node_id FROM local_node WHERE id=1),?,?,?,?,?,?,0,?,?,?,?)";

pub(in crate::gateway) struct CrewBuildStart<'a> {
    pub id: &'a str,
    pub project: &'a str,
    pub title: &'a str,
    pub prompt: &'a str,
}

/// A Crew-linked chat, started from its turn or from a coordinator Build reservation.
pub(in crate::gateway) fn crew_chat(
    db: &mut Handle,
    home: &Path,
    owner: (&str, &str),
    directory: &str,
    harness: &str,
    name: &str,
    link: &str,
    build: Option<CrewBuildStart<'_>>,
) -> Result<(String, Option<Launch>), Failure> {
    let (incarnation, email) = owner;
    let actor = serde_json::to_string(&Actor {
        kind: if build.is_some() { "mcp" } else { "browser" }.into(),
        account: true,
        incarnation: incarnation.into(),
        user: email.into(),
        node: hostname::get()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default(),
        stable_node_id: String::new(),
        agent: String::new(),
    })
    .map_err(|_| UNAVAILABLE)?;
    let defaults: Value = serde_json::from_str(&transaction(db, false, |db| defaults(db))?)
        .map_err(|_| UNAVAILABLE)?;
    let folder_id = presence::folder_id(Path::new(directory)).map_err(|_| UNAVAILABLE)?;
    let id = match &build {
        Some(build) => build.id.to_owned(),
        None => format!("session-{}", random_hex(16)?),
    };
    let now = now_nanos();
    let state =
        serde_json::to_string(&saved_sessions::Terminal::default()).map_err(|_| UNAVAILABLE)?;
    let empty = text_param("");
    let supports_code = supports_code_mode(harness);
    let tools = supports_code || defaults["agentpack_tools"] == true;
    let replace_shell = build.is_none()
        || supports_code && defaults["agentpack_tools"] == true && defaults["code_mode"] == true;
    let started = transaction(db, true, |db| {
        if let Some(build) = &build {
            if client_token(build.id).is_none() {
                return Err(START_CLAIMED);
            }
            // Idempotence is based on the persisted link and owner, including after a lost response.
            if saved_sessions::lookup(db, build.id, true, "")?.is_some() {
                let same = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM sessions WHERE id=? AND crew_link=?
                    AND json_extract(started_by,'$.incarnation')=? AND json_extract(started_by,'$.user')=?)",
                    &[&text_param(build.id), &text_param(link), &text_param(incarnation), &text_param(email)])
                    .map_err(|_| UNAVAILABLE)? == Some(1);
                return if same { Ok(false) } else { Err(START_CLAIMED) };
            }
        }
        exec(
            db,
            &[
                INSERT_CHAT,
                &text_param(&id),
                &integer(now),
                &text_param(&folder_id),
                &text_param(name),
                &text_param(directory),
                &empty,
                &text_param(harness),
                &empty,
                &empty,
                &text_param(&state),
                &integer(now),
                &text_param(&actor),
                &empty,
                &empty,
                &empty,
                &text_param(&email.to_lowercase()),
                &empty,
                &integer(i64::from(tools)),
                &integer((defaults["replace_subagents"] != true).into()),
                &integer(i64::from(supports_code)),
                &integer(i64::from(replace_shell)),
                &empty,
                &text_param(link),
                &integer(0),
                &empty,
            ],
        )?;
        if let Some(build) = &build {
            exec(
                db,
                &[
                    b"UPDATE sessions SET project_key=?,title=? WHERE id=?",
                    &text_param(build.project),
                    &text_param(build.title),
                    &text_param(&id),
                ],
            )?;
            let first =
                serde_json::json!({"text":{"text":build.prompt},"queueId":client_token(build.id)});
            append_starting(db, &id, &first, now)?;
        }
        Ok(true)
    })?;
    Ok((id.clone(), started.then(|| Launch::new(&id, home, None))))
}

// network.AppendStartingPrompt: a queued prompt the worker takes over when it starts.
pub(super) fn append_starting(
    db: &mut Handle,
    id: &str,
    payload: &Value,
    now: i64,
) -> Result<(), Failure> {
    let millis = now / 1_000_000;
    let mut seq = None;
    bound_rows(db, DB_PREPARE, b"UPDATE sessions SET last_seq=last_seq+1,last_event_at=?,title=CASE WHEN title='' THEN ? ELSE title END WHERE id=? AND conversation_state='starting' AND ended_at=0 AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING last_seq", &[&integer(now), &text_param(&prompts::title(payload)), &text_param(id)], 1, |row| {
        seq = Some(take_integer(row)?);
        Ok(())
    })
    .map_err(|_| UNAVAILABLE)?;
    let seq = seq.ok_or(UNAVAILABLE)?;
    let payload = agents::compact_json(&payload.to_string()).ok_or(UNAVAILABLE)?;
    let body = format!(
        "{{\"seq\":{seq},\"ts\":{millis},\"kind\":\"queued_prompt\",\"payload\":{payload}}}"
    );
    exec(
        db,
        &[
            b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)",
            &text_param(id),
            &integer(seq),
            &text_param(&body),
        ],
    )
}

// network.SanitizePromptImageName
fn sanitize_image_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    base.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn supports_code_mode(harness: &str) -> bool {
    matches!(
        harness,
        "claude" | "codex" | "opencode" | "cursor" | "agent" | "grok" | "omp" | "agy"
    )
}

// network.AuthorizeACPResume: an archived conversation never resumes; a recorded owner must match.
fn authorize_resume(
    db: &mut Handle,
    actor: &Value,
    harness: &str,
    agent_session: &str,
    directory: &str,
) -> Result<(), Failure> {
    if agent_session.is_empty() {
        return Ok(());
    }
    let folder = presence::folder_id(Path::new(directory)).map_err(|_| UNAVAILABLE)?;
    let info = serde_json::json!({"folder_id":folder,"started_by":actor,"harness":harness});
    worker::conversation::native_owner(db, &info, agent_session, false).map_err(|error| match error
        .to_string()
        .as_str()
    {
        "archived" => (409, "archived"),
        "session owner mismatch" | "unknown peer session" => {
            (403, "read-only actor cannot use this ACP conversation")
        }
        _ => (500, "could not verify ACP session owner"),
    })
}

pub(in crate::gateway) struct Launch {
    id: String,
    home: std::path::PathBuf,
    worker: bool,
    fork: Option<String>,
    workspace: Option<workspace_start::Preparation>,
}

impl Launch {
    fn none() -> Self {
        Self {
            id: String::new(),
            home: Default::default(),
            worker: false,
            fork: None,
            workspace: None,
        }
    }

    pub(super) fn new(id: &str, home: &Path, fork: Option<String>) -> Self {
        Self {
            id: id.to_owned(),
            home: home.to_owned(),
            worker: true,
            fork,
            workspace: None,
        }
    }

    // startInBackground: launch the worker; a failure ends the chat with its notice.
    pub(in crate::gateway) fn spawn(self, g: &mut Gateway) {
        let event = Arc::clone(&g.logs.hook.current.borrow());
        let event = event.lock().unwrap();
        let parent = format!("00-{}-{}-01", event.trace_id, event.span_id);
        self.spawn_traced(g.logs.hook.logs(), g.sessions.clone(), parent);
    }

    pub(in crate::gateway) fn spawn_with(
        self,
        logs: Arc<obs::runtime::Runtime>,
        sessions: Sessions,
    ) {
        self.spawn_traced(logs, sessions, String::new());
    }

    fn spawn_traced(self, logs: Arc<obs::runtime::Runtime>, sessions: Sessions, parent: String) {
        if !self.worker {
            return;
        }
        let guard = Starting::new(&sessions, &self.id);
        let spawn_failure_id = self.id.clone();
        let logs_for_thread = Arc::clone(&logs);
        let spawned = std::thread::Builder::new()
            .name("start-session".into())
            .spawn(move || {
                let logs = logs_for_thread;
                let mut event = obs::Event::new(
                    &logs.node,
                    "gateway",
                    "background",
                    "start_session",
                    &parent,
                );
                event.session_id.clone_from(&self.id);
                let result = connection().and_then(|mut db| {
                    let row = saved_sessions::lookup(&mut db, &self.id, false, "")
                        .map_err(|(_, m)| m.to_owned())?
                        .ok_or("session not found")?;
                    if guard.cancelled() {
                        return reaper::end_session(&mut db, &row.id, &Default::default());
                    }
                    let row = if let Some(plan) = self.workspace {
                        let prepared = plan.materialize(&mut db, Some(&self.id)).map_err(|failure| failure.cause);
                        if guard.cancelled() {
                            return reaper::end_session(&mut db, &row.id, &Default::default());
                        }
                        if let Err(message) =
                            prepared.and_then(|selected| selected.publish(&mut db, &self.id))
                        {
                            let notice = reaper::record_start_failure(
                                &mut db,
                                &row,
                                &message,
                                Some("start_preparation_failed"),
                                &event.trace_id,
                            );
                            return notice.and(Err(message));
                        }
                        saved_sessions::lookup(&mut db, &self.id, false, "")
                            .map_err(|(_, message)| message.to_owned())?
                            .ok_or("session not found")?
                    } else {
                        row
                    };
                    if guard.cancelled() {
                        return reaper::end_session(&mut db, &row.id, &Default::default());
                    }
                    let started = launch_step(&mut db, &row.id, "startup")
                        .and_then(|()| start_worker(&self.home, &row, self.fork.as_deref(), &guard.2));
                    if guard.finish() {
                        return if started.is_ok() {
                            stop_worker(&self.home, &row.id, None)
                        } else {
                            reaper::end_session(&mut db, &row.id, &Default::default())
                        };
                    }
                    if let Err(message) = started {
                        reaper::record_start_failure(
                            &mut db,
                            &row,
                            &message,
                            Some("start_failed"),
                            &event.trace_id,
                        )?;
                        return Err(message);
                    }
                    Ok(())
                });
                if let Err(message) = result {
                    event.fail(&message);
                }
                logs.record(event);
            });
        if let Err(error) = spawned {
            let mut event =
                obs::Event::new(&logs.node, "gateway", "background", "start_session", "");
            event.session_id.clone_from(&spawn_failure_id);
            event.fail(&error.to_string());
            if let Ok(mut db) = connection() {
                if let Ok(Some(row)) = saved_sessions::lookup(&mut db, &spawn_failure_id, false, "")
                {
                    let _ = reaper::record_start_failure(
                        &mut db,
                        &row,
                        "Could not start the session worker.",
                        Some("start_failed"),
                        &event.trace_id,
                    );
                }
            }
            logs.record(event);
        }
    }
}

// A retry can launch while the previous attempt finishes recording its failure.
struct Starting(Sessions, String, Arc<std::sync::atomic::AtomicBool>);

impl Starting {
    fn new(sessions: &Sessions, id: &str) -> Self {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        sessions
            .starting
            .lock()
            .unwrap()
            .insert(id.to_owned(), flag.clone());
        Self(sessions.clone(), id.to_owned(), flag)
    }

    fn cancelled(&self) -> bool {
        self.2.load(std::sync::atomic::Ordering::Acquire)
    }

    fn finish(&self) -> bool {
        let mut starting = self.0.starting.lock().unwrap();
        if starting
            .get(&self.1)
            .is_some_and(|flag| Arc::ptr_eq(flag, &self.2))
        {
            starting.remove(&self.1);
        }
        self.cancelled()
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        self.finish();
    }
}

// network.StartWorker for a chat: session-worker reads its launch on stdin and announces itself on stdout.
fn start_worker(
    home: &Path,
    row: &SessionRow,
    fork: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    let info = serde_json::to_value(row).map_err(|e| e.to_string())?;
    if launch_harness(home, &info, fork, Some(cancel))? != row.id {
        return Err("worker did not use its claimed session ID".into());
    }
    Ok(())
}

fn launch_harness(
    home: &Path,
    info: &Value,
    fork: Option<&str>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let field = |key: &str| info[key].as_str().unwrap_or_default();
    let mut arguments = vec!["--workspace".to_owned(), field("directory").to_owned()];
    for (flag, value) in [
        ("--definition-root", field("definition_root")),
        ("--mode", field("mode")),
    ] {
        if !value.is_empty() {
            arguments.extend([flag.to_owned(), value.to_owned()]);
        }
    }
    arguments.push(field("harness").to_owned());
    let mut environment: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    environment.push("AGENTPACK_SESSION_WORKER=1".into());
    let launch = serde_json::json!({
        "transport": field("transport"),
        // Only Claude stages at ACP session start. Fixture agents never stage.
        "stage_in_worker": field("transport") == "acp" && field("harness") == "claude"
            && std::env::var_os("AGENTPACK_TEST_ACP").is_none(),
        "fork_session_id": fork.unwrap_or_default(),
        "program": exe,
        "arguments": arguments,
        "directory": field("directory"),
        "environment": environment,
        "rows": 24,
        "columns": 80,
        "session": info,
    });
    spawn_worker(home, &exe, launch, cancel)
}

fn interactive_start_slot(g: &mut Gateway) -> Result<worker_conversation::DispatchSlot, Failure> {
    worker_conversation::DispatchSlot::take(&g.sessions.interactive_starts, 8)
        .ok_or((503, "too many sessions are starting"))
}

fn respond_after_launch(
    g: &mut Gateway,
    request: Request,
    slot: worker_conversation::DispatchSlot,
    launch: impl FnOnce(&Path) -> Result<(String, String), Failure> + Send + 'static,
) {
    let home = g.archive.home.to_owned();
    let trace = Arc::clone(&g.logs.hook.current.borrow());
    // A worker can request its account's environment from this gateway during startup.
    let spawned = std::thread::Builder::new()
        .name("start-interactive".into())
        .spawn(move || {
            let _slot = slot;
            let reply = match launch(&home) {
                Ok((id, body)) => {
                    trace.lock().unwrap().session_id = id;
                    json_response(body)
                }
                Err(failure) => {
                    trace.lock().unwrap().fail(failure.1);
                    start_error(failure)
                }
            };
            http::respond(request, reply);
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("could not start interactive worker");
    }
}

fn spawn_worker(
    home: &Path,
    exe: &Path,
    mut launch: Value,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<String, String> {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    let root = lifecycle::private_network(home).map_err(|e| e.to_string())?;
    let mut marker = cancel
        .map(|_| tempfile::NamedTempFile::new_in(&root))
        .transpose()
        .map_err(|e| e.to_string())?;
    if let Some(marker) = &marker {
        launch["startup_cancel"] = serde_json::json!(marker.path());
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("workers.log"))
        .map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("session-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log);
    crate::platform::detach(&mut cmd);
    let body = serde_json::to_vec(&launch).map_err(|e| e.to_string())?;
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().ok_or("worker stdin")?;
    let output = child.stdout.take().ok_or("worker stdout")?;
    if let Err(e) = input.write_all(&body) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.to_string());
    }
    drop(input);
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(output.take(1 << 20)).read_line(&mut line);
        let _ = send.send(line.trim_end().to_owned());
    });
    let deadline = Instant::now() + STARTUP;
    let mut notified = false;
    let announced = loop {
        if !notified && cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            drop(marker.take());
            notified = true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let interval = if cancel.is_some() && !notified {
            remaining.min(Duration::from_millis(50))
        } else {
            remaining
        };
        match receive.recv_timeout(interval) {
            Ok(announcement) => break announcement,
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("worker startup timed out".into());
            }
        }
    };
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    if let Some(message) = announced.strip_prefix("error ") {
        return Err(serde_json::from_str::<String>(message).unwrap_or_else(|_| message.to_owned()));
    }
    WorkerRecord::load(home, &announced)
        .map(|_| announced)
        .map_err(|_| "worker did not start".to_owned())
}

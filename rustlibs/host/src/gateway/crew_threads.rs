mod agents;
pub(in crate::gateway) mod attempt;
mod builds;
pub(in crate::gateway) mod memory;
mod pick;
mod prompt;
mod relay;
mod steer;
pub(super) mod tell;
mod tools;
mod turns;
mod wakes;
mod write;

pub(super) use agents::{create as agents, detail as agent_detail, list as read_agents};
pub(super) use builds::serve as start_build;
pub(super) use relay::spawn as spawn_relay;
pub(super) use steer::post as post_item;
pub(super) use tell::mcp_tell;
pub(super) use tools::{mcp_build, mcp_tool};
pub(super) use turns::{progress, spawn as spawn_turns, Dispatcher};
pub(super) use wakes::{
    create as wakes, detail as wake_detail, list as read_wakes, run as wake_run, runs as wake_runs,
    spawn_scheduler as spawn_wakes, Signal as WakeSignal,
};

pub(super) fn turn_failed_notice(
    db: &mut Handle,
    attempt: &attempt::Attempt<'_>,
    trigger: i64,
) -> Result<(), Failure> {
    write::append(
        db,
        &text_param(attempt.account),
        &text_param(attempt.thread),
        write::Draft {
            author_kind: "system",
            author_id: "",
            kind: "notice",
            body: r#"{"text":"The Crew chat did not record a completed reply. Send again to retry."}"#,
            to: &[],
            reply_to: trigger,
            op: &format!("failed:{}", attempt.turn),
        },
    )?;
    Ok(())
}

use super::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::{to_raw_value, RawValue};
use std::collections::BTreeMap;

const NOT_FOUND: Failure = (404, "not_found");
const INVALID: Failure = (400, "invalid_request");
const FAILED: Failure = (500, "crew_failed");
const THREAD: &str = "SELECT id,created_at,node_id,spec FROM crew_threads WHERE account=?";
const ITEM: &str =
    "SELECT thread_id,seq,id,author_kind,author_id,kind,body,targets,reply_to,op_id,at
    FROM crew_items WHERE account=? AND thread_id=?";
const TURN: &str = "SELECT id,agent_id,trigger_seq,execution FROM crew_turns
    WHERE account=? AND thread_id=?";
const PAGE: i64 = 200;

pub(super) fn list(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    respond(write::save(g.db, request, call, None).map(Some))
}

pub(super) fn read_threads(db: &mut Handle, _: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    read(db, call, |db, account| {
        #[derive(Serialize)]
        struct List {
            threads: Vec<Thread>,
        }
        let mut threads = rows(
            db,
            &format!("{THREAD} ORDER BY created_at DESC,id"),
            &[&account],
            4,
            scan_thread,
        )?;
        for thread in &mut threads {
            thread.enrich(db, account)?;
        }
        render(&List { threads })
    })
}

pub(super) fn thread_detail(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    match request.method() {
        Method::Patch | Method::Put => respond(write::save(g.db, request, call, Some(&id)).map(Some)),
        Method::Delete => {
            let reply =
                respond(write::stop(g.db, request, call, g.archive.home, &g.turns, &id, true).map(|()| None));
            g.turns.notify();
            reply
        }
        _ => Err(INVALID),
    }
}

pub(super) fn read_thread(db: &mut Handle, _: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    read(db, call, |db, account| {
        let mut thread = thread(db, account, &text_param(&id))?;
        thread.enrich(db, account)?;
        render(&thread)
    })
}

pub(super) fn thread_items(db: &mut Handle, _: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    read(db, call, |db, account| {
        items(db, account, &text_param(&id), &call.query)
    })
}

pub(super) fn answer(g: &mut Gateway, mut request: Request, call: &Call) {
    let result = (|| {
        write::answer(
            g.db,
            &mut request,
            call,
            &call.param("id")?,
            &call.param("seq")?,
        )
    })();
    g.turns.notify();
    let (owner, build) = match result {
        Ok(write::Answer::Thread(body)) => return call.finish(request, Ok(json_response(body))),
        Ok(write::Answer::Build(owner, build)) => (owner, build),
        Err(failure) => return call.finish(request, respond(Err(failure))),
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.turns.posts, 8) else {
        return call.finish(request, Err((503, "too many Crew builds")));
    };
    let job = builds::CrewBuildJob::new(g, owner, build);
    let logs = g.logs.hook.logs();
    if std::thread::Builder::new()
        .name("crew.build_answer".into())
        .spawn(move || {
            let _slot = slot;
            let result = job
                .run()
                .and_then(|item| render(&serde_json::json!({"item":item})))
                .map(Some);
            http::respond(
                request,
                respond(result).unwrap_or_else(|(status, msg)| error(status, msg)),
            );
        })
        .is_err()
    {
        replication::failure(&logs, "crew.build_answer", "start Build approval");
    }
}

pub(super) fn resume(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let reply = respond(write::resume(g.db, request, call, &call.param("id")?).map(Some));
    g.turns.notify();
    reply
}

pub(super) fn stop(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let reply = respond(
        write::stop(
            g.db,
            request,
            call,
            g.archive.home,
            &g.turns,
            &call.param("id")?,
            false,
        )
        .map(|()| None),
    );
    g.turns.notify();
    reply
}

pub(super) fn turn_receipt(
    db: &mut Handle,
    _: &std::path::Path,
    call: &Call,
) -> Result<Reply, Failure> {
    read(db, call, |db, account| {
        receipt(
            db,
            account,
            &text_param(&call.param("id")?),
            &text_param(&call.param("turn")?),
        )
    })
}

/// The gateway that owns the thread a request writes to, when it is another one. Thread writes,
/// attachments, progress and a wake's manual run run there (Go's threadRoute); a request a peer
/// already forwarded, or one the local handler refuses, stays here.
pub(super) fn owner(g: &mut Gateway, call: &Call, request: &Request) -> Option<String> {
    let pattern = call.route.pattern;
    let read = matches!(request.method(), Method::Get | Method::Head);
    let wake = pattern == "POST /api/crew/wakes/{id}/run";
    let thread_route = pattern.contains("/api/crew/threads/{id}")
        && (!read || pattern.ends_with("/blobs/{sha}") || pattern.ends_with("/progress"));
    if call.peer.is_some() || !(wake || thread_route) {
        return None;
    }
    transaction(g.db, false, |db| {
        let account = account(db, call)?;
        let mut id = text_param(&call.param("id")?);
        if wake {
            let thread = rows(
                db,
                "SELECT thread_id FROM crew_wakes WHERE account=? AND id=?",
                &[&account, &id],
                1,
                db_string,
            )?;
            id = text_param(&thread.into_iter().next().ok_or(NOT_FOUND)?);
        }
        let local = write::local_node(db)?;
        let owner = thread(db, &account, &id)?.node_id;
        Ok((!owner.is_empty() && owner != local).then_some(owner))
    })
    .ok()
    .flatten()
}

// Thread attachments use the chat blob store's limits, in the owner's thread folder.
pub(super) fn blob(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    use worker::conversation::blobs;
    let id = call.param("id")?;
    if let Err(failure) = authorize_blob(g.db, call, &id) {
        return respond(Err(failure));
    }
    let dir = blob_dir(g.archive.home, &id)?;
    let data = blobs::receive(request)?;
    crate::state::obs::store::private_dir(&dir).map_err(|_| (400, "could not store blob"))?;
    let saved = blobs::keep(&dir, &data)?;
    Ok(json_response(format!("{saved}\n")))
}

pub(super) fn read_blob(db: &mut Handle, home: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    use worker::conversation::blobs;
    let id = call.param("id")?;
    if let Err(failure) = authorize_blob(db, call, &id) {
        return respond(Err(failure));
    }
    let dir = blob_dir(home, &id)?;
    let missing = (404, "blob not found");
    let sha = blobs::sha(&call.param("sha")?).ok_or(missing)?;
    blobs::load(&dir, &sha).map(blobs::response).map_err(|_| missing)
}

fn authorize_blob(db: &mut Handle, call: &Call, id: &str) -> Result<(), Failure> {
    transaction(db, false, |db| {
        let account = account(db, call)?;
        let node = write::local_node(db)?;
        write::local_thread(db, &account, &text_param(id), &node).map(|_| ())
    })
}

fn blob_dir(home: &std::path::Path, thread: &str) -> Result<std::path::PathBuf, Failure> {
    use std::path::{Component, Path};
    if !matches!(Path::new(thread).components().collect::<Vec<_>>().as_slice(), [Component::Normal(name)] if *name == thread)
        || thread.contains('\\')
    {
        return Err(INVALID);
    }
    Ok(home.join("crew").join("threads").join(thread))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Image {
    #[serde(deserialize_with = "nullable")]
    sha: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    name: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    mime: String,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "zero")]
    width: i64,
    #[serde(deserialize_with = "nullable", skip_serializing_if = "zero")]
    height: i64,
}

fn zero(value: &i64) -> bool {
    *value == 0
}

fn read(
    db: &mut Handle,
    call: &Call,
    action: impl FnOnce(&mut Handle, &[u8]) -> Result<String, Failure>,
) -> Result<Reply, Failure> {
    respond(transaction(db, false, |db| {
        let owner = account(db, call)?;
        action(db, &owner).map(Some)
    }))
}

fn respond(result: Result<Option<String>, Failure>) -> Result<Reply, Failure> {
    match result {
        Ok(Some(body)) => Ok(json_response(body)),
        Ok(None) => Ok(Response::from_data(Vec::new()).with_status_code(204)),
        Err(
            failure @ (NOT_FOUND
            | INVALID
            | FAILED
            | write::CONFLICT
            | write::OFFLINE
            | builds::NO_CHECKOUT
            | builds::SCOPE
            | builds::BUILDS_OFF
            | builds::BUILD_LIMIT),
        ) => Ok(crew_error(failure)),
        Err(failure) => Err(failure),
    }
}

fn crew_error(failure: Failure) -> Reply {
    let reply = add(
        Response::from_data(format!("{{\"error\":\"{}\"}}\n", failure.1))
            .with_status_code(failure.0),
        "Content-Type",
        "application/json",
    );
    if failure == write::OFFLINE {
        return add(reply, "Cache-Control", "no-store");
    }
    reply
}

// Revalidate authority in the same snapshot as the protected rows.
fn account(db: &mut Handle, call: &Call) -> Result<Vec<u8>, Failure> {
    let actor = super::account(db, call)?;
    if !actor.owner || actor.incarnation.is_empty() {
        return Err(NOT_FOUND);
    }
    Ok(text_param(&actor.incarnation))
}

pub(super) fn rows<T>(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
    columns: u32,
    mut scan: impl FnMut(&mut &[u8]) -> Result<T, String>,
) -> Result<Vec<T>, Failure> {
    let mut result = Vec::new();
    bound_rows(db, DB_PREPARE, sql.as_bytes(), params, columns, |row| {
        result.push(scan(row)?);
        Ok(())
    })
    .map_err(|_| crew_failure())?;
    Ok(result)
}

fn crew_failure() -> Failure {
    eprintln!("ap-host: Crew saved thread operation failed");
    FAILED
}

fn render(value: &impl Serialize) -> Result<String, Failure> {
    let body = serde_json::to_string(value).map_err(|_| crew_failure())?;
    Ok(saved_sessions::escape_json(&body) + "\n")
}

fn decode<T: Default + DeserializeOwned>(source: &str) -> Result<T, String> {
    serde_json::from_str::<Option<T>>(source)
        .map(Option::unwrap_or_default)
        .map_err(|err| err.to_string())
}

// Go's decoder leaves a field at its zero value when the JSON holds null.
fn nullable<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    input: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(input)?.unwrap_or_default())
}

fn date(ms: i64) -> String {
    if ms == 0 {
        return String::new();
    }
    let Some(time) = chrono::DateTime::from_timestamp_millis(ms) else {
        return String::new();
    };
    let fraction = format!("{:03}", time.timestamp_subsec_millis());
    let fraction = fraction.trim_end_matches('0');
    let date = time.format("%Y-%m-%dT%H:%M:%S");
    if fraction.is_empty() {
        format!("{date}Z")
    } else {
        format!("{date}.{fraction}Z")
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Thread {
    #[serde(skip_deserializing)]
    id: String,
    #[serde(skip)]
    node_id: String,
    #[serde(skip)]
    created_ms: i64,
    title: String,
    lead: String,
    project_key: String,
    summary: String,
    summary_through: i64,
    rev: i64,
    harness: String,
    model: String,
    #[serde(skip_deserializing)]
    created_at: String,
    #[serde(rename = "archived_at", skip_serializing)]
    archived_ms: i64,
    #[serde(
        rename = "archived_at",
        skip_deserializing,
        skip_serializing_if = "String::is_empty"
    )]
    archived_at: String,
    #[serde(skip_deserializing)]
    members: Vec<Member>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    last_item: Option<Item>,
    #[serde(skip_deserializing)]
    asks: i64,
    #[serde(skip_deserializing, skip_serializing_if = "String::is_empty")]
    asking_agent: String,
    #[serde(skip_deserializing)]
    working: bool,
    #[serde(skip_deserializing, skip_serializing_if = "String::is_empty")]
    working_agent: String,
    #[serde(skip_deserializing, skip_serializing_if = "String::is_empty")]
    last_turn: String,
    #[serde(skip_deserializing)]
    builds: Vec<Build>,
    #[serde(skip_deserializing)]
    working_builds: usize,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Member {
    #[serde(skip_deserializing)]
    thread_id: String,
    #[serde(skip_deserializing)]
    agent_id: String,
    active: bool,
    joined_seq: i64,
    rev: i64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Build {
    session_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent_id: String,
    state: String,
}

fn scan_thread(row: &mut &[u8]) -> Result<Thread, String> {
    let id = db_string(row)?;
    let created_ms = take_integer(row)?;
    let node_id = db_string(row)?;
    let mut thread: Thread = decode(&db_string(row)?)?;
    thread.id = id;
    thread.node_id = node_id;
    thread.created_ms = created_ms;
    thread.created_at = date(created_ms);
    thread.archived_at = date(thread.archived_ms);
    Ok(thread)
}

fn thread(db: &mut Handle, account: &[u8], id: &[u8]) -> Result<Thread, Failure> {
    rows(
        db,
        &format!("{THREAD} AND id=?"),
        &[account, id],
        4,
        scan_thread,
    )?
    .pop()
    .ok_or(NOT_FOUND)
}

impl Thread {
    fn members(db: &mut Handle, params: &[&[u8]]) -> Result<Vec<Member>, Failure> {
        rows(
            db,
            "SELECT thread_id,agent_id,spec FROM crew_members
            WHERE account=? AND thread_id=? ORDER BY agent_id",
            params,
            3,
            |row| {
                let thread_id = db_string(row)?;
                let agent_id = db_string(row)?;
                let mut member: Member = decode(&db_string(row)?)?;
                member.thread_id = thread_id;
                member.agent_id = agent_id;
                Ok(member)
            },
        )
    }

    fn enrich(&mut self, db: &mut Handle, account: &[u8]) -> Result<(), Failure> {
        let id = text_param(&self.id);
        let params: &[&[u8]] = &[account, &id];
        self.members = Self::members(db, params)?;
        self.last_item = rows(
            db,
            &format!(
                "{ITEM} AND seq>=0 AND NOT (author_kind='system'
            AND kind='notice' AND op_id GLOB 'queued-follow-up:*') ORDER BY seq DESC LIMIT 1"
            ),
            params,
            11,
            scan_item,
        )?
        .pop();
        if let Some((asks, agent)) = rows(db, "SELECT count(*) OVER (),author_id FROM crew_items
            WHERE account=? AND thread_id=? AND kind='question' AND op_id IN (SELECT 'question:'||id
            FROM crew_turns WHERE account=? AND thread_id=? AND json_extract(execution,'$.status')='needs_you')
            ORDER BY seq DESC LIMIT 1", &[account, &id, account, &id], 2,
            |row| Ok((take_integer(row)?, db_string(row)?)))?.pop() {
            self.asks = asks;
            self.asking_agent = agent;
        }
        self.asks += integer_query(db, b"SELECT count(*) FROM crew_items WHERE account=? AND thread_id=?
            AND kind='build_request' AND coalesce(json_extract(body,'$.answered'),0)=0
            AND json_extract(body,'$.decision') IS NULL AND NOT EXISTS (SELECT 1 FROM crew_items AS answer
            WHERE answer.account=crew_items.account AND answer.thread_id=crew_items.thread_id
            AND answer.kind='answer' AND answer.reply_to=crew_items.seq)", params)
            .map_err(|_| crew_failure())?.unwrap_or_default();
        // Running takes priority over queued. Otherwise only the latest turn can mark a failure.
        if let Some(turn) = rows(db, &format!("{TURN} ORDER BY CASE json_extract(execution,'$.status')
            WHEN 'running' THEN 0 WHEN 'queued' THEN 1 ELSE 2 END,
            CASE WHEN json_extract(execution,'$.status') IN ('running','queued') THEN trigger_seq END,
            CASE WHEN json_extract(execution,'$.status') IN ('running','queued') THEN id END,
            trigger_seq DESC,id DESC LIMIT 1"), params, 4, scan_turn)?.pop() {
            match turn.execution.status.as_str() {
                "running" | "queued" => {
                    self.working = true;
                    self.working_agent = turn.agent_id;
                }
                "failed" | "interrupted" => self.last_turn = turn.execution.status,
                _ => {}
            }
        }
        self.builds = rows(db, &format!("{ITEM} AND kind='build' AND seq>=0
            AND json_type(body,'$.session_id')='text' AND NOT EXISTS (SELECT 1 FROM crew_items AS newer
            WHERE newer.account=crew_items.account AND newer.thread_id=crew_items.thread_id AND newer.kind='build'
            AND newer.seq>crew_items.seq AND json_extract(newer.body,'$.session_id')=json_extract(crew_items.body,'$.session_id'))
            ORDER BY seq DESC LIMIT 200"), params, 11, scan_item)?
            .into_iter().filter_map(|item| {
                let mut build: Build = decode(item.body.get()).ok()?;
                if build.session_id.is_empty() {
                    return None;
                }
                if build.agent_id.is_empty() && item.author_kind == "agent" {
                    build.agent_id = item.author_id;
                }
                if matches!(build.state.as_str(), "queued" | "starting" | "running" | "working" | "needs_you") {
                    self.working_builds += 1;
                }
                Some(build)
            }).collect();
        Ok(())
    }
}

#[derive(Serialize)]
struct Item {
    thread_id: String,
    seq: i64,
    id: String,
    author_kind: String,
    author_id: String,
    kind: String,
    body: Box<RawValue>,
    to: Option<Vec<String>>,
    reply_to: i64,
    op_id: String,
    at: String,
}

fn scan_item(row: &mut &[u8]) -> Result<Item, String> {
    Ok(Item {
        thread_id: db_string(row)?,
        seq: take_integer(row)?,
        id: db_string(row)?,
        author_kind: db_string(row)?,
        author_id: db_string(row)?,
        kind: db_string(row)?,
        body: compact_raw(db_string(row)?).map_err(|err| err.to_string())?,
        to: decode(&db_string(row)?)?,
        reply_to: take_integer(row)?,
        op_id: db_string(row)?,
        at: date(take_integer(row)?),
    })
}

fn compact_raw(mut source: String) -> Result<Box<RawValue>, serde_json::Error> {
    // Preserve object order and numeric spelling when embedding persisted JSON.
    serde_json::from_str::<&RawValue>(&source)?;
    let (mut quoted, mut escaped) = (false, false);
    source.retain(|ch| {
        if escaped {
            escaped = false;
        } else if ch == '"' {
            quoted = !quoted;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if !quoted && matches!(ch, ' ' | '\t' | '\r' | '\n') {
            return false;
        }
        true
    });
    RawValue::from_string(source)
}

#[derive(Serialize)]
struct Timeline {
    high_water: i64,
    items: Vec<Item>,
    turns: Vec<TurnView>,
}

fn items(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    query: &[(String, String)],
) -> Result<String, Failure> {
    let number = |name, default, min| {
        query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
            .map_or(Ok(default), |v| {
                v.parse::<i64>().ok().filter(|n| *n >= min).ok_or(INVALID)
            })
    };
    let after = number("after", -1, 0)?;
    let limit = number("limit", PAGE, 1)?.min(PAGE);
    thread(db, account, id)?;
    let params = &[account, id];
    let high_water = high_water(db, account, id)?;
    let after = if after < 0 {
        high_water.saturating_sub(limit)
    } else {
        after
    };
    let items = rows(
        db,
        &format!("{ITEM} AND seq>? ORDER BY seq LIMIT ?"),
        &[account, id, &integer(after), &integer(limit)],
        11,
        scan_item,
    )?;
    let turns = rows(
        db,
        &format!("{TURN} ORDER BY trigger_seq,id"),
        params,
        4,
        scan_turn,
    )?;
    render(&Timeline {
        high_water,
        items,
        turns: turns.into_iter().map(Turn::view).collect(),
    })
}

// Each agent works in a private folder whose agentpack.toml stages its own packages.
fn workspace(home: &std::path::Path, agent: &str) -> Result<std::path::PathBuf, Failure> {
    if !home.is_absolute()
        || agent.is_empty()
        || agent == "."
        || agent == ".."
        || agent.contains(['/', '\\'])
    {
        return Err(INVALID);
    }
    let dir = home.join("crew").join("agents").join(agent);
    crate::state::obs::store::private_dir(&dir).map_err(|_| crew_failure())?;
    let manifest = dir.join("agentpack.toml");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&manifest) {
        Ok(_) => Ok(dir),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => manifest
            .symlink_metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| dir)
            .ok_or(INVALID),
        Err(_) => Err(crew_failure()),
    }
}

pub(super) fn new_id() -> Result<String, Failure> {
    let mut random = [0; 26];
    getrandom::fill(&mut random).map_err(|_| crew_failure())?;
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    Ok(random
        .into_iter()
        .map(|byte| alphabet[usize::from(byte % 32)] as char)
        .collect())
}

pub(super) fn high_water(db: &mut Handle, account: &[u8], id: &[u8]) -> Result<i64, Failure> {
    integer_query(
        db,
        b"SELECT coalesce(max(seq),0) FROM crew_items WHERE account=? AND thread_id=?",
        &[account, id],
    )
    .map_err(|_| crew_failure())?
    .ok_or_else(crew_failure)
}

struct Turn {
    id: String,
    agent_id: String,
    trigger_seq: i64,
    execution: Execution,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Execution {
    status: String,
    session_id: String,
    started_at: i64,
    ended_at: i64,
    receipt: Option<Box<RawValue>>,
    usage: Option<Usage>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Usage {
    pub(super) used: Option<i64>,
    pub(super) size: Option<i64>,
    pub(super) input: Option<i64>,
    pub(super) output: Option<i64>,
    #[serde(serialize_with = "serialize_cost")]
    pub(super) cost: Option<f64>,
}

fn serialize_cost<S: serde::Serializer>(
    cost: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let Some(cost) = cost else {
        return serializer.serialize_none();
    };
    // Go uses fixed notation in this range, and a signed exponent outside it.
    let text = if *cost == 0.0 || (1e-6..1e21).contains(&cost.abs()) {
        cost.to_string()
    } else {
        let scientific = format!("{cost:e}");
        if cost.abs() < 1e-6 {
            scientific
        } else {
            scientific.replace('e', "e+")
        }
    };
    RawValue::from_string(text)
        .map_err(serde::ser::Error::custom)?
        .serialize(serializer)
}

#[derive(Serialize)]
struct TurnView {
    #[serde(skip_serializing_if = "String::is_empty")]
    session_id: String,
    id: String,
    agent_id: String,
    trigger_seq: i64,
    status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    started_at: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    ended_at: String,
}

impl Turn {
    fn view(self) -> TurnView {
        TurnView {
            session_id: self.execution.session_id,
            id: self.id,
            agent_id: self.agent_id,
            trigger_seq: self.trigger_seq,
            status: self.execution.status,
            started_at: date(self.execution.started_at),
            ended_at: date(self.execution.ended_at),
        }
    }
}

fn scan_turn(row: &mut &[u8]) -> Result<Turn, String> {
    Ok(Turn {
        id: db_string(row)?,
        agent_id: db_string(row)?,
        trigger_seq: take_integer(row)?,
        execution: decode(&db_string(row)?)?,
    })
}

fn receipt(db: &mut Handle, account: &[u8], id: &[u8], turn: &[u8]) -> Result<String, Failure> {
    let turn = rows(
        db,
        &format!("{TURN} AND id=?"),
        &[account, id, turn],
        4,
        scan_turn,
    )?
    .pop()
    .ok_or(NOT_FOUND)?
    .execution;
    let receipt = turn.receipt.ok_or(NOT_FOUND)?;
    let mut fields: BTreeMap<String, Box<RawValue>> =
        decode(receipt.get()).map_err(|_| crew_failure())?;
    for value in fields.values_mut() {
        *value = compact_raw(value.get().to_owned()).map_err(|_| crew_failure())?;
    }
    if !turn.session_id.is_empty() {
        fields.insert(
            "session_id".into(),
            to_raw_value(&turn.session_id).map_err(|_| crew_failure())?,
        );
    }
    fields.insert(
        "usage".into(),
        to_raw_value(&turn.usage.unwrap_or_default()).map_err(|_| crew_failure())?,
    );
    render(&fields)
}

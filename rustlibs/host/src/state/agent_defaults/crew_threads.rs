mod write;

use super::*;
use percent_encoding::percent_decode_str;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::{to_raw_value, RawValue};
use std::collections::BTreeMap;

const COLLECTION: &str = "/api/crew/threads";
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

pub(super) enum Route {
    List,
    Thread(String),
    Items(String),
    Receipt(String, String),
    Stop(String),
}

impl Route {
    pub(super) fn parse(path: &str) -> Option<Self> {
        if path == COLLECTION {
            return Some(Self::List);
        }
        let segments = path
            .strip_prefix("/api/crew/threads/")?
            .split('/')
            .map(|part| percent_decode_str(part).decode_utf8())
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut segments = segments.iter().map(|part| part.as_ref());
        let thread = segments.next()?.to_owned();
        if thread.is_empty() {
            return None;
        }
        match (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ) {
            (None, None, None, None) => Some(Self::Thread(thread)),
            (Some("items"), None, None, None) => Some(Self::Items(thread)),
            (Some("stop"), None, None, None) => Some(Self::Stop(thread)),
            (Some("turns"), Some(turn), Some("receipt"), None) if !turn.is_empty() => {
                Some(Self::Receipt(thread, turn.to_owned()))
            }
            _ => None,
        }
    }

    pub(super) fn respond(
        self,
        db: &mut Handle,
        request: &mut Request,
        lifecycle: Option<&lifecycle::Lifecycle>,
        same_origin: bool,
        home: &std::path::Path,
    ) -> Reply {
        let update = match (&self, request.method()) {
            (Self::Stop(_), Method::Post)
            | (Self::List, Method::Post)
            | (Self::Items(_), Method::Post)
            | (Self::Thread(_), Method::Patch | Method::Delete) => true,
            (route, Method::Get | Method::Head) if !matches!(route, Self::Stop(_)) => false,
            (route, _) => {
                return add(
                    error(405, "Method Not Allowed"),
                    "Allow",
                    match route {
                        Self::List | Self::Items(_) => "GET, HEAD, POST",
                        Self::Thread(_) => "GET, HEAD, PATCH, DELETE",
                        Self::Stop(_) => "POST",
                        _ => "GET, HEAD",
                    },
                )
            }
        };
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let query = query
            .split('&')
            .filter(|pair| {
                !pair.contains(';')
                    && pair.split('%').skip(1).all(|escape| {
                        escape
                            .as_bytes()
                            .get(..2)
                            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                    })
            })
            .flat_map(|pair| url::form_urlencoded::parse(pair.as_bytes()).into_owned())
            .collect::<Vec<_>>();
        let result = browser_auth::request_session(db, request, lifecycle, same_origin, update)
            .and_then(|hash| {
                let hash = hash.as_ref();
                match (self, request.method()) {
                    (Self::List, Method::Post) => write::save(db, request, hash, None).map(Some),
                    (Self::Items(id), Method::Post) => {
                        write::post(db, request, hash, &id).map(Some)
                    }
                    (Self::Thread(id), Method::Patch) => {
                        write::save(db, request, hash, Some(&id)).map(Some)
                    }
                    (Self::Thread(id), Method::Delete) => {
                        write::stop(db, request, hash, home, &id, true).map(|()| None)
                    }
                    (Self::Stop(id), Method::Post) => {
                        write::stop(db, request, hash, home, &id, false).map(|()| None)
                    }
                    (route, _) => route.read(db, hash, &query).map(Some),
                }
            });
        match result {
            Ok(Some(body)) => json_response(request, &query, body, update),
            Ok(None) => Response::from_data(Vec::new()).with_status_code(204),
            Err(write::OFFLINE) => add(crew_error(write::OFFLINE), "Cache-Control", "no-store"),
            Err(failure @ (NOT_FOUND | INVALID | FAILED | write::CONFLICT)) => crew_error(failure),
            Err((status, message)) => error(status, message),
        }
    }

    fn read(
        self,
        db: &mut Handle,
        hash: Option<&[u8; 33]>,
        query: &[(String, String)],
    ) -> Result<String, Failure> {
        transaction(db, false, |db| {
            let account = account(db, hash)?;
            match self {
                Self::List => {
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
                        thread.enrich(db, &account)?;
                    }
                    render(&List { threads })
                }
                Self::Thread(id) => {
                    let mut thread = thread(db, &account, &text_param(&id))?;
                    thread.enrich(db, &account)?;
                    render(&thread)
                }
                Self::Items(id) => items(db, &account, &text_param(&id), query),
                Self::Receipt(id, turn) => {
                    receipt(db, &account, &text_param(&id), &text_param(&turn))
                }
                Self::Stop(_) => unreachable!("stop is a write"),
            }
        })
    }
}

fn crew_error(failure: Failure) -> Reply {
    add(
        Response::from_data(format!("{{\"error\":\"{}\"}}\n", failure.1))
            .with_status_code(failure.0),
        "Content-Type",
        "application/json",
    )
}

// Revalidate authority in the same snapshot as the protected rows.
fn account(db: &mut Handle, hash: Option<&[u8; 33]>) -> Result<Vec<u8>, Failure> {
    let account = if let Some(hash) = hash {
        let browser = browser_auth::authenticate(db, hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        browser.owner.then_some(browser.incarnation)
    } else {
        lifecycle::local_account(db)?
            .filter(|account| account.owner)
            .map(|account| account.incarnation)
    };
    Ok(text_param(
        &account.filter(|a| !a.is_empty()).ok_or(NOT_FOUND)?,
    ))
}

fn rows<T>(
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

use super::*;
use crate::state::{obs::Event, take_cell};
use serde::{Deserialize, Serialize};
use std::sync::{atomic::AtomicUsize, mpsc, Mutex};
use worker_conversation::{DispatchSlot, WorkerRecord};

const UNAVAILABLE: Failure = (500, "replicated state unavailable");
const NOT_FOUND: Failure = (404, "session not found");
pub(in crate::gateway) const COLUMNS: &str = "crew_link,account_private,node_id,ended_at,closed_at,archived_at,last_used,last_event_at,project_origin,project_key,folder_id,id,name,title,directory,definition_root,harness,mode,transport,agent_session_id,agent_capabilities,conversation_state,state,started_at,started_by,goal,subagents,waiting,parent_id,origin_id,tools,keep_native_subagents,code_mode,replace_shell,worktree_of,git_identity,last_seq";
const COLUMN_COUNT: u32 = 37;
// session.VisibleSessionSQL; VISIBLE also keeps Crew turn chats out of lists.
macro_rules! account_visible {
    () => {
        "((crew_link='' AND account_private=0) OR CASE WHEN json_valid(started_by)
             THEN COALESCE(json_extract(started_by,'$.incarnation')=NULLIF(?1,''),0) ELSE 0 END)"
    };
}
pub(super) const ACCOUNT_VISIBLE: &str = account_visible!();
const VISIBLE: &str = concat!(
    "coalesce(json_extract(nullif(crew_link,''),'$.turn_chat'),0)=0 AND ",
    account_visible!()
);

pub(super) fn list(g: &mut Gateway, request: Request, call: &Call) {
    let sessions = g.sessions.clone();
    let replication = g.replication.clone();
    if call.arg("history") == Some("1") || call.params.get("id").is_some() {
        return call.read_state(g, request, move |db, _, call| {
            read(db, &sessions, &replication, call).map(json_response)
        });
    }
    let active = sessions.session_lists.clone();
    let event = Arc::clone(&g.logs.hook.current.borrow());
    let respond = call.responder();
    call.read_state_then(
        g,
        request,
        move |db, home, call| list_recent(db, home, &sessions, &replication, call),
        move |request, listing| {
            let RecentList { mut rows, crew, workers } = match listing {
                Ok(listing) => listing,
                Err(failure) => return respond(request, Err(failure)),
            };
            if workers.is_empty() {
                return respond(request, render_list(&rows, crew.as_deref()));
            }
            probe_list(&active, &event, move |probe| {
                if probe {
                    refresh_terminals(&mut rows, workers);
                }
                respond(request, render_list(&rows, crew.as_deref()));
            });
        },
    );
}

struct RecentList {
    rows: Vec<SessionRow>,
    crew: Option<Vec<SessionRow>>,
    workers: Vec<(usize, WorkerRecord)>,
}

fn list_recent(
    db: &mut Handle,
    home: &std::path::Path,
    sessions: &sessions::Sessions,
    replication: &replication::Replication,
    call: &Call,
) -> Result<RecentList, Failure> {
    let (mut rows, crew, local) = transaction(db, false, |db| {
        let viewer = account(db, call)?;
        let local = mesh::node_id(db)?;
        let directory = call.arg("directory").unwrap_or_default();
        let node = call.arg("node").filter(|node| !node.is_empty())
            .unwrap_or(if directory.is_empty() { "" } else { &local });
        let mut rows = recent(db, &local, &viewer.incarnation, node, directory)?;
        for row in &mut rows {
            decorate(sessions, replication, &local, row);
        }
        let crew = if call.arg("include_crew") == Some("1") {
            let mut crew = Vec::new();
            if viewer.owner {
                let sql = format!("SELECT {COLUMNS} FROM sessions WHERE (hidden=0 OR closed_at>0) AND ended_at=0 AND archived_at=0
                    AND transport='acp' AND parent_id='' AND {ACCOUNT_VISIBLE}
                    AND json_extract(nullif(crew_link,''),'$.turn_chat')=1
                    AND (?2='' OR node_id=?2)
                    AND (?3='' OR directory=?3 OR worktree_of=?3 OR (worktree_of='' AND definition_root=?3))");
                let params: &[&[u8]] = &[&text_param(&viewer.incarnation), &text_param(node), &text_param(directory)];
                query_rows(db, &sql, params, &local, |mut row, _| {
                    if row.readable(&viewer) && in_directory(&row, directory) {
                        decorate(sessions, replication, &local, &mut row);
                        crew.push(row);
                    }
                })?;
            }
            Some(crew)
        } else {
            None
        };
        Ok((rows, crew, local))
    })?;
    let mut workers = Vec::new();
    for (index, row) in rows.iter_mut().enumerate() {
        if row.node_id == local && row.transport != "acp" {
            row.state.running = false;
            if row.ended_at.is_none() {
                if let Ok(Some(worker)) = sessions::worker_record(home, &row.id) {
                    workers.push((index, worker));
                }
            }
        }
    }
    Ok(RecentList { rows, crew, workers })
}

pub(super) fn probe_list<F>(active: &Arc<AtomicUsize>, event: &Mutex<Event>, work: F)
where
    F: FnOnce(bool) + Send + 'static,
{
    let Some(slot) = DispatchSlot::take(active, 4) else {
        return work(false);
    };
    // Hand off the reply only after the thread starts so startup failure can still answer.
    let (send, receive) = mpsc::sync_channel::<F>(1);
    let started = std::thread::Builder::new()
        .name("session-list".into())
        .spawn(move || {
            let _slot = slot;
            if let Ok(work) = receive.recv() {
                work(true);
            }
        });
    let work = match started {
        Ok(_) => match send.send(work) {
            Ok(()) => return,
            Err(failure) => failure.0,
        },
        Err(_) => work,
    };
    event.lock().unwrap().fail("could not start session listing");
    work(false);
}

fn render_list(rows: &[SessionRow], crew: Option<&[SessionRow]>) -> Result<Reply, Failure> {
    #[derive(Serialize)]
    struct List<'a> {
        sessions: &'a [SessionRow],
        crew: &'a [SessionRow],
    }
    match crew {
        Some(crew) => render(&List { sessions: rows, crew }),
        None => render(&rows),
    }.map(json_response)
}

fn read(
    db: &mut Handle,
    sessions: &sessions::Sessions,
    replication: &replication::Replication,
    call: &Call,
) -> Result<String, Failure> {
    let argument = |key| call.arg(key).unwrap_or_default();
    let id = call.params.get("id");
    transaction(db, false, |db| {
        let viewer = account(db, call)?;
        let local = mesh::node_id(db)?;
        if let Some(id) = id {
            let id = percent_encoding::percent_decode_str(id)
                .decode_utf8()
                .map_err(|_| NOT_FOUND)?;
            let result = lookup(db, &id, true, &local)?;
            let mut row = result
                .filter(|row| row.readable(&viewer))
                .ok_or(NOT_FOUND)?;
            decorate(sessions, replication, &local, &mut row);
            let node = argument("node");
            if !node.is_empty() && node != row.node_id {
                return Err((400, "session belongs to another node"));
            }
            return render(&row);
        }
        let limit = match argument("limit") {
            "" => 100,
            value => value
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or((400, "limit must be a positive integer"))?
                .min(200),
        };
        let mut sql = format!(
            "SELECT {COLUMNS} FROM sessions WHERE (hidden=0 OR closed_at>0) AND transport='acp' AND parent_id=''
             AND {VISIBLE}"
        );
        let incarnation = text_param(&viewer.incarnation);
        let count = integer(limit + 1);
        let cursor = argument("before");
        let mut parameters: Vec<&[u8]> = vec![&incarnation];
        let (stamp, id);
        if !cursor.is_empty() {
            let (time, session) = cursor
                .split_once(':')
                .filter(|(_, id)| !id.is_empty())
                .ok_or((400, "invalid history cursor"))?;
            stamp = integer(time.parse().map_err(|_| (400, "invalid history cursor"))?);
            id = text_param(session);
            sql.push_str(" AND (last_used,id)<(?,?)");
            parameters.extend([stamp.as_slice(), id.as_slice()]);
        }
        sql.push_str(" ORDER BY last_used DESC,id DESC LIMIT ?");
        parameters.push(&count);
        let mut entries = Vec::new();
        query_rows(db, &sql, &parameters, &local, |mut row, stamp| {
            decorate(sessions, replication, &local, &mut row);
            entries.push((row, stamp))
        })?;
        let next = if entries.len() > limit as usize {
            entries.pop();
            let (row, stamp) = &entries[limit as usize - 1];
            format!("{stamp}:{}", row.id)
        } else {
            String::new()
        };
        #[derive(Serialize)]
        struct Page {
            sessions: Vec<SessionRow>,
            next: String,
        }
        render(&Page {
            sessions: entries.into_iter().map(|(row, _)| row).collect(),
            next,
        })
    })
}

fn decorate(
    sessions: &sessions::Sessions,
    replication: &replication::Replication,
    local: &str,
    row: &mut SessionRow,
) {
    // publicSession: hide a peer's verified identity from browsers only; launches need it.
    if let Some(actor) = &mut row.started_by {
        if actor.kind == "peer" {
            actor.stable_node_id.clear();
        }
    }
    row.resume_pending = sessions.resume_pending(&row.id);
    let (reachable, sync) = replication.contact(&row.node_id, local);
    row.reachable = reachable;
    row.last_sync = sync
        .and_then(|stamp| stamp.timestamp_nanos_opt())
        .and_then(timestamp);
}

// The status list includes active sessions, chats that ended only because they sleep, the 100 most recent ended chats,
// and their ended descendants. UNION bounds traversal even in creator cycles.
fn recent(
    db: &mut Handle,
    local: &str,
    incarnation: &str,
    node: &str,
    directory: &str,
) -> Result<Vec<SessionRow>, Failure> {
    let viewer = text_param(incarnation);
    let node = text_param(node);
    let folder = text_param(directory);
    let mut params = vec![viewer.as_slice(), node.as_slice()];
    let scope = format!("hidden=0 AND {VISIBLE} AND (?2='' OR node_id=?2)");
    let ended = format!("{scope} AND ended_at>0 AND transport='acp'");
    let sql = if directory.is_empty() {
        format!("WITH RECURSIVE recent(id) AS (
        SELECT id FROM sessions WHERE {scope} AND (transport<>'shell' OR parent_id='') AND ended_at=0
        UNION ALL
        SELECT id FROM sessions WHERE {ended} AND closed_at=0 AND archived_at=0
            AND CASE WHEN json_valid(state) THEN json_extract(state,'$.agent_sleeping') IS 1 END
        UNION ALL
        SELECT id FROM (SELECT id FROM sessions WHERE {ended} ORDER BY last_used DESC,id DESC LIMIT 100)
    ), listed(session_id) AS (
        SELECT id FROM recent
        UNION
        SELECT id FROM listed CROSS JOIN sessions INDEXED BY sessions_list_ended_parent ON parent_id=listed.session_id
        WHERE parent_id<>'' AND {ended}
        UNION
        SELECT id FROM listed CROSS JOIN sessions INDEXED BY sessions_list_ended_origin ON origin_id=listed.session_id
        WHERE parent_id='' AND origin_id<>'' AND {ended}
    ) SELECT {COLUMNS} FROM sessions WHERE id IN (SELECT session_id FROM listed) ORDER BY last_used DESC,id DESC")
    } else {
        params.push(&folder);
        format!(
            "SELECT {COLUMNS} FROM sessions WHERE {scope} AND parent_id=''
            AND (ended_at=0 OR transport='acp')
            AND (directory=?3 OR worktree_of=?3 OR (worktree_of='' AND definition_root=?3))
            ORDER BY last_used DESC,id DESC"
        )
    };
    let mut rows = Vec::new();
    query_rows(db, &sql, &params, local, |row, _| {
        if in_directory(&row, directory) {
            rows.push(row);
        }
    })?;
    Ok(rows)
}

fn in_directory(row: &SessionRow, directory: &str) -> bool {
    if directory.is_empty() || row.directory == directory || row.worktree_of == directory {
        return true;
    }
    let parts = || row.directory.split(['/', '\\']);
    parts().zip(parts().skip(1)).zip(parts().skip(2)).any(|((base, id), name)| {
        base == "worktrees" && id.len() == 16 && !name.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
}

fn refresh_terminals(rows: &mut [SessionRow], workers: Vec<(usize, WorkerRecord)>) {
    std::thread::scope(|scope| {
        let requests: Vec<_> = workers
            .into_iter()
            .filter_map(|(index, worker)| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || (index, worker.state()))
                    .ok()
            })
            .collect();
        for request in requests {
            if let Ok((index, Ok(state))) = request.join() {
                rows[index].state = state;
            }
        }
    });
}

pub(super) fn lookup(
    db: &mut Handle,
    id: &str,
    visible_only: bool,
    local: &str,
) -> Result<Option<SessionRow>, Failure> {
    let mut sql = format!("SELECT {COLUMNS} FROM sessions WHERE id=?");
    if visible_only {
        sql.push_str(" AND (hidden=0 OR closed_at>0)");
    }
    let mut result = None;
    query_rows(db, &sql, &[&text_param(id)], local, |row, _| {
        result = Some(row)
    })?;
    Ok(result)
}

pub(super) fn query_rows(
    db: &mut Handle,
    sql: &str,
    parameters: &[&[u8]],
    local: &str,
    mut emit: impl FnMut(SessionRow, i64),
) -> Result<(), Failure> {
    bound_rows(
        db,
        DB_PREPARE,
        sql.as_bytes(),
        parameters,
        COLUMN_COUNT,
        |row| {
            let (mut value, stamp) = decode(row)?;
            value.reachable = value.node_id == local;
            if value.ended_at.is_some() {
                value.state.running = false;
                value.state.restarting = false;
            }
            emit(value, stamp);
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)
}

fn decode(row: &mut &[u8]) -> Result<(SessionRow, i64), String> {
    let last_used;
    let raw = SessionRow {
        crew_link: stored_json(row)?.unwrap_or_default(),
        account_private: sqlite_bool(row)?,
        node_id: db_string(row)?,
        ended_at: timestamp(signed(row)?),
        closed_at: timestamp(signed(row)?),
        archived_at: timestamp(signed(row)?),
        last_used: {
            last_used = signed(row)?;
            timestamp(last_used)
        },
        last_event_at: timestamp(signed(row)?),
        project_origin: db_string(row)?,
        project_key: db_string(row)?,
        folder_id: db_string(row)?,
        id: db_string(row)?,
        name: db_string(row)?,
        title: db_string(row)?,
        directory: db_string(row)?,
        definition_root: db_string(row)?,
        harness: db_string(row)?,
        mode: db_string(row)?,
        transport: db_string(row)?,
        agent_session_id: db_string(row)?,
        agent_capabilities: stored_json(row)?.unwrap_or_default(),
        conversation_state: db_string(row)?,
        state: stored_json(row)?.unwrap_or_default(),
        started_at: timestamp(signed(row)?),
        started_by: stored_json(row)?.unwrap_or_default(),
        goal: stored_json(row)?.unwrap_or_default(),
        subagents: stored_json(row)?.unwrap_or_default(),
        waiting: stored_json(row)?.unwrap_or_default(),
        parent_id: db_string(row)?,
        origin_id: db_string(row)?,
        tools: sqlite_bool(row)?,
        keep_native_subagents: sqlite_bool(row)?,
        code_mode: sqlite_bool(row)?,
        replace_shell: sqlite_bool(row)?,
        worktree_of: db_string(row)?,
        git_identity: if row.first() == Some(&5) {
            take_cell::<0>(row, 5)?;
            None
        } else {
            Some(db_string(row)?)
        },
        last_seq: signed(row)?,
        reachable: false,
        last_sync: None,
        resume_pending: false,
    };
    Ok((raw, last_used))
}

fn stored_json<T: serde::de::DeserializeOwned>(row: &mut &[u8]) -> Result<Option<T>, String> {
    let text = db_string(row)?;
    if text.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&text).map_err(|_| "invalid saved session field".into())
}

fn signed(row: &mut &[u8]) -> Result<i64, String> {
    Ok(i64::from_le_bytes(take_cell(row, 1)?))
}

pub(super) fn timestamp(nanos: i64) -> Option<String> {
    (nanos != 0).then(|| {
        let date = chrono::DateTime::from_timestamp_nanos(nanos);
        let head = date.format("%Y-%m-%dT%H:%M:%S");
        let fraction = format!("{:09}", date.timestamp_subsec_nanos());
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            format!("{head}Z")
        } else {
            format!("{head}.{fraction}Z")
        }
    })
}

pub(super) fn render(value: &impl Serialize) -> Result<String, Failure> {
    let body = serde_json::to_string(value).map_err(|_| UNAVAILABLE)?;
    Ok(escape_json(&body) + "\n")
}

pub(super) fn escape_json(body: &str) -> String {
    // Go's encoder escapes HTML and the JavaScript line separators.
    body.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn is_false(value: &bool) -> bool {
    !value
}
fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Serialize)]
pub(super) struct SessionRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    crew_link: Option<CrewLink>,
    #[serde(skip_serializing_if = "is_false")]
    account_private: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) node_id: String,
    pub(super) reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_sync: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) closed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) archived_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_used: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) last_event_at: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    project_origin: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    project_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) folder_id: String,
    pub(super) id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) title: String,
    pub(super) directory: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) definition_root: String,
    pub(super) harness: String,
    pub(super) mode: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) transport: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) agent_session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_capabilities: Option<Capabilities>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) conversation_state: String,
    #[serde(skip_serializing_if = "is_zero")]
    last_seq: i64,
    pub(super) state: Terminal,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_by: Option<Owner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) goal: Option<Goal>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) subagents: Vec<Subagent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) waiting: Vec<WaitItem>,
    #[serde(skip_serializing_if = "String::is_empty")]
    parent_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    origin_id: String,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) tools: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) keep_native_subagents: bool,
    #[serde(skip_serializing_if = "is_false")]
    code_mode: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub(super) replace_shell: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) worktree_of: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) git_identity: Option<String>,
    // A cut-off chat waiting to resume by itself; set on reads, never stored.
    #[serde(skip_serializing_if = "is_false")]
    pub(super) resume_pending: bool,
}

impl SessionRow {
    pub(super) fn started_by(&self) -> Option<&Owner> {
        self.started_by.as_ref()
    }

    pub(super) fn crew(&self) -> bool {
        self.crew_link.is_some()
    }

    pub(super) fn code_mode(&self) -> bool {
        self.code_mode
    }

    pub(super) fn crew_agent(&self) -> Option<&str> {
        self.crew_link.as_ref().map(|link| link.agent_id.as_str())
    }

    pub(super) fn turn_chat(&self) -> bool {
        self.crew_link.as_ref().is_some_and(|link| link.turn_chat)
    }

    pub(super) fn readable(&self, viewer: &lifecycle::LocalAccount) -> bool {
        self.readable_by(&viewer.email, &viewer.incarnation)
    }

    pub(super) fn is_account_private(&self) -> bool {
        self.account_private || self.crew_link.is_some()
    }

    pub(super) fn readable_by(&self, email: &str, incarnation: &str) -> bool {
        if !self.is_account_private() {
            return true;
        }
        self.started_by.as_ref().is_some_and(|actor| {
            !actor.incarnation.is_empty() && actor.same_account(email, incarnation)
        })
    }

    pub(super) fn writable_by_account(&self, email: &str, incarnation: &str, local: bool) -> bool {
        self.started_by.as_ref().is_some_and(|owner| {
            if local || owner.account || !owner.incarnation.is_empty() {
                return owner.same_account(email, incarnation);
            }
            owner.kind != "peer" && !owner.user.is_empty() && owner.user == email
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct CrewLink {
    #[serde(skip_serializing_if = "is_false")]
    turn_chat: bool,
    thread_id: String,
    agent_id: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Owner {
    pub(super) kind: String,
    #[serde(skip_serializing_if = "is_false")]
    account: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) incarnation: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) user: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    node: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    stable_node_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    agent: String,
}

impl Owner {
    pub(super) fn has_account(&self) -> bool {
        (self.account || matches!(self.kind.as_str(), "browser" | "mcp")) && !self.user.is_empty()
    }

    fn same_account(&self, email: &str, incarnation: &str) -> bool {
        self.has_account()
            && self.user == email
            && (self.incarnation.is_empty() || self.incarnation == incarnation)
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Capabilities {
    #[serde(skip_serializing_if = "is_false")]
    load_session: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_capabilities: Option<Prompt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_capabilities: Option<SessionCapabilities>,
    #[serde(skip_serializing_if = "is_false")]
    steering: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Prompt {
    #[serde(skip_serializing_if = "is_false")]
    image: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct SessionCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    resume: Option<Empty>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fork: Option<Empty>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Empty {}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Terminal {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) launch_step: String,
    pub(super) interactive: bool,
    pub(super) running: bool,
    pub(super) restarting: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    shell_command: String,
    #[serde(skip_serializing_if = "is_false")]
    shared_input: bool,
    #[serde(skip_serializing_if = "is_zero")]
    responder: u64,
    rows: u16,
    columns: u16,
    pub(super) exit_code: i64,
    // The idle agent's process was released; stays set when its worker has exited too.
    #[serde(skip_serializing_if = "is_false")]
    pub(super) agent_sleeping: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Goal {
    objective: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    checks: String,
    pub(super) state: String,
    pub(super) engine: String,
    started_at: i64,
    active_ms: i64,
    #[serde(skip_serializing_if = "is_zero")]
    resumed_at: i64,
    turns: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    last_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    limits: Option<GoalLimits>,
    updated_at: i64,
}

impl Goal {
    // network.setGoalState for a stopping goal.
    pub(super) fn pause(&mut self, reason: &str, now: i64) {
        if self.state == "active" {
            self.active_ms += (now - self.resumed_at).max(0);
            self.resumed_at = 0;
        }
        self.state = "paused".into();
        self.last_reason = reason.into();
        self.updated_at = now;
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct GoalLimits {
    #[serde(skip_serializing_if = "is_zero")]
    minutes: f64,
    #[serde(skip_serializing_if = "is_zero")]
    cost_usd: f64,
    #[serde(skip_serializing_if = "is_zero")]
    tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    turns: i64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Subagent {
    id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    state: String,
    started_at: i64,
    #[serde(skip_serializing_if = "is_zero")]
    ended_at: i64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct WaitItem {
    kind: String,
    #[serde(skip_serializing_if = "is_zero")]
    until: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    peer: String,
}

#[cfg(test)]
#[test]
fn combined_session_list_only_exposes_the_viewers_crew_chats() {
    use std::path::Path;

    let Some(lib) = std::env::var_os("AGENTPACK_RUST_DB") else { return };
    let library = libraries::open_test_lib(Path::new(&lib), "libap_db").unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut db = state::bootstrap::open(home.path(), &library).unwrap();
    state::execute(&mut db, DB_EXEC, &[br#"
        UPDATE local_node SET node_id='desk';
        INSERT INTO sessions(id,node_id,transport,directory,started_by,crew_link) VALUES
          ('ordinary','desk','acp','/project','',''),
          ('own-turn','desk','acp','/project','{"kind":"browser","user":"owner@example.com","incarnation":"owner"}',
            '{"turn_chat":true,"agent_id":"agent","thread_id":"thread"}'),
          ('old-owner-turn','desk','acp','/project','{"kind":"browser","user":"owner@example.com","incarnation":"older"}',
            '{"turn_chat":true,"agent_id":"agent","thread_id":"thread"}'),
          ('other-folder-turn','desk','acp','/other','{"kind":"browser","user":"owner@example.com","incarnation":"owner"}',
            '{"turn_chat":true,"agent_id":"agent","thread_id":"thread"}');
    "#]).unwrap();
    let (route, params) = routes::ROUTER.lookup("GET", "/api/sessions").unwrap();
    let mut call = Call {
        route, params, query: vec![("directory".into(), "/project".into())],
        caller: Caller::Mcp, peer: None, hash: None,
        actor: Some(mcp::Actor { owner: true, email: "owner@example.com".into(), incarnation: "owner".into(), ..Default::default() }),
    };
    let sessions = sessions::Sessions::default();
    let replication = replication::Replication::default();
    let read = |db: &mut Handle, call: &Call| -> Value {
        let listing = list_recent(db, home.path(), &sessions, &replication, call).unwrap();
        let reply = render_list(&listing.rows, listing.crew.as_deref()).unwrap();
        serde_json::from_reader(reply.into_reader()).unwrap()
    };
    let plain = read(&mut db, &call);
    assert_eq!(plain.as_array().unwrap().len(), 1);
    assert_eq!(plain[0]["id"], "ordinary");
    call.query.push(("include_crew".into(), "1".into()));
    let combined = read(&mut db, &call);
    assert_eq!(combined["sessions"], plain);
    assert_eq!(combined["crew"].as_array().unwrap().len(), 1);
    assert_eq!(combined["crew"][0]["id"], "own-turn");
    call.actor.as_mut().unwrap().owner = false;
    assert_eq!(read(&mut db, &call)["crew"], serde_json::json!([]));
}

#[cfg(test)]
#[test]
fn a_sleeping_chat_stays_listed_below_a_hundred_newer_ended_ones() {
    let Some(lib) = std::env::var_os("AGENTPACK_RUST_DB") else { return };
    let library = libraries::open_test_lib(std::path::Path::new(&lib), "libap_db").unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut db = state::bootstrap::open(home.path(), &library).unwrap();
    state::execute(&mut db, DB_EXEC, &[br#"
        UPDATE local_node SET node_id='desk';
        INSERT INTO sessions(id,node_id,transport,ended_at,last_used,closed_at,state) VALUES
          ('asleep','desk','acp',1,1,0,'{"agent_sleeping":true}'),
          ('closed','desk','acp',1,1,1,'{"agent_sleeping":true}'),
          ('stopped','desk','acp',1,1,0,'{}');
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100)
        INSERT INTO sessions(id,node_id,transport,ended_at,last_used) SELECT 'newer'||i,'desk','acp',2,2 FROM n;
    "#]).unwrap();
    let rows = recent(&mut db, "desk", "", "", "").unwrap();
    assert_eq!(rows.len(), 101);
    assert_eq!(rows.last().unwrap().id, "asleep");
}

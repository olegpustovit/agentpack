// Session lifecycle routes: rename, close and reopen, stop, and the recent folders list.
use super::*;
use crate::state::obs;
use saved_sessions::SessionRow;
use serde::Deserialize;
use std::path::Path;
use std::time::{Duration, SystemTime};
use worker_conversation::WorkerRecord;

pub(super) mod agents;
pub(super) mod folders;
pub(super) mod follow;
pub(super) mod github;
pub(crate) mod paths;
pub(super) mod reaper;
pub(super) mod recent;
pub(super) mod resume;
pub(super) mod start;

const READ_ONLY: Failure = (403, "read-only actor cannot modify this session");
const STOP_TIMEOUT: Duration = Duration::from_secs(120);

// Go's authorizeACPWriteByID: the stored row, then session.AuthorizeWrite.
pub(super) fn authorize_write(
    db: &mut Handle,
    call: &Call,
    id: &str,
) -> Result<SessionRow, Failure> {
    let row = saved_sessions::lookup(db, id, false, "")?.ok_or((404, "session unavailable"))?;
    if row.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if row.transport != "acp" && row.transport != "shell" {
        return Ok(row);
    }
    let actor = account(db, call)?;
    if actor.email.is_empty()
        || !row.writable_by_account(&actor.email, &actor.incarnation, call.caller == Caller::Cli)
    {
        return Err(READ_ONLY);
    }
    Ok(row)
}

pub(super) fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

pub(in crate::gateway) fn launch_step(db: &mut Handle, id: &str, step: &str) -> Result<(), String> {
    execute(db, DB_EXEC, &[
        b"UPDATE sessions SET state=json_set(state,'$.launch_step',?) WHERE id=? AND transport='acp'
          AND archived_at=0 AND ended_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)
          AND json_extract(state,'$.launch_step') IS NOT ?1",
        &text_param(step), &text_param(id),
    ])
}

// PATCH /api/sessions/{id}
pub(super) fn update(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        name: Option<String>,
        closed: Option<bool>,
    }
    let input: Option<Input> = read_input(request)?;
    let id = call.param("id")?;
    let (name, closed) = input.map_or((None, None), |i| (i.name, i.closed));
    transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
    if let Some(closed) = closed {
        let receipt = mutation_receipts::Receipt::for_account(g, request, call, &format!("session:{id}:{closed}"))?;
        let saved = transaction(g.db, true, |db| {
            if let Some(receipt) = &receipt {
                if receipt.completed(db)? {
                    return Ok(None);
                }
                receipt.begin(db)?;
            }
            let saved = set_closed(db, &id, closed)?;
            if let Some(receipt) = &receipt {
                receipt.complete(db)?;
            }
            Ok(Some(saved))
        });
        let saved = saved.inspect_err(|error| {
            if error.0 == 500 { g.logs.hook.fail_msg("close session"); }
        })?;
        if let Some((stamp, remove_worktree)) = saved.filter(|_| closed) {
            g.sessions.drop_auto_resume(&id);
            finish_closed(g, &id, stamp, remove_worktree);
        }
        return Ok(json_response(format!("{{\"closed\":{closed}}}\n")));
    }
    let name = normalize_name(&name.ok_or((400, "name is required"))?)?;
    rename(g, &id, &name)
}

pub(super) fn normalize_name(name: &str) -> Result<String, Failure> {
    let name = name.trim_matches(|c: char| c.is_whitespace());
    if name.chars().count() > 80 {
        return Err((400, "session name must be at most 80 characters"));
    }
    if name.chars().any(char::is_control) {
        return Err((400, "session name cannot contain control characters"));
    }
    Ok(name.to_owned())
}

fn rename(g: &mut Gateway, id: &str, name: &str) -> Result<Reply, Failure> {
    let missing = (404, "session not found");
    let mut row = saved_sessions::lookup(g.db, id, false, "")?.ok_or(missing)?;
    if row.node_id == mesh::node_id(g.db)? {
        let record = (row.ended_at.is_none())
            .then(|| WorkerRecord::load(g.archive.home, id).ok())
            .flatten();
        match record {
            Some(record) => row.state = record.state().map_err(|_| (502, "session unavailable"))?,
            None => {
                row.state.running = false;
                row.state.restarting = false;
            }
        }
    }
    let mut saved = None;
    bound_rows(
        g.db,
        DB_PREPARE,
        b"UPDATE sessions SET name=? WHERE id=? AND archived_at=0 RETURNING name",
        &[&text_param(name), &text_param(id)],
        1,
        |cells| {
            saved = Some(db_string(cells)?);
            Ok(())
        },
    )
    .map_err(|_| (500, "could not save session name"))?;
    row.name = saved.ok_or(missing)?;
    saved_sessions::render(&row).map(json_response)
}

fn set_closed(db: &mut Handle, id: &str, closed: bool) -> Result<(i64, bool), Failure> {
    let stamp = if closed { now_nanos() } else { 0 };
    let sql: &[u8] = if closed {
        b"UPDATE sessions SET closed_at=CASE WHEN closed_at=0 THEN ? ELSE closed_at END,hidden=0 WHERE id=? AND archived_at=0 RETURNING closed_at"
    } else {
        b"UPDATE sessions SET closed_at=?,hidden=CASE WHEN closed_at>0 THEN 0 ELSE hidden END WHERE id=? AND archived_at=0 RETURNING closed_at"
    };
    let mut saved = None;
    bound_rows(
        db,
        DB_PREPARE,
        sql,
        &[&integer(stamp), &text_param(id)],
        1,
        |cells| {
            saved = Some(take_integer(cells)?);
            Ok(())
        },
    ).map_err(|_| (500, "Couldn't update the session."))?;
    let saved = saved.ok_or((409, "session unavailable"))?;
    Ok((saved, saved == stamp))
}

// The worker's owner stops a closed chat in the background (gateway.close_stop).
pub(super) fn finish_closed(g: &mut Gateway, id: &str, stamp: i64, remove_worktree: bool) {
    let logs = g.logs.hook.logs();
    g.sessions
        .finish_closed_in(g.archive.home, &logs, id, stamp, remove_worktree);
}

impl Sessions {
    pub(super) fn finish_closed_in(
        &self,
        home: &Path,
        logs: &Arc<obs::runtime::Runtime>,
        id: &str,
        stamp: i64,
        remove_worktree: bool,
    ) {
        let Some(guard) = self.begin_close(id) else {
            return;
        };
        self.cancel_start(id);
        let (home, logs, id) = (home.to_owned(), Arc::clone(logs), id.to_owned());
        let spawned = std::thread::Builder::new()
            .name("close-stop".into())
            .spawn(move || {
                let _guard = guard;
                let mut event =
                    obs::Event::new(&logs.node, "gateway", "background", "close_stop", "");
                event.session_id = id.clone();
                if let Err(message) = close_stop(&home, &id, stamp, remove_worktree) {
                    event.fail(&message);
                }
                logs.record(event);
            });
        if spawned.is_err() {
            eprintln!("ap-host: could not start close_stop");
        }
    }
}

fn close_stop(home: &Path, id: &str, stamp: i64, remove_worktree: bool) -> Result<(), String> {
    let mut db = connection()?;
    let row = saved_sessions::lookup(&mut db, id, false, "")
        .map_err(|(_, m)| m.to_owned())?
        .ok_or("session not found")?;
    let closed = integer_query(
        &mut db,
        b"SELECT closed_at FROM sessions WHERE id=?",
        &[&text_param(id)],
    )?;
    if closed != Some(stamp) || row.archived_at.is_some() {
        return Ok(());
    }
    if row.node_id != mesh::node_id(&mut db).map_err(|(_, m)| m.to_owned())? {
        // shortcut: the remote owner's code-mode MCP client closes with WP08.
        return Ok(());
    }
    stop_worker(home, id, None)?;
    park_active_goal(&mut db, id)?;
    if remove_worktree {
        worktrees::remove_closed(&mut db, home, &row.directory, &row.worktree_of)?;
    }
    Ok(())
}

pub(super) fn connection() -> Result<Handle, String> {
    crate::state::bootstrap::open(&lifecycle::home()?, &crate::libraries::load_pinned("db")?)
}

// network.ParkActiveGoalStopped: pause an active goal and record the update as a chat event.
fn park_active_goal(db: &mut Handle, id: &str) -> Result<(), String> {
    let mut raw = None;
    bound_rows(db, DB_PREPARE, b"SELECT goal FROM sessions WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &[&text_param(id)], 1, |cells| {
        raw = Some(db_string(cells)?);
        Ok(())
    })?;
    let Some(mut goal) = raw
        .filter(|raw| !raw.is_empty() && raw != "null")
        .and_then(|raw| serde_json::from_str::<saved_sessions::Goal>(&raw).ok())
        .filter(|goal| goal.state == "active")
    else {
        return Ok(());
    };
    let now = now_nanos();
    let millis = now / 1_000_000;
    goal.pause("chat stopped", millis);
    let payload = serde_json::to_string(&goal).map_err(|e| e.to_string())?;
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = (|| {
        let mut seq = None;
        bound_rows(db, DB_PREPARE, b"UPDATE sessions SET last_seq=last_seq+1,last_event_at=?,goal=? WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING last_seq", &[&integer(now), &text_param(&payload), &text_param(id)], 1, |cells| {
            seq = Some(take_integer(cells)?);
            Ok(())
        })?;
        let seq = seq.ok_or("session not found")?;
        let entry = format!(
            "{{\"seq\":{seq},\"ts\":{millis},\"kind\":\"goal_update\",\"payload\":{payload}}}"
        );
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)",
                &text_param(id),
                &integer(seq),
                &text_param(&entry),
            ],
        )
    })();
    match result {
        Ok(()) => execute(db, DB_EXEC, &[b"COMMIT"]),
        Err(e) => {
            let _ = execute(db, DB_EXEC, &[b"ROLLBACK"]);
            Err(e)
        }
    }
}

// POST /api/sessions/{id}/stop
pub(super) fn stop(g: &mut Gateway, request: Request, call: &Call) {
    let prepared = (|| {
        let id = call.param("id")?;
        transaction(g.db, false, |db| authorize_write(db, call, &id).map(drop))?;
        let key = unique_header(&request, "Idempotency-Key")
            .map_err(|_| (400, "invalid stop request ID"))?
            .unwrap_or_default();
        if !key.is_empty() && !valid_operation_id(key) {
            return Err((400, "invalid stop request ID"));
        }
        let starting = key.is_empty() && g.sessions.cancel_start(&id);
        let record = if starting {
            None
        } else {
            worker_record(g.archive.home, &id).map_err(|_| UNAVAILABLE)?
        };
        if key.is_empty() {
            return Ok((id, record, None));
        }
        // A retried stop with the same key never stops the worker that replaced the stopped one.
        let secret = record.as_ref().map_or("", |r| r.secret.as_str());
        let fingerprint = Sha256::digest(secret.as_bytes());
        let mut claimed = None;
        bound_rows(g.db, DB_PREPARE, b"INSERT INTO session_stop_requests(session_id,request_id,worker_fingerprint) VALUES (?,?,?) ON CONFLICT(session_id,request_id) DO UPDATE SET request_id=excluded.request_id RETURNING worker_fingerprint", &[&text_param(&id), &text_param(key), &[&[4][..], &fingerprint].concat()], 1, |cells| {
            claimed = Some(crate::state::take_cell::<32>(cells, 4)?);
            Ok(())
        })
        .map_err(|_| UNAVAILABLE)?;
        let record = record.filter(|_| claimed.is_some_and(|c| c[..] == fingerprint[..]));
        Ok((id, record, Some(key.to_owned())))
    })();
    let (id, record, key) = match prepared {
        Ok(prepared) => prepared,
        Err(failure) => {
            if failure == UNAVAILABLE {
                g.logs.hook.fail_msg("stop session");
            }
            return call.finish(request, Err(failure));
        }
    };
    if key.is_some() && record.is_none() {
        return call.finish(request, Ok(stopped()));
    }
    g.sessions.drop_auto_resume(&id);
    let logs = g.logs.hook.logs();
    let route = call.route;
    let spawned = std::thread::Builder::new()
        .name("session-stop".into())
        .spawn(move || {
            let result = match record {
                Some(record) => record.control("stop", key.as_deref(), STOP_TIMEOUT),
                None => Ok(()),
            };
            let reply = match result {
                Ok(()) => stopped(),
                Err(message) => {
                    let mut event =
                        obs::Event::new(&logs.node, "gateway", "background", "stop_session", "");
                    event.session_id = id;
                    event.fail(&message);
                    logs.record(event);
                    error(500, UNAVAILABLE.1)
                }
            };
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not start session stop");
    }
}

fn stopped() -> Reply {
    json_response("{\"stopped\":true}\n".into())
}

pub(super) fn valid_operation_id(id: &str) -> bool {
    (16..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

// A missing worker record means no worker; any other unreadable record is a failure.
pub(super) fn worker_record(home: &Path, id: &str) -> Result<Option<WorkerRecord>, Failure> {
    let path = home
        .join("network")
        .join("sessions")
        .join(id)
        .join("worker.json");
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => WorkerRecord::load(home, id).map(Some),
    }
}

// network.StopWorker: a missing worker is already stopped.
pub(super) fn stop_worker(home: &Path, id: &str, key: Option<&str>) -> Result<(), String> {
    match worker_record(home, id).map_err(|(_, m)| m.to_owned())? {
        Some(record) => record.control("stop", key, STOP_TIMEOUT),
        None => Ok(()),
    }
}

// Go's stopAndWait gives a worker time to persist the end after acknowledging the stop.
fn stop_and_wait(db: &mut Handle, record: &WorkerRecord, id: &str) -> Result<bool, String> {
    record.control("stop", None, STOP_TIMEOUT)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if integer_query(
            db,
            b"SELECT ended_at>0 FROM sessions WHERE id=?",
            &[&text_param(id)],
        )? == Some(1)
        {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(false)
}

// In-memory session bookkeeping shared by the lifecycle routes and background loops.
#[derive(Default, Clone)]
pub(super) struct Sessions {
    closing: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    retiring: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    interactive_starts: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) session_lists: Arc<std::sync::atomic::AtomicUsize>,
    native_lists: Arc<std::sync::atomic::AtomicUsize>,
    // Chats this gateway is launching; their rows may have no worker yet.
    starting: Arc<
        std::sync::Mutex<std::collections::HashMap<String, Arc<std::sync::atomic::AtomicBool>>>,
    >,
    pub(super) auto_resume:
        Arc<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>>,
    // A chat's automatic wait shows in session lists, which refresh on the sessions topic.
    pub(super) events: Arc<std::sync::OnceLock<events::Hub>>,
}

struct SessionClaim(
    Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    String,
);

impl SessionClaim {
    fn take(
        ids: &Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        id: &str,
    ) -> Option<Self> {
        ids.lock()
            .unwrap()
            .insert(id.to_owned())
            .then(|| Self(Arc::clone(ids), id.to_owned()))
    }
}

impl Drop for SessionClaim {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

impl Sessions {
    fn begin_close(&self, id: &str) -> Option<SessionClaim> {
        SessionClaim::take(&self.closing, id)
    }

    fn cancel_start(&self, id: &str) -> bool {
        let starting = self.starting.lock().unwrap();
        if let Some(flag) = starting.get(id) {
            flag.store(true, std::sync::atomic::Ordering::Release);
            return true;
        }
        false
    }

    pub(super) fn starting(&self, id: &str) -> bool {
        self.starting.lock().unwrap().contains_key(id)
    }

    pub(super) fn drop_auto_resume(&self, id: &str) {
        if self.auto_resume.lock().unwrap().remove(id).is_some() {
            self.changed();
        }
    }

    pub(super) fn resume_pending(&self, id: &str) -> bool {
        self.auto_resume.lock().unwrap().contains_key(id)
    }

    fn changed(&self) {
        if let Some(hub) = self.events.get() {
            hub.emit(events::Message::topic("sessions"));
        }
    }
}

impl WorkerRecord {
    fn request(
        &self,
        method: &str,
        path: &str,
        key: Option<&str>,
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address))
            .header("Authorization", format!("Bearer {}", self.secret));
        let request = match key {
            Some(key) => request.header("Idempotency-Key", key),
            None => request,
        };
        lifecycle::local_client(timeout).run(request.body(()).map_err(ureq::Error::Http)?)
    }

    // network.ControlWorkerRecord
    pub(super) fn control(
        &self,
        action: &str,
        key: Option<&str>,
        timeout: Duration,
    ) -> Result<(), String> {
        let response = match self.request("POST", &format!("/{action}"), key, timeout) {
            // Shutdown can close the listener before removing worker.json.
            Err(ureq::Error::Io(e))
                if action == "stop" && e.kind() == std::io::ErrorKind::ConnectionRefused =>
            {
                return Ok(());
            }
            result => result.map_err(|e| format!("worker /{action}: {e}"))?,
        };
        if response.status() != 200 {
            return Err(format!(
                "worker control rejected: {action} returned {}",
                response.status()
            ));
        }
        Ok(())
    }

    // A refusal or a wrong answer settles a worker as dead; a slow answer is a busy worker.
    pub(super) fn probe(&self) -> reaper::Probe {
        match self.request("GET", "/state", None, Duration::from_secs(2)) {
            Ok(mut response) if response.status() == 200 => {
                let body = response
                    .body_mut()
                    .with_config()
                    .limit(4096)
                    .read_to_vec()
                    .unwrap_or_default();
                if serde_json::from_slice::<saved_sessions::Terminal>(&body).is_ok() {
                    reaper::Probe::Alive
                } else {
                    reaper::Probe::Dead
                }
            }
            Ok(_) => reaper::Probe::Dead,
            Err(ureq::Error::Timeout(_)) => reaper::Probe::Slow,
            Err(ureq::Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                reaper::Probe::Slow
            }
            Err(_) => reaper::Probe::Dead,
        }
    }

    // network.SessionState
    pub(super) fn state(&self) -> Result<saved_sessions::Terminal, String> {
        let mut response = self
            .request("GET", "/state", None, Duration::from_secs(2))
            .map_err(|e| format!("worker /state: {e}"))?;
        if response.status() != 200 {
            return Err("session unavailable".into());
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(4096)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&body).map_err(|e| e.to_string())
    }
}

// POST /api/node/stop-agents stops every live local agent the caller may write.
pub(super) fn stop_agents(g: &mut Gateway, request: Request, call: &Call) {
    let listed = transaction(g.db, false, |db| {
        let actor = account(db, call)?;
        let sql = format!(
            "SELECT {} FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND ended_at=0 ORDER BY id",
            saved_sessions::COLUMNS
        );
        let mut rows = Vec::new();
        saved_sessions::query_rows(db, &sql, &[], "", |row, _| {
            let skip = row.transport == "shell"
                || row.transport == "acp"
                    && (actor.email.is_empty()
                        || !row.writable_by_account(
                            &actor.email,
                            &actor.incarnation,
                            call.caller == Caller::Cli,
                        ));
            rows.push((row.id, skip));
        })?;
        Ok(rows)
    });
    let listed = match listed {
        Ok(listed) => listed,
        Err(failure) => {
            g.logs.hook.fail_msg("list local sessions");
            return call.finish(request, Err(failure));
        }
    };
    let home = g.archive.home.to_owned();
    let logs = g.logs.hook.logs();
    let route = call.route;
    let spawned = std::thread::Builder::new()
        .name("stop-agents".into())
        .spawn(move || {
            let (mut skipped, mut failures) = (0, Vec::new());
            for (id, skip) in listed {
                // Only a worker that answers is live (network.SessionsIn).
                let Ok(Some(record)) = worker_record(&home, &id) else {
                    continue;
                };
                if record.state().is_err() {
                    continue;
                }
                if skip {
                    skipped += 1;
                } else if let Err(e) = record.control("stop", None, STOP_TIMEOUT) {
                    failures.push(format!("{id}: {e}"));
                }
            }
            let reply = if failures.is_empty() {
                json_response(format!("{{\"skipped\":{skipped},\"stopped\":true}}\n"))
            } else {
                let mut event =
                    obs::Event::new(&logs.node, "gateway", "background", "stop_agents", "");
                event.fail(&failures.join("; "));
                logs.record(event);
                error(500, UNAVAILABLE.1)
            };
            let _ = request.respond(secure_headers(reply, route.etag()));
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not start stopping agents");
    }
}

// knownDirectory: a local launch folder whose identity still matches its latest launch.
// shortcut: project checkouts (WP12) and Crew workspaces (WP13) do not count here yet.
pub(super) fn known_directory(db: &mut Handle, directory: &str) -> bool {
    if !Path::new(directory).is_absolute() {
        return false;
    }
    let Ok(identity) = presence::folder_id(Path::new(directory)) else {
        return false;
    };
    integer_query(db, b"SELECT EXISTS(SELECT 1 FROM (SELECT folder_id FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)
        AND hidden=0 AND transport<>'shell' AND directory=? ORDER BY last_used DESC,id DESC LIMIT 1) WHERE folder_id=?)",
        &[&text_param(&paths::clean(directory)), &text_param(&identity)])
        == Ok(Some(1))
}

// startableDirectory: a known folder, or any existing folder for a person's browser account.
pub(super) fn startable_directory(g: &mut Gateway, call: &Call, directory: &str) -> bool {
    if known_directory(g.db, directory) {
        return true;
    }
    let browser = match call.caller {
        Caller::Browser => true,
        Caller::Peer { forwarded, account } => forwarded && account,
        _ => false,
    };
    browser && Path::new(directory).is_dir()
}

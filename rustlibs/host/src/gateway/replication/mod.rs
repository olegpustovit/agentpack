//! The host transports Go-compatible log pages. ap_db owns the write transaction,
//! clocks, conflict decisions, trigger capture and replay visibility.
mod apply;
mod log;
pub(crate) mod migrations;
use super::*;
use crate::state::{self, scan_bound_rows, take_cell};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const SCHEMA: i64 = 1355446320;
const FRAME: usize = 128 << 20;
const NULL: &[u8] = &[5];
fn blob(x: &[u8]) -> Vec<u8> {
    [&[4][..], x].concat()
}
fn hex(x: &[u8]) -> String {
    x.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Result<Vec<u8>, String> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return Err("invalid hex".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| "invalid hex".into()))
        .collect()
}
fn decode(s: &str) -> Result<Vec<u8>, String> {
    B64.decode(s).map_err(|_| "invalid base64".into())
}
fn site(db: &mut Handle) -> Result<String, String> {
    let mut id = None;
    state::statement_rows(db, 11, b"", 1, |row| {
        id = Some(B64.encode(take_cell::<16>(row, 4)?));
        Ok(())
    })?;
    id.ok_or("missing site".into())
}
fn scalar(db: &mut Handle, sql: &str, params: &[&[u8]]) -> Result<i64, String> {
    let mut value = None;
    bound_rows(db, DB_PREPARE, sql.as_bytes(), params, 1, |row| {
        value = Some(take_integer(row)?);
        Ok(())
    })?;
    value.ok_or("missing counter".into())
}
fn strings(
    db: &mut Handle,
    sql: &str,
    params: &[&[u8]],
    n: u32,
) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), params, n, FRAME, |row| {
        rows.push((0..n).map(|_| db_string(row)).collect::<Result<_, _>>()?);
        Ok(true)
    })?;
    Ok(rows)
}
fn atomic<T>(
    db: &mut Handle,
    body: impl FnOnce(&mut Handle) -> Result<T, String>,
) -> Result<T, String> {
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = body(db).and_then(|v| {
        execute(db, DB_EXEC, &[b"COMMIT"])?;
        Ok(v)
    });
    if result.is_err() {
        execute(db, DB_EXEC, &[b"ROLLBACK"])?;
    }
    result
}
#[derive(Serialize, Deserialize)]
struct Cell {
    #[serde(rename = "type")]
    kind: String,
    data: Value,
}
impl Cell {
    fn read(row: &mut &[u8]) -> Result<Self, String> {
        let [tag] = take::<1>(row)?;
        let n = u32::from_le_bytes(take(row)?) as usize;
        let (bytes, rest) = row.split_at_checked(n).ok_or("short SQLite value")?;
        *row = rest;
        let (kind, data) = match tag {
            1 => (
                "integer",
                json!(i64::from_le_bytes(
                    bytes.try_into().map_err(|_| "invalid integer")?
                )),
            ),
            2 => (
                "real",
                json!(f64::from_le_bytes(
                    bytes.try_into().map_err(|_| "invalid real")?
                )),
            ),
            3 => ("text", json!(String::from_utf8_lossy(bytes))),
            4 => ("blob", json!(B64.encode(bytes))),
            5 if n == 0 => ("null", Value::Null),
            _ => return Err("invalid SQLite type".into()),
        };
        Ok(Self {
            kind: kind.into(),
            data,
        })
    }
    fn param(&self) -> Option<Vec<u8>> {
        Some(match self.kind.as_str() {
            "integer" => integer(self.data.as_i64()?).to_vec(),
            "real" => [&[2][..], &self.data.as_f64()?.to_le_bytes()].concat(),
            "text" => text_param(self.data.as_str()?),
            "blob" => blob(&decode(self.data.as_str()?).ok()?),
            "null" if self.data.is_null() => NULL.to_vec(),
            _ => return None,
        })
    }
}
#[derive(Serialize, Deserialize)]
struct Change {
    table: String,
    pk: String,
    column: String,
    value: Cell,
    hlc: i64,
    batch: i64,
    origin: String,
    origin_seq: i64,
    node: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    owner_hlc: i64,
    op: String,
}
impl Change {
    fn read(row: &mut &[u8]) -> Result<Self, String> {
        let table = db_string(row)?;
        let pk = Cell::read(row)?
            .data
            .as_str()
            .ok_or("invalid primary key")?
            .to_owned();
        Ok(Self {
            table,
            pk,
            column: db_string(row)?,
            value: Cell::read(row)?,
            hlc: take_integer(row)?,
            batch: take_integer(row)?,
            origin: B64.encode(take_cell::<16>(row, 4)?),
            origin_seq: take_integer(row)?,
            node: db_string(row)?,
            owner: db_string(row)?,
            owner_hlc: take_integer(row)?,
            op: db_string(row)?,
        })
    }
}

#[derive(Default)]
pub(super) struct Replication {
    snapshots: log::Snapshots,
    moves: moves::Moves,
    contacts: Contacts,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    wake: Option<mpsc::SyncSender<String>>,
    streams: Arc<std::sync::atomic::AtomicUsize>,
}

pub(super) mod archive;
pub(super) mod cache;
pub(crate) mod main;
pub(super) mod moves;

use crate::state::obs::{self, runtime::Runtime};
pub(super) use log::restore;
use std::{
    sync::{atomic::Ordering, mpsc, Mutex},
    time::{Duration, Instant},
};
type Contacts = Arc<Mutex<HashMap<String, Value>>>;
pub(super) fn failure(logs: &Runtime, name: &str, message: &str) {
    let mut event = obs::Event::new(&logs.node, "gateway", "background", name, "");
    event.fail(message);
    logs.record(event)
}
fn connection() -> Result<Handle, String> {
    state::bootstrap::open(&lifecycle::home()?, &libraries::load_pinned("db")?)
}
pub(super) fn start(
    db: &mut Handle,
    home: &Path,
    managed: bool,
    logs: &diagnostics::Logs,
    sender: mesh::Sender,
) -> Result<Replication, String> {
    let mut replication = Replication::default();
    if !managed {
        return Ok(replication);
    }
    let name = hostname::get().map_err(|e| e.to_string())?;
    execute(
        db,
        DB_EXEC,
        &[
            b"INSERT INTO mesh_nodes(node_id,name,site_id,schema_version,app_version,updated_at)
                SELECT node_id,?,(SELECT site FROM sync_meta),?,?,?
                FROM local_node WHERE id=1 ON CONFLICT(node_id) DO UPDATE
                SET name=excluded.name,site_id=excluded.site_id,schema_version=excluded.schema_version,app_version=excluded.app_version,updated_at=excluded.updated_at
                WHERE name IS NOT excluded.name OR site_id IS NOT excluded.site_id OR schema_version
                IS NOT excluded.schema_version OR app_version IS NOT excluded.app_version",
            &text_param(&name.to_string_lossy()),
            &integer(SCHEMA),
            &text_param(crate::VERSION),
            &integer(state::now_ms()?),
        ],
    )?;
    let (wake, rx) = mpsc::sync_channel(64);
    replication.started_at = Some(chrono::DateTime::from(std::time::SystemTime::now()));
    replication.wake = Some(wake);
    let contacts = replication.contacts.clone();
    let moves = replication.moves.clone();
    let home = home.to_owned();
    let logs = logs.hook.logs.clone();
    std::thread::Builder::new()
        .name("gateway.state_sync".into())
        .spawn(move || background(&home, rx, contacts, moves, logs, sender))
        .map_err(|e| e.to_string())?;
    Ok(replication)
}
fn background(
    home: &Path,
    rx: mpsc::Receiver<String>,
    contacts: Contacts,
    moves: moves::Moves,
    logs: Arc<Runtime>,
    sender: mesh::Sender,
) {
    let Ok(mut db) = connection() else {
        failure(&logs, "gateway.state_sync", "open replication database");
        return;
    };
    if migrations::restore_history(&mut db).is_err() {
        failure(
            &logs,
            "gateway.restore_legacy_history",
            "restore legacy history",
        )
    }
    let mut cache_at = Instant::now();
    let mut archive_at = cache_at;
    let mut projects_at = cache_at;
    let mut workers = HashMap::<String, (mpsc::SyncSender<()>, std::thread::JoinHandle<()>)>::new();
    let effects = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut requested: Option<String> = None;
    loop {
        moves.expire(&mut db, &logs);
        let peers = strings(
            &mut db,
            "SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1",
            &[],
            1,
        );
        if let Ok(peers) = peers {
            workers.retain(|node, (_, thread)| {
                !thread.is_finished() && peers.iter().any(|row| &row[0] == node)
            });
            for mut row in peers {
                let id = row.remove(0);
                if let Some((worker, _)) = workers.get(&id) {
                    if requested.as_deref().is_some_and(|peer| peer.is_empty() || peer == id) {
                        let _ = worker.try_send(());
                    }
                    continue;
                }
                let (wake, pulls) = mpsc::sync_channel(1);
                let node = id.clone();
                let contacts = contacts.clone();
                let effects = effects.clone();
                let diagnostics = logs.clone();
                let sender = sender.clone();
                match std::thread::Builder::new()
                    .name("gateway.state_peer".into())
                    .spawn(move || state_peer(&node, pulls, contacts, effects, diagnostics, sender))
                {
                    Ok(thread) => {
                        workers.insert(id, (wake, thread));
                    }
                    Err(_) => failure(&logs, "gateway.state_sync", "start state peer"),
                }
            }
        } else {
            failure(&logs, "gateway.state_sync", "list peers")
        }
        if cache_at <= Instant::now() {
            cache_at = Instant::now() + Duration::from_secs(300);
            if cache::advertise(&mut db, home).is_err() {
                failure(&logs, "gateway.content_locations", "verify cache locations")
            }
        }
        if projects_at <= Instant::now() {
            projects_at = Instant::now() + Duration::from_secs(60);
            reconcile_projects(&mut db, home, &sender, &logs);
        }
        if effects.swap(false, Ordering::AcqRel) || archive_at <= Instant::now() {
            archive_at = Instant::now() + Duration::from_secs(3600);
            if archive::run(&mut db, home).is_err() {
                failure(&logs, "gateway.archive", "archive pass failed")
            }
        }
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(id) => requested = Some(id),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => requested = None,
        }
    }
}
fn reconcile_projects(db: &mut Handle, home: &Path, sender: &mesh::Sender, logs: &Runtime) {
    let mut changed = Vec::new();
    if let Err((_, message)) = super::projects::library::merge::reconcile(db, home, &mut changed) {
        failure(logs, "gateway.project_pack_reconcile", message);
    }
    if !changed.is_empty() {
        sender.post(Box::new(move |g, _| {
            g.events.emit(super::events::Message::topic("projects"));
            for definition in changed {
                if let Err((_, message)) = super::projects::package_edit::reload(g, Some(definition), true) {
                    failure(&g.logs.hook.logs(), "gateway.package_reload", message);
                }
            }
        }));
    }
}

// Give each peer its own connection and deadline so one offline node cannot stall relays.
fn state_peer(
    peer: &str,
    rx: mpsc::Receiver<()>,
    contacts: Contacts,
    effects: Arc<std::sync::atomic::AtomicBool>,
    logs: Arc<Runtime>,
    sender: mesh::Sender,
) {
    let mut db = loop {
        match connection() {
            Ok(db) => break db,
            Err(_) => failure(&logs, "gateway.state_peer", "open peer database"),
        };
        if matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            return;
        }
    };
    let mut delay = Duration::from_secs(1);
    let client = lifecycle::local_client(Duration::from_secs(15));
    loop {
        if mesh::enrolled(&mut db, peer) != Ok(true) {
            return;
        }
        let result = mesh::resolve(&mut db)(peer)
            .ok_or_else(|| "peer is offline".to_string())
            .and_then(|addr| {
                let deadline = Instant::now() + Duration::from_secs(60);
                log::pull(&mut db, peer, |path| {
                    if Instant::now() > deadline {
                        return Err("peer pull timed out".into());
                    }
                    let mut response = client
                        .get(format!("http://{addr}{path}"))
                        .call()
                        .map_err(|_| "peer is unreachable")?;
                    match response.status().as_u16() {
                        200 => response
                            .body_mut()
                            .with_config()
                            .limit(4 << 20)
                            .read_to_vec()
                            .map_err(|_| "invalid state page".into()),
                        403 => Err("peer needs trust".into()),
                        404 | 409 => Err("peer needs update".into()),
                        _ => Err("peer refused state pull".into()),
                    }
                })
            });
        if result.as_ref().is_ok_and(|(_, tables, _)| {
            ["registry_objects", "registry_heads", "registry_tombstones", "project_packs"]
                .iter()
                .any(|table| tables.contains(*table))
        }) {
            if let Some(home) = crate::libraries::agentpack_home() {
                reconcile_projects(&mut db, &home, &sender, &logs);
            }
        }
        if result.as_ref().is_ok_and(|(_, tables, _)| {
            ["local_node", "users", "mcp_credentials", "mcp_credential_approvals"].iter().any(|table| tables.contains(*table))
        }) {
            if let Some(home) = crate::libraries::agentpack_home() {
                if let Err((_, message)) = super::credentials::mcp::write_index(&mut db, &home) {
                    failure(&logs, "gateway.mcp_index", message);
                }
            }
        }
        let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).to_rfc3339();
        let mut view = contacts.lock().unwrap();
        let prior = view.get(peer);
        let wait = if result.is_err() {
            let wait = delay;
            delay = (delay * 2).min(Duration::from_secs(30));
            wait
        } else {
            delay = Duration::from_secs(1);
            Duration::from_secs(5)
        };
        let contact = match result {
            Ok((version, tables, rejected)) => {
                if rejected > 0 {
                    failure(&logs, "state.sync", "replicated change quarantined")
                }
                if !tables.is_empty() {
                    effects.store(true, Ordering::Release);
                }
                json!({"reachable":true,"at":now,"last_sync":now,"schema_version":SCHEMA,"version":version})
            }
            Err(e) => {
                if !prior.is_some_and(|p| p["error"] == e) {
                    failure(&logs, "gateway.state_peer", &e)
                }
                let mut contact = json!({"reachable":!matches!(e.as_str(),"peer is offline"|"peer is unreachable"),"at":now,"error":e,"needs_update":e=="peer needs update","needs_trust":e=="peer needs trust"});
                if let Some(last) = prior.and_then(|p| p.get("last_sync")) {
                    contact["last_sync"] = last.clone()
                }
                contact
            }
        };
        view.insert(peer.to_owned(), contact);
        drop(view);

        if matches!(
            rx.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            break;
        }
    }
}
impl Replication {
    /// Go's stateCaughtUp: a fresh pull from Main when requested, no peers, or the catch-up limit.
    pub(in crate::gateway) fn caught_up(
        &self,
        prefer_main: bool,
    ) -> impl Fn(&mut Handle) -> bool + Send + Sync + 'static {
        const LIMIT: chrono::TimeDelta = chrono::TimeDelta::minutes(3);
        // More than this between two looks means the machine slept: wait for a fresh pull.
        const WAKE_GAP: chrono::TimeDelta = chrono::TimeDelta::seconds(90);
        let contacts = self.contacts.clone();
        let wake = self.wake.clone();
        let clock = || chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
        let started_at = self.started_at.unwrap_or_else(clock);
        let times = Mutex::new((started_at, started_at));
        move |db| {
            let now = clock();
            let since = {
                let mut times = times.lock().unwrap();
                if now - times.1 > WAKE_GAP {
                    times.0 = now;
                    if let Some(wake) = &wake {
                        let _ = wake.try_send(String::new());
                    }
                }
                times.1 = now;
                times.0
            };
            if now - since >= LIMIT {
                return true;
            }
            let Ok(peers) = strings(db, "SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1", &[], 1) else {
                return false;
            };
            if peers.is_empty() {
                return true;
            }
            let main = if prefer_main {
                strings(db, "SELECT coalesce((SELECT nullif(value,node_id) FROM mesh_settings WHERE key='main_node'),'') FROM local_node WHERE id=1", &[], 1)
                    .ok().and_then(|mut rows| rows.pop()).and_then(|mut row| row.pop())
            } else {
                Some(String::new())
            };
            let Some(main) = main else { return false };
            let view = contacts.lock().unwrap();
            peers.iter()
                .filter(|row| main.is_empty() || row[0] == main)
                .any(|row| {
                    view.get(&row[0])
                        .and_then(|contact| contact.get("last_sync"))
                        .and_then(Value::as_str)
                        .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                        .is_some_and(|at| at > since)
                })
        }
    }

    pub(super) fn usage_coverage(&self, node: &str) -> Value {
        let view = self.contacts.lock().unwrap();
        let contact = view.get(node);
        let last = contact.and_then(|contact| contact.get("last_sync"));
        let state = match contact {
            Some(contact) if contact["reachable"] != true => "offline",
            Some(contact) if contact["error"].as_str().is_some_and(|s| !s.is_empty()) => "stale",
            _ if last.is_some() => "current",
            _ => "pending",
        };
        let mut row = json!({"node_id":node,"state":state});
        if let Some(last) = last { row["last_sync"] = last.clone(); }
        row
    }

    // nodeContact: a peer is reachable while its last state pull answered within 90 seconds.
    pub(in crate::gateway) fn contact(&self, node: &str, local: &str) -> (bool, Option<chrono::DateTime<chrono::Utc>>) {
        if node == local {
            return (true, None);
        }
        let view = self.contacts.lock().unwrap();
        let Some(contact) = view.get(node) else {
            return (false, None);
        };
        let time = |key: &str| contact.get(key).and_then(Value::as_str).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.to_utc());
        let reachable = contact["reachable"] == true;
        let at = time("at");
        let last = time("last_sync").or(at.filter(|_| reachable && contact.get("error").is_none()));
        let fresh = at.is_some_and(|at| chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).signed_duration_since(at) < chrono::Duration::seconds(90));
        (reachable && fresh, last)
    }
}

fn peer<'a>(db: &mut Handle, call: &'a Call) -> Result<&'a str, Failure> {
    let denied = (403, "replication requires enrollment on both machines");
    let identity = call.peer.as_ref().ok_or(denied)?;
    if !mesh::enrolled(db, &identity.node)? {
        return Err(denied);
    }
    Ok(&identity.node)
}
pub(super) fn sync(g: &mut Gateway, req: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let id = peer(g.db, call)?;
    if req.method() == &Method::Post {
        main::release(g.db, req)
    } else {
        log::serve(g, id, call)
    }
}
pub(super) fn peers(g: &mut Gateway, req: &mut Request, call: &Call) -> Result<Reply, Failure> {
    if req.method() == &Method::Get {
        let mut peers = Vec::new();
        bound_rows(
            g.db,
            DB_PREPARE,
            b"SELECT node_id,mesh FROM registry_peers WHERE removed=0 ORDER BY node_id",
            &[],
            2,
            |row| {
                peers.push(json!({"node":db_string(row)?,"mesh":take_integer(row)?!=0}));
                Ok(())
            },
        )
        .map_err(|_| UNAVAILABLE)?;
        let mut contacts = g.replication.contacts.lock().unwrap();
        contacts.retain(|name, _| peers.iter().any(|entry| entry["node"] == *name));
        return Ok(json_response(
            json!({"peers":peers,"contacts":*contacts}).to_string(),
        ));
    }
    let remove = req.method() == &Method::Delete;
    let id = if remove {
        call.param("peer")?
    } else {
        #[derive(Deserialize)]
        struct Body {
            peer: String,
        }
        serde_json::from_reader::<_, Body>(req.as_reader().take(BODY_LIMIT))
            .map_err(|_| (400, "invalid request"))?
            .peer
    };
    if id.is_empty()
        || id.len() > 128
        || matches!(id.as_str(), "." | "..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        return Err((400, "invalid peer identity"));
    }
    if call.route.pattern.ends_with("/sync") {
        if !mesh::enrolled(g.db, &id)? {
            return Err((400, "state peer is not enrolled for mesh sync"));
        }
        g.replication
            .wake
            .as_ref()
            .ok_or(UNAVAILABLE)?
            .try_send(id)
            .map_err(|_| (503, "state sync busy"))?;
        return Ok(json_response(json!({"synced":true}).to_string()));
    }
    if !remove && mesh::resolve(g.db)(&id).is_none() {
        return Err((400, "choose an allowed Tailscale peer"));
    }
    transaction(g.db, true, |db| {
        if integer_query(
            db,
            b"SELECT 1 FROM sqlite_schema WHERE name='local_vault_authority' AND type='table'",
            &[],
        )
        .map_err(|_| UNAVAILABLE)?
        .is_some()
        {
            return Err((503, "vault authority unavailable"));
        }
        exec(
            db,
            &[
                b"INSERT INTO registry_peers(node_id,mesh,removed)
                    VALUES (?,?,?) ON CONFLICT(node_id) DO UPDATE SET mesh=excluded.mesh,removed=excluded.removed",
                &text_param(&id),
                &integer((!remove).into()),
                &integer(remove.into()),
            ],
        )
    })?;
    if let Some(wake) = &g.replication.wake {
        let _ = wake.try_send(id.clone());
    }
    if remove {
        g.replication.contacts.lock().unwrap().remove(&id);
        Ok(json_response(json!({"removed":true}).to_string()))
    } else {
        Ok(json_response(json!({"enrolled":true}).to_string()))
    }
}
pub(super) fn events(g: &mut Gateway, mut request: Request, call: &Call) {
    let id = match peer(g.db, call) {
        Ok(id) => id.to_owned(),
        Err(e) => return call.finish(request, Err(e)),
    };
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.replication.streams, 32) else {
        return call.finish(request, Err((503, "too many streams")));
    };
    let logs = g.logs.hook.logs.clone();
    std::thread::spawn(move || {
        let _slot = slot;
        let Ok(mut db) = connection() else {
            failure(&logs, "gateway.state_peer", "open event stream");
            return;
        };
        use std::io::Write;
        let (disconnected, connection) = std::sync::mpsc::channel();
        let notify = disconnected.clone();
        let _disconnect = http::watch_disconnect(&mut request, &logs, move || {
            let _ = notify.send(());
        });
        let reply = add(
            Response::from_data(Vec::new()).with_chunked_threshold(0),
            "Content-Type",
            "text/event-stream",
        );
        let version = request.http_version().clone();
        let (mut trace, raw) = request.into_upgrade();
        let mut out = raw.into_writer();
        // Flush each SSE frame immediately, as in the worker conversation stream.
        if trace
            .prepare(secure_headers(reply, true))
            .raw_print(&mut out, version, &[], true, None)
            .and_then(|_| out.flush())
            .is_err()
        {
            return;
        }
        let mut version = None;
        let mut sent = Instant::now();
        while mesh::enrolled(&mut db, &id) == Ok(true) {
            let Ok(next) = scalar(&mut db, "PRAGMA data_version", &[]) else {
                failure(&logs, "gateway.state_peer", "read state version");
                return;
            };
            let frame = if version != Some(next) {
                version = Some(next);
                "event: state\ndata: {\"topic\":\"state\"}\n\n"
            } else if sent.elapsed() >= Duration::from_secs(15) {
                ": ping\n\n"
            } else {
                ""
            };
            if !frame.is_empty() {
                if write!(out, "{:x}\r\n{frame}\r\n", frame.len())
                    .and_then(|_| out.flush())
                    .is_err()
                {
                    return;
                }
                trace.response_bytes += frame.len() as u64;
                sent = Instant::now();
            }
            if connection.recv_timeout(Duration::from_secs(1)).is_ok() {
                return;
            }
        }
        let _ = out.write_all(b"0\r\n\r\n");
    });
}

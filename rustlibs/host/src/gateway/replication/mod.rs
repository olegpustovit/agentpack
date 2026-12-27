//! The host transports Go-compatible log pages. ap_db owns the write transaction,
//! clocks, conflict decisions, trigger capture and replay visibility.
mod apply;
mod log;
pub(crate) mod migrations;
mod trim;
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

#[derive(Clone, Default)]
pub(super) struct Replication {
    log: Option<mpsc::SyncSender<log::Job>>,
    pub(super) moves: moves::Moves,
    contacts: Contacts,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    wake: Option<Arc<mpsc::SyncSender<Wake>>>,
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

enum Wake {
    Peer(String),
    Effects,
}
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
    events: super::events::Hub,
) -> Result<Replication, String> {
    let mut replication = Replication::default();
    if !managed {
        return Ok(replication);
    }
    replication.log = Some(log::start(home.to_owned())?);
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
    let wake = Arc::new(wake);
    let signal = Arc::downgrade(&wake);
    replication.wake = Some(wake);
    let contacts = replication.contacts.clone();
    let moves = replication.moves.clone();
    let home = home.to_owned();
    let logs = logs.hook.logs.clone();
    std::thread::Builder::new()
        .name("gateway.state_sync".into())
        .spawn(move || background(&home, rx, signal, contacts, moves, logs, sender, events))
        .map_err(|e| e.to_string())?;
    Ok(replication)
}
fn background(
    home: &Path,
    rx: mpsc::Receiver<Wake>,
    signal: std::sync::Weak<mpsc::SyncSender<Wake>>,
    contacts: Contacts,
    moves: moves::Moves,
    logs: Arc<Runtime>,
    sender: mesh::Sender,
    events: super::events::Hub,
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
    // Peers check in first, and a release rolled back right after start finds its log whole.
    let mut trim_at = cache_at + Duration::from_secs(900);
    let mut expire_at = cache_at + Duration::from_secs(300);
    let mut trimming = None::<std::thread::JoinHandle<()>>;
    let mut expiry = None::<std::thread::JoinHandle<()>>;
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
                let events = events.clone();
                let signal = signal.clone();
                match std::thread::Builder::new()
                    .name("gateway.state_peer".into())
                    .spawn(move || state_peer(&node, pulls, contacts, effects, signal, diagnostics, sender, events))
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
            // Retries what a global package still lacks, without waiting for its file to change.
            super::projects::global::fetch_pins(&mut db, home);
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
        if trim_at <= Instant::now() && trimming.as_ref().is_none_or(|thread| thread.is_finished()) {
            trim_at = Instant::now() + Duration::from_secs(3600);
            trimming = pass(&logs, "gateway.sync_trim", "trim pass failed", |db| trim::run(db, state::now_ms()?));
        }
        if expire_at <= Instant::now() && expiry.as_ref().is_none_or(|thread| thread.is_finished()) {
            expire_at = Instant::now() + Duration::from_secs(3600);
            let home = home.to_owned();
            expiry = pass(&logs, "gateway.expire_output", "delete old tool output", move |db| {
                let now = state::now_ms().unwrap_or_default().saturating_mul(1_000_000);
                crate::gateway::worker::conversation::blobs::expire(db, &home, now).map_err(|error| error.to_string())
            });
        }
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Wake::Peer(id)) => requested = Some(id),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(Wake::Effects) | Err(mpsc::RecvTimeoutError::Timeout) => requested = None,
        }
    }
}
// Trim and expiry take hours over an old database and pause between writes (`state::give_way`,
// which also checkpoints for them): each gets its own thread and connection.
fn pass(
    logs: &Arc<Runtime>,
    event: &'static str,
    message: &'static str,
    body: impl FnOnce(&mut Handle) -> Result<(), String> + Send + 'static,
) -> Option<std::thread::JoinHandle<()>> {
    let pass_logs = logs.clone();
    std::thread::Builder::new()
        .name(event.into())
        .spawn(move || {
            let passed = connection().and_then(|mut db| {
                execute(&mut db, DB_EXEC, &[b"PRAGMA wal_autocheckpoint=0"])?;
                body(&mut db)
            });
            if passed.is_err() {
                failure(&pass_logs, event, message)
            }
        })
        .map_err(|_| failure(logs, event, "start the pass"))
        .ok()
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
                if let Err((_, message)) = super::projects::package_edit::reload(g, Some(definition)) {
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
    signal: std::sync::Weak<mpsc::SyncSender<Wake>>,
    logs: Arc<Runtime>,
    sender: mesh::Sender,
    events: super::events::Hub,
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
        let mut changed = HashSet::new();
        // The first pull of a peer that was away can bring many pages.
        let away = contacts.lock().unwrap().get(peer).is_none_or(|contact| contact["reachable"] != true);
        let mut catching_up = None;
        let result = mesh::resolve(&mut db)(peer)
            .ok_or_else(|| "peer is offline".to_string())
            .and_then(|addr| {
                let deadline = Instant::now() + Duration::from_secs(60);
                log::pull(&mut db, peer, &mut changed, |path| {
                    if Instant::now() > deadline {
                        return Err("peer pull timed out".into());
                    }
                    let mut response = client
                        .get(format!("http://{addr}{path}"))
                        .call()
                        .map_err(|_| "peer is unreachable")?;
                    if away && response.status() == 200 && catching_up.is_none() {
                        catching_up = Some(events.catch_up());
                    }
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
        drop(catching_up);
        if !changed.is_empty() {
            if let Some(home) = crate::libraries::agentpack_home() {
                if changed.iter().any(|table| table.starts_with("registry_") || table == "project_packs") {
                    reconcile_projects(&mut db, &home, &sender, &logs);
                    super::projects::global::fetch_pins(&mut db, &home);
                }
                if let Err((_, message)) = super::credentials::mcp::write_index(&mut db, &home) {
                    failure(&logs, "gateway.mcp_index", message);
                }
            }
            let credentials = changed.contains("agent_credentials");
            let tell = changed.contains("crew_wake_runs");
            if credentials || tell {
                sender.post(Box::new(move |g, _| {
                    if credentials {
                        g.credentials.agents.forget();
                        if let Some(wake) = &g.credentials.agents.wake {
                            let _ = wake.try_send(());
                        }
                    }
                    if tell {
                        g.crew_relay.notify();
                    }
                }));
            }
            effects.store(true, Ordering::Release);
            if let Some(wake) = signal.upgrade() {
                let _ = wake.try_send(Wake::Effects);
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
            Ok((version, rejected)) => {
                if rejected > 0 {
                    failure(&logs, "state.sync", "replicated change quarantined")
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
        let nodes = prior.is_some_and(|p| p["reachable"] == true) != (contact["reachable"] == true);
        let replication = prior.is_none_or(|p| ["reachable", "error", "needs_update", "needs_trust", "schema_version", "lag"].iter().any(|key| p[*key] != contact[*key]));
        view.insert(peer.to_owned(), contact);
        drop(view);
        if nodes || replication {
            sender.post(Box::new(move |g, _| {
                if nodes {
                    g.events.emit(super::events::Message::topic("nodes"));
                }
                if replication {
                    g.events.emit(super::events::Message::topic("replication"));
                }
            }));
        }

        if matches!(
            rx.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            break;
        }
    }
}
// One peer synced within half a minute, and every other one was at least tried: one that is online may know more.
fn heard_lately(peers: &[Vec<String>], contacts: &HashMap<String, Value>, now: chrono::DateTime<chrono::Utc>) -> bool {
    let within = |peer: &str, key: &str, seconds| {
        contacts.get(peer).and_then(|contact| contact[key].as_str())
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .is_some_and(|at| now - at.to_utc() < chrono::TimeDelta::seconds(seconds))
    };
    peers.is_empty()
        || peers.iter().any(|peer| within(&peer[0], "last_sync", 30)) && peers.iter().all(|peer| within(&peer[0], "at", 120))
}

impl Replication {
    pub(super) fn wake_peer(&self, node: String) {
        if let Some(wake) = &self.wake {
            let _ = wake.try_send(Wake::Peer(node));
        }
    }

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
                        let _ = wake.try_send(Wake::Peer(String::new()));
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

    /// Whether this machine may renew a rotating sign-in now. Taking over from another machine has no time limit after
    /// which it goes ahead anyway: without a recent sync the token here may be one that was already spent.
    pub(super) fn settled(&self) -> super::credentials::agent_sync::SettledCheck {
        let caught_up = self.caught_up(false);
        let contacts = self.contacts.clone();
        Arc::new(move |db| super::credentials::agent_sync::Settled {
            renewer: caught_up(db),
            takeover: strings(db, "SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1", &[], 1)
                .is_ok_and(|peers| heard_lately(&peers, &contacts.lock().unwrap(), std::time::SystemTime::now().into())),
        })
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
    peer(g.db, call)?;
    main::release(g.db, req)
}
pub(super) fn sync_log(g: &mut Gateway, request: Request, call: &Call) {
    match peer(g.db, call) {
        Ok(id) => log::dispatch(g, request, call, id.to_owned()),
        Err(failure) => call.finish(request, Err(failure)),
    }
}
pub(super) fn removed_peers(g: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    let rows = strings(
        g.db,
        "SELECT p.node_id,coalesce(nullif(n.name,''),p.node_id) FROM registry_peers p
         LEFT JOIN mesh_nodes n ON n.node_id=p.node_id WHERE p.removed=1 ORDER BY 2,p.node_id",
        &[],
        2,
    ).map_err(|_| UNAVAILABLE)?;
    let resolve = mesh::resolve(g.db);
    let removed = rows.iter().map(|row| json!({
        "id":row[0], "name":row[1], "online":resolve(&row[0]).is_some(),
    })).collect::<Vec<_>>();
    Ok(json_response(json!(removed).to_string()))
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
            .try_send(Wake::Peer(id))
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
        let _ = wake.try_send(Wake::Peer(id.clone()));
    }
    if remove {
        g.replication.contacts.lock().unwrap().remove(&id);
        Ok(json_response(json!({"removed":true}).to_string()))
    } else {
        Ok(json_response(json!({"enrolled":true}).to_string()))
    }
}
pub(super) fn events(g: &mut Gateway, request: Request, call: &Call) {
    if let Err(failure) = peer(g.db, call) {
        return call.finish(request, Err(failure));
    }
    super::events::serve(g, request, call);
}

#[test]
fn a_late_renewal_is_taken_over_only_with_fresh_news_from_the_mesh() {
    let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now());
    let ago = |seconds| (now - chrono::TimeDelta::seconds(seconds)).to_rfc3339();
    let peers = vec![vec!["main".to_owned()], vec!["laptop".to_owned()]];
    let ready = |main: Value, laptop: Value| {
        heard_lately(&peers, &HashMap::from([("main".to_owned(), main), ("laptop".to_owned(), laptop)]), now)
    };
    // Just woke: everything it knows is from before it slept.
    assert!(!ready(json!({"at":ago(900),"last_sync":ago(900)}), json!({"at":ago(900),"last_sync":ago(900)})));
    // Awake but cut off, for however long.
    assert!(!ready(json!({"at":ago(2),"last_sync":ago(900),"error":"peer is unreachable"}), json!({"at":ago(2),"error":"peer is offline"})));
    // One answered, but the machine that may have renewed it was not asked yet.
    assert!(!ready(json!({"at":ago(900),"last_sync":ago(900)}), json!({"at":ago(2),"last_sync":ago(2)})));
    // The usual renewer is really away.
    assert!(ready(json!({"at":ago(20),"last_sync":ago(900),"error":"peer is offline"}), json!({"at":ago(2),"last_sync":ago(2)})));
    assert!(!heard_lately(&peers, &HashMap::new(), now));
    assert!(heard_lately(&[], &HashMap::new(), now));
}

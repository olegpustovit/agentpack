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
    wake: Option<mpsc::SyncSender<String>>,
    streams: Arc<std::sync::atomic::AtomicUsize>,
}

mod archive;
pub(super) mod cache;
pub(crate) mod main;
pub(super) mod moves;

use crate::state::obs::{self, runtime::Runtime};
pub(super) use log::restore;
use std::{
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
type Contacts = Arc<Mutex<HashMap<String, Value>>>;
fn failure(logs: &Runtime, name: &str, message: &str) {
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
) -> Result<Replication, String> {
    let mut replication = Replication::default();
    if !managed {
        return Ok(replication);
    }
    let name = hostname::get().map_err(|e| e.to_string())?;
    execute(db,DB_EXEC,&[b"INSERT INTO mesh_nodes(node_id,name,site_id,schema_version,app_version,updated_at) SELECT node_id,?,(SELECT site FROM sync_meta),?,?,? FROM local_node WHERE id=1 ON CONFLICT(node_id) DO UPDATE SET name=excluded.name,site_id=excluded.site_id,schema_version=excluded.schema_version,app_version=excluded.app_version,updated_at=excluded.updated_at WHERE name IS NOT excluded.name OR site_id IS NOT excluded.site_id OR schema_version IS NOT excluded.schema_version OR app_version IS NOT excluded.app_version",&text_param(&name.to_string_lossy()),&integer(SCHEMA),&text_param(crate::VERSION),&integer(state::now_ms()?)])?;
    let (wake, rx) = mpsc::sync_channel(64);
    replication.wake = Some(wake);
    let contacts = replication.contacts.clone();
    let home = home.to_owned();
    let logs = logs.hook.logs.clone();
    std::thread::Builder::new()
        .name("gateway.state_sync".into())
        .spawn(move || background(&home, rx, contacts, logs))
        .map_err(|e| e.to_string())?;
    Ok(replication)
}
fn background(home: &Path, rx: mpsc::Receiver<String>, contacts: Contacts, logs: Arc<Runtime>) {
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
    let mut next = Instant::now();
    let mut cache_at = next;
    let mut archive_at = next;
    let mut requested = None;
    loop {
        if cache_at <= Instant::now() {
            cache_at = Instant::now() + Duration::from_secs(600);
            if cache::advertise(&mut db, home).is_err() {
                failure(&logs, "gateway.content_locations", "verify cache locations")
            }
        }
        if archive_at <= Instant::now() {
            archive_at = Instant::now() + Duration::from_secs(3600);
            if archive::run(&mut db, home).is_err() {
                failure(&logs, "gateway.archive", "archive pass failed")
            }
        }
        let peers = if let Some(id) = requested.take() {
            vec![vec![id]]
        } else {
            next = Instant::now() + Duration::from_secs(5);
            strings(
                &mut db,
                "SELECT node_id FROM registry_peers WHERE removed=0 AND mesh=1",
                &[],
                1,
            )
            .unwrap_or_else(|_| {
                failure(&logs, "gateway.state_sync", "list peers");
                Vec::new()
            })
        };
        if !peers.is_empty() {
            let target = mesh::resolve(&mut db);
            for row in peers {
                let peer = &row[0];
                if mesh::enrolled(&mut db, peer) != Ok(true) {
                    continue;
                }
                let result = target(peer)
                    .ok_or_else(|| "peer is offline".to_string())
                    .and_then(|addr| {
                        let client = lifecycle::local_client(Duration::from_secs(15));
                        log::pull(&mut db, |path| {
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
                let now = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
                    .to_rfc3339();
                let mut contacts = contacts.lock().unwrap();
                let prior = contacts.get(peer);
                let contact = match result {
                    Ok((version, tables, rejected)) => {
                        if rejected > 0 {
                            failure(&logs, "state.sync", "replicated change quarantined")
                        }
                        if tables.contains("archive_edits")
                            || tables.contains("mesh_settings")
                            || tables.contains("archive_event_clocks")
                        {
                            archive_at = Instant::now();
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
                contacts.insert(peer.clone(), contact);
            }
        }
        match rx.recv_timeout(
            next.min(archive_at)
                .saturating_duration_since(Instant::now()),
        ) {
            Ok(peer) => requested = Some(peer),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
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
        exec(db,&[b"INSERT INTO registry_peers(node_id,mesh,removed) VALUES (?,?,?) ON CONFLICT(node_id) DO UPDATE SET mesh=excluded.mesh,removed=excluded.removed",&text_param(&id),&integer((!remove).into()),&integer(remove.into())])
    })?;
    if remove {
        g.replication.contacts.lock().unwrap().remove(&id);
        Ok(json_response(json!({"removed":true}).to_string()))
    } else {
        Ok(json_response(json!({"enrolled":true}).to_string()))
    }
}
pub(super) fn events(g: &mut Gateway, request: Request, call: &Call) {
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
        let mut version = 0;
        let mut last = Instant::now();
        let mut data = Cursor::new(b": connected\n\n".to_vec());
        struct Stream<F>(F);
        impl<F: FnMut(&mut [u8]) -> std::io::Result<usize>> Read for Stream<F> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                (self.0)(buf)
            }
        }
        let reader = Stream(move |buf: &mut [u8]| loop {
            let n = data.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            std::thread::sleep(Duration::from_secs(1));
            if mesh::enrolled(&mut db, &id) != Ok(true) {
                return Ok(0);
            }
            let next =
                scalar(&mut db, "PRAGMA data_version", &[]).map_err(std::io::Error::other)?;
            if next != version {
                version = next;
                data = Cursor::new(b"event: state\ndata: {\"topic\":\"state\"}\n\n".to_vec());
            } else if last.elapsed() >= Duration::from_secs(15) {
                data = Cursor::new(b": ping\n\n".to_vec());
                last = Instant::now();
            }
        });
        let response = Response::new(
            StatusCode(200),
            vec![
                Header::from_bytes("Content-Type", "text/event-stream").unwrap(),
                Header::from_bytes("Cache-Control", "no-store").unwrap(),
            ],
            reader,
            None,
            None,
        );
        let _ = request.respond(response);
    });
}

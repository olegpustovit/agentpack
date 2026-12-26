use super::*;
use std::time::{Duration, Instant};
const LIMIT: usize = 4 << 20;
const BUDGET: usize = LIMIT - 1024;
#[derive(Serialize, Deserialize)]
struct Position {
    origin: String,
    seq: i64,
}
#[derive(Serialize, Deserialize, PartialEq)]
struct Transfer {
    id: String,
    size: usize,
    sha256: String,
    version: i64,
}
struct Snapshot {
    expires: Instant,
    transfer: Transfer,
    origin: String,
    bytes: Vec<u8>,
}
type Responder = Box<dyn FnOnce(Request, Result<Reply, Failure>) + Send>;

pub(super) struct Job {
    request: Request,
    respond: Responder,
    query: Vec<(String, String)>,
    peer: String,
}

pub(super) fn start(home: std::path::PathBuf) -> Result<mpsc::SyncSender<Job>, String> {
    let (send, receive) = mpsc::sync_channel::<Job>(64);
    // Own the connection and transfer state here. The watermark must be published monotonically,
    // and a contended SQLite writer or disk flush must never stop the receiver.
    std::thread::Builder::new()
        .name("gateway.sync_log".into())
        .spawn(move || {
            let mut snapshots = HashMap::new();
            let mut db = None;
            while let Ok(Job { request, respond, query, peer }) = receive.recv() {
                if db.is_none() {
                    db = connection().ok();
                }
                let reply = db.as_mut().ok_or(UNAVAILABLE).and_then(|db| {
                    if !mesh::enrolled(db, &peer)? {
                        return Err((403, "replication requires enrollment on both machines"));
                    }
                    serve(db, &mut snapshots, &home, &peer, &query)
                });
                respond(request, reply);
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(send)
}
#[derive(Deserialize)]
struct Page {
    schema: i64,
    site_id: String,
    next: i64,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    positions: Vec<Position>,
    #[serde(default)]
    changes: Vec<Change>,
    transfer: Option<Transfer>,
    #[serde(default)]
    data: String,
    #[serde(default)]
    offset: usize,
}
fn positions(db: &mut Handle) -> Result<Vec<Position>, String> {
    let mut out = Vec::new();
    state::statement_rows(db, 13, b"", 2, |row| {
        out.push(Position {
            origin: B64.encode(take_cell::<16>(row, 4)?),
            seq: take_integer(row)?,
        });
        Ok(())
    })?;
    Ok(out)
}
fn position(db: &mut Handle, origin: &[u8]) -> Result<i64, String> {
    let mut seq = 0;
    bound_rows(db, 14, b"", &[origin], 1, |row| {
        seq = take_integer(row)?;
        Ok(())
    })?;
    Ok(seq)
}
fn sealed(c: &Change) -> bool {
    if !matches!(
        (c.table.as_str(), c.column.as_str()),
        ("agent_credentials", "value")
            | ("git_identities", "secret")
            | ("mcp_credentials", "state")
    ) {
        return false;
    }
    c.value
        .param()
        .and_then(|v| serde_json::from_slice::<Value>(&v[1..]).ok())
        .is_some_and(|v| v.get("seal_format").is_some())
}
struct Rows {
    next: i64,
    bytes: Vec<u8>,
    oversized: bool,
}
fn page(db: &mut Handle, origin: &[u8], after: i64, budget: usize) -> Result<Option<Rows>, String> {
    let mut next = position(db, origin)?;
    if next < after {
        return Ok(None);
    }
    let mut bytes = vec![b'['];
    let mut complete = 1;
    let mut seq = after;
    let mut oversized = false;
    scan_bound_rows(
        db,
        15,
        b"",
        &[origin, &integer(after), NULL, NULL],
        12,
        FRAME,
        |row| {
            let c = Change::read(row)?;
            if seq != c.batch {
                if oversized {
                    return Ok(false);
                }
                complete = bytes.len();
                seq = c.batch;
            }
            if sealed(&c) {
                return Err("sealed history requires a verified reader".into());
            }
            if bytes.len() > 1 {
                bytes.push(b',')
            }
            serde_json::to_writer(&mut bytes, &c).map_err(|e| e.to_string())?;
            bytes.push(b'\n');
            if bytes.len() + 1 > budget {
                if complete > 1 {
                    bytes.truncate(complete);
                    next = seq - 1;
                    return Ok(false);
                }
                oversized = true;
                next = seq;
            }
            Ok(true)
        },
    )?;
    bytes.push(b']');
    Ok(Some(Rows {
        next,
        bytes,
        oversized,
    }))
}
fn watermark(home: &Path) -> Result<i64, String> {
    match std::fs::read_to_string(home.join("state.log.served")) {
        Ok(s) => s
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .ok_or("invalid served replication watermark".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.to_string()),
    }
}
pub(in crate::gateway) fn restore(db: &mut Handle, home: &Path) -> Result<(), String> {
    let seq = watermark(home)?;
    if seq == 0 {
        return Ok(());
    }
    let origin = blob(&decode(&site(db)?)?);
    if position(db, &origin)? >= seq {
        return Ok(());
    }
    atomic(db, |db| {
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO peer_positions(origin,seq) VALUES (?,?)
            ON CONFLICT(origin) DO UPDATE SET seq=max(seq,excluded.seq)",
                &origin,
                &integer(seq),
            ],
        )?;
        execute(
            db,
            DB_EXEC,
            &[
                b"UPDATE sqlite_sequence SET seq=max(seq,?) WHERE name='sync_batches'",
                &integer(seq),
            ],
        )
    })
}
fn reply(v: Value) -> Reply {
    json_response(v.to_string())
}
pub(super) fn dispatch(g: &mut Gateway, request: Request, call: &Call, peer: String) {
    let Some(sender) = g.replication.log.as_ref() else {
        return call.finish(request, Err(UNAVAILABLE));
    };
    let job = Job { request, respond: Box::new(call.responder()), query: call.query.clone(), peer };
    if let Err(failure) = sender.try_send(job) {
        let (job, status) = match failure {
            mpsc::TrySendError::Full(job) => (job, (503, "sync log busy")),
            mpsc::TrySendError::Disconnected(job) => (job, UNAVAILABLE),
        };
        g.logs.hook.fail_msg(status.1);
        call.finish(job.request, Err(status));
    }
}

fn serve(
    db: &mut Handle,
    transfers: &mut HashMap<String, Snapshot>,
    home: &Path,
    peer: &str,
    query: &[(String, String)],
) -> Result<Reply, Failure> {
    let arg = |name| query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    let schema = arg("schema")
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or((400, "invalid schema version"))?;
    if schema != SCHEMA {
        return Ok(reply(json!({"schema":SCHEMA,"site_id":null,"next":0})).with_status_code(409));
    }
    let local = site(db).map_err(|_| UNAVAILABLE)?;
    let mut envelope = json!({"schema":SCHEMA,"site_id":local,"next":0});
    transfers.retain(|_, s| s.expires > Instant::now());
    if let Some(id) = arg("transfer") {
        let item = transfers
            .get(peer)
            .filter(|s| s.transfer.id == id)
            .ok_or((404, "Not Found"))?;
        let offset = arg("offset")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|v| *v < item.bytes.len())
            .ok_or((400, "Bad Request"))?;
        let end = item.bytes.len().min(offset + LIMIT * 3 / 4 - 2048);
        return Ok(reply(
            json!({"schema":SCHEMA,"site_id":local,"origin":item.origin,"next":item.transfer.version,"transfer":item.transfer,"data":B64.encode(&item.bytes[offset..end]),"offset":end}),
        ));
    }
    let Some(raw) = arg("origin") else {
        if arg("after").is_some() || arg("max_bytes").is_some() {
            return Err((400, "origin required"));
        }
        envelope["positions"] = json!(positions(db).map_err(|_| UNAVAILABLE)?);
        return Ok(reply(envelope));
    };
    let invalid = (400, "invalid sync origin or cursor");
    let origin = unhex(raw).map_err(|_| invalid)?;
    if origin.len() != 16 {
        return Err(invalid);
    }
    let after = arg("after")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| *n >= 0)
        .ok_or(invalid)?;
    let budget = arg("max_bytes")
        .map(str::parse::<usize>)
        .transpose()
        .map_err(|_| (400, "invalid sync page limit"))?
        .unwrap_or(BUDGET);
    if !(2..=BUDGET).contains(&budget) {
        return Err((400, "invalid sync page limit"));
    }
    let source = B64.encode(&origin);
    let param = blob(&origin);
    envelope["origin"] = json!(source);
    let result = (|| {
        execute(db, DB_EXEC, &[b"BEGIN"])?;
        let rows = page(db, &param, after, budget);
        execute(db, DB_EXEC, &[b"ROLLBACK"])?;
        let rows = rows?;
        if rows.is_some()
            && after > 0
            && scalar(
                db,
                "SELECT coalesce((SELECT seq FROM sync_peer_acks WHERE peer=? AND origin=?),0)",
                &[&text_param(peer), &param],
            )? < after
        {
            atomic(db, |db| execute(db, 46, &[b"", &text_param(peer), &param, &integer(after)]))?;
        }
        Ok::<_, String>(rows)
    })()
    .map_err(|e| {
        if e.starts_with("sealed") {
            (403, "peer has no matching sealed history reader")
        } else {
            UNAVAILABLE
        }
    })?;
    let Some(rows) = result else {
        envelope["reset"] = json!(true);
        envelope["next"] = json!(after);
        return Ok(reply(envelope).with_status_code(409));
    };
    if local == source && rows.next > watermark(home).map_err(|_| UNAVAILABLE)? {
        lifecycle::publish_private(
            &home.join("state.log.served"),
            rows.next.to_string().as_bytes(),
        )
        .map_err(|_| UNAVAILABLE)?;
    }
    envelope["next"] = json!(rows.next);
    if rows.oversized {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| UNAVAILABLE)?;
        let transfer = Transfer {
            id: hex(&random),
            size: rows.bytes.len(),
            sha256: hex(&Sha256::digest(&rows.bytes)),
            version: rows.next,
        };
        envelope["transfer"] = json!(transfer);
        transfers.insert(
            peer.into(),
            Snapshot {
                expires: Instant::now() + Duration::from_secs(120),
                transfer,
                origin: source,
                bytes: rows.bytes,
            },
        );
        return Ok(reply(envelope));
    }
    envelope["changes"] = serde_json::from_slice(&rows.bytes).map_err(|_| UNAVAILABLE)?;
    Ok(reply(envelope))
}
fn fetch(
    get: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
    query: &str,
) -> Result<Page, String> {
    let bytes = get(&format!("/api/sync/log?schema={SCHEMA}{query}"))?;
    if bytes.len() > LIMIT {
        return Err("oversized state page".into());
    }
    let page: Page = serde_json::from_slice(&bytes).map_err(|_| "invalid state page")?;
    if page.schema != SCHEMA || decode(&page.site_id)?.len() != 16 {
        return Err("peer needs update".into());
    }
    Ok(page)
}
pub(super) fn pull(
    db: &mut Handle,
    peer: &str,
    changed: &mut HashSet<String>,
    mut get: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<(i64, usize), String> {
    let local = site(db)?;
    let index = fetch(&mut get, "")?;
    if index.site_id == local
        || !index.origin.is_empty()
        || !index.changes.is_empty()
        || index.transfer.is_some()
    {
        return Err("invalid peer index".into());
    }
    let mut high = 0;
    let mut rejected = 0;
    for p in index.positions {
        if p.origin == local {
            continue;
        }
        let raw = decode(&p.origin)?;
        if raw.len() != 16 || p.seq < 0 {
            return Err("invalid origin position".into());
        }
        let param = blob(&raw);
        let mut after = position(db, &param)?;
        if p.origin == index.site_id {
            high = p.seq;
            if after > p.seq {
                execute(
                    db,
                    DB_EXEC,
                    &[
                        b"UPDATE peer_positions SET seq=coalesce((SELECT max(seq)
                    FROM sync_batches WHERE origin=?1),0) WHERE origin=?1",
                        &param,
                    ],
                )?;
                after = position(db, &param)?;
            }
        }
        if after > p.seq {
            continue;
        }
        loop {
            let mut page = fetch(&mut get, &format!("&origin={}&after={after}", hex(&raw)))?;
            if page.site_id != index.site_id
                || page.origin != p.origin
                || page.next < after
                || page.next == after && after < p.seq
                || !page.data.is_empty()
                || page.offset != 0
            {
                return Err("invalid peer cursor".into());
            }
            if let Some(t) = page.transfer {
                if t.id.len() != 64
                    || unhex(&t.id).is_err()
                    || t.version != page.next
                    || t.size == 0
                    || !page.changes.is_empty()
                {
                    return Err("invalid transfer descriptor".into());
                }
                let mut body = Vec::new();
                while body.len() < t.size {
                    let part = fetch(
                        &mut get,
                        &format!("&transfer={}&offset={}", t.id, body.len()),
                    )?;
                    if part.site_id != index.site_id
                        || part.origin != p.origin
                        || part.next != page.next
                        || part.transfer.as_ref() != Some(&t)
                        || part.offset <= body.len()
                        || part.offset > t.size
                    {
                        return Err("state transfer changed".into());
                    }
                    body.extend(decode(&part.data)?);
                    if body.len() != part.offset {
                        return Err("invalid transfer offset".into());
                    }
                }
                if hex(&Sha256::digest(&body)) != t.sha256 {
                    return Err("state transfer hash mismatch".into());
                }
                page.changes =
                    serde_json::from_slice(&body).map_err(|_| "invalid state transfer")?;
            }
            if mesh::enrolled(db, peer) != Ok(true) {
                return Err("peer needs trust".into());
            }
            let (tables, count) = apply::page(db, &p.origin, page.next, &page.changes)?;
            changed.extend(tables);
            rejected += count;
            after = page.next;
            if after >= p.seq {
                break;
            }
        }
    }
    Ok((high, rejected))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn copy(source: &mut Handle, target: &mut Handle) -> Result<(), String> {
        let origin = site(source)?;
        let param = blob(&decode(&origin)?);
        let after = position(target, &param)?;
        let rows = page(source, &param, after, BUDGET)?.unwrap();
        let changes: Vec<Change> = serde_json::from_slice(&rows.bytes).unwrap();
        assert_eq!(apply::page(target, &origin, rows.next, &changes)?.1, 0);
        Ok(())
    }
    #[test]
    fn a_copy_derives_counters_that_are_not_logged_per_event() -> Result<(), String> {
        let Some(library) = std::env::var_os("AGENTPACK_RUST_DB") else {
            return Ok(());
        };
        let lib = libraries::open_test_lib(std::path::Path::new(&library), "libap_db")?;
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| state::bootstrap::open(&root.path().join(name), &lib);
        let (mut a, mut b) = (open("a")?, open("b")?);
        execute(&mut a, DB_EXEC, &[b"INSERT INTO sessions(id,node_id,directory,transport) SELECT 'c',node_id,'d','acp' FROM local_node"])?;
        copy(&mut a, &mut b)?;
        let append = |db: &mut Handle, seq: i64, ts: i64| -> Result<(), String> {
            execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
            execute(db, DB_EXEC, &[b"UPDATE sessions SET last_seq=?1,last_event_at=?2*1000000,conversation_state='working' WHERE id='c'", &integer(seq), &integer(ts)])?;
            let body = format!(r#"{{"seq":{seq},"ts":{ts},"kind":"tool_call","payload":{{}}}}"#);
            execute(db, DB_EXEC, &[b"INSERT INTO conversation_events(session_id,seq,body) VALUES ('c',?,?)", &integer(seq), &text_param(&body)])?;
            execute(db, DB_EXEC, &[b"COMMIT"])
        };
        let logged = |db: &mut Handle| scalar(db, "SELECT count(*) FROM sync_log WHERE \"table\"='sessions' AND \"column\" IN ('last_seq','last_event_at') AND op='update'", &[]);
        let counters = |db: &mut Handle| strings(db, "SELECT CAST(last_seq AS TEXT),CAST(last_event_at AS TEXT) FROM sessions WHERE id='c'", &[], 2);
        let start = 6_000_000;
        for seq in 1..=5 {
            append(&mut a, seq, start + seq)?;
        }
        // The first event changed the state, so peers that cannot derive saw the counters then.
        assert_eq!(logged(&mut a)?, 2);
        copy(&mut a, &mut b)?;
        assert_eq!(counters(&mut b)?, counters(&mut a)?);
        append(&mut a, 6, start + 60_000)?;
        assert_eq!(logged(&mut a)?, 4, "a new minute logs them for older peers");
        // A row shortened later reaches the copy, and lowers nothing there.
        execute(&mut a, DB_EXEC, &[br#"UPDATE conversation_events SET body='{"seq":2,"ts":1,"kind":"tool_call","payload":{"short":1}}' WHERE session_id='c' AND seq=2"#])?;
        copy(&mut a, &mut b)?;
        assert_eq!(scalar(&mut b, "SELECT count(*) FROM conversation_events WHERE json_extract(body,'$.payload.short')=1", &[])?, 1);
        assert_eq!(counters(&mut b)?, counters(&mut a)?);
        Ok(())
    }
    #[test]
    #[ignore = "fails once run (skipped silently before 2026-12-21): needs a verified db pin (libs.lock), not just AGENTPACK_RUST_DB"]
    fn move_waits_for_handover() -> Result<(), String> {
        if std::env::var_os("AGENTPACK_RUST_DB").is_none() {
            return Ok(());
        }
        let lib = libraries::load_pinned("db")?;
        let root = tempfile::tempdir().unwrap();
        let open = |name: &str| state::bootstrap::open(&root.path().join(name), &lib);
        let (mut a, mut b, mut relay) = (open("a")?, open("b")?, open("relay")?);
        let b_node = strings(&mut b, "SELECT node_id FROM local_node", &[], 1)?
            .remove(0)
            .remove(0);
        execute(&mut a, DB_EXEC, &[b"INSERT INTO sessions(id,node_id,name,directory) SELECT 'm',node_id,'moving','start'
            FROM local_node"])?;
        copy(&mut a, &mut b)?;
        copy(&mut a, &mut relay)?;
        execute(
            &mut a,
            DB_EXEC,
            &[
                b"UPDATE sessions SET node_id=? WHERE id='m'",
                &text_param(&b_node),
            ],
        )?;
        copy(&mut a, &mut b)?;
        execute(
            &mut b,
            DB_EXEC,
            &[b"UPDATE sessions SET directory='arrived' WHERE id='m'"],
        )?;
        copy(&mut b, &mut relay)?;
        assert_eq!(
            scalar(&mut relay, "SELECT count(*) FROM sync_deferred", &[])?,
            1
        );
        copy(&mut a, &mut relay)?;
        assert_eq!(
            scalar(&mut relay, "SELECT count(*) FROM sync_deferred", &[])?,
            0
        );
        assert_eq!(
            strings(
                &mut relay,
                "SELECT directory FROM sessions WHERE id='m'",
                &[],
                1
            )?[0][0],
            "arrived"
        );
        Ok(())
    }
}

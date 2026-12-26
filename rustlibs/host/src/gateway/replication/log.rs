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
        DB_PREPARE,
        trim::PAGE,
        &[origin, &integer(after)],
        12,
        FRAME,
        |row| {
            let c = Change::read(row)?;
            if c.value.kind == "null" && c.column == "body" && c.table == "conversation_events" {
                return Ok(true);
            }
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
    // An outdated peer counts too: it holds the log until it updates or stays away.
    state::now_ms()
        .and_then(|now| trim::seen(db, peer, now))
        .map_err(|_| UNAVAILABLE)?;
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

    struct Machine {
        db: Handle,
        home: tempfile::TempDir,
        transfers: HashMap<String, Snapshot>,
    }
    impl Machine {
        fn new() -> Option<Self> {
            let path = std::env::var_os("AGENTPACK_RUST_DB")?;
            let lib = libraries::open_test_lib(Path::new(&path), "libap_db").unwrap();
            let home = tempfile::tempdir().unwrap();
            let db = state::bootstrap::open(home.path(), &lib).unwrap();
            let mut machine = Self { db, home, transfers: HashMap::new() };
            machine.run("PRAGMA synchronous=OFF");
            // Every test machine trusts its source under one name.
            machine.run("INSERT INTO registry_peers(node_id,mesh,removed) VALUES ('peer',1,0)");
            Some(machine)
        }
        fn run(&mut self, sql: &str) {
            execute(&mut self.db, DB_EXEC, &[sql.as_bytes()]).unwrap();
        }
        fn count(&mut self, sql: &str) -> i64 {
            scalar(&mut self.db, sql, &[]).unwrap()
        }
        fn session(&mut self, id: &str) {
            self.run(&format!(
                "INSERT INTO sessions(id,node_id,name) SELECT '{id}',node_id,'{id}' FROM local_node"
            ));
        }
        fn event(&mut self, session: &str, seq: i64, text: &str) {
            self.run(&format!(
                r#"INSERT INTO conversation_events(session_id,seq,body) VALUES ('{session}',{seq},'{{"seq":{seq},"text":"{text}"}}')
                   ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body"#
            ));
            // An owner counts each event it writes; copies derive the same number.
            self.run(&format!("UPDATE sessions SET last_seq=max(last_seq,{seq}) WHERE id='{session}'"));
        }
        fn trim(&mut self) {
            for p in positions(&mut self.db).unwrap() {
                let origin = blob(&decode(&p.origin).unwrap());
                trim::compact(&mut self.db, &origin, 0, p.seq).unwrap();
            }
        }
        /// Every replicated row, as the person would see it.
        fn rows(&mut self) -> Vec<String> {
            let tables = strings(
                &mut self.db,
                "SELECT tbl_name FROM sqlite_schema WHERE type='trigger'
                 AND name GLOB 'sync_capture_*_insert' ORDER BY 1",
                &[],
                1,
            )
            .unwrap();
            let mut rows = Vec::new();
            for table in tables {
                let table = &table[0];
                let columns = strings(
                    &mut self.db,
                    "SELECT name FROM pragma_table_info(?) ORDER BY cid",
                    &[&text_param(table)],
                    1,
                )
                .unwrap();
                let values = columns.iter().map(|c| format!("quote(\"{}\")", c[0])).collect::<Vec<_>>();
                let sql = format!(r#"SELECT '{table}|'||{} FROM "{table}" ORDER BY 1"#, values.join("||'|'||"));
                rows.extend(strings(&mut self.db, &sql, &[], 1).unwrap().into_iter().map(|mut r| r.remove(0)));
            }
            rows
        }
    }
    /// `target` pulls from `source` over the real pages; the line drops after `calls` requests.
    /// Returns what it asked for, each with the number of changes in the answer.
    fn sync(source: &mut Machine, target: &mut Machine, mut calls: usize) -> Result<Vec<(String, usize)>, String> {
        let mut asked = Vec::new();
        let (_, rejected) = pull(&mut target.db, "peer", &mut HashSet::new(), |path| {
            calls = calls.checked_sub(1).ok_or("line dropped")?;
            let query = url::form_urlencoded::parse(path.split_once('?').unwrap().1.as_bytes())
                .into_owned()
                .collect::<Vec<_>>();
            let reply = serve(&mut source.db, &mut source.transfers, source.home.path(), "peer", &query)
                .map_err(|e| e.1.to_owned())?;
            let mut body = Vec::new();
            reply.into_reader().read_to_end(&mut body).map_err(|e| e.to_string())?;
            let changes = serde_json::from_slice::<Page>(&body).map_err(|e| e.to_string())?.changes.len();
            asked.push((path.to_owned(), changes));
            Ok(body)
        })?;
        assert_eq!(rejected, 0);
        Ok(asked)
    }
    fn history(m: &mut Machine) {
        m.session("kept");
        m.session("gone");
        for title in ["first", "second", "third"] {
            m.run(&format!("UPDATE sessions SET title='{title}' WHERE id='kept'"));
        }
        m.event("kept", 1, "draft");
        m.event("kept", 1, "final");
        m.event("kept", 2, "reply");
        m.event("gone", 1, "secret");
        m.run("DELETE FROM conversation_events WHERE session_id='gone'");
        m.run("DELETE FROM sessions WHERE id='gone'");
    }

    #[test]
    fn new_machine_replays_a_trimmed_log() {
        let (Some(mut a), Some(mut b)) = (Machine::new(), Machine::new()) else { return };
        history(&mut a);
        let before = a.count("SELECT count(*) FROM sync_log");
        a.trim();
        assert!(a.count("SELECT count(*) FROM sync_log") < before);
        assert_eq!(a.count(r#"SELECT count(*) FROM sync_log WHERE "table"='conversation_events' AND value IS NOT NULL"#), 0);
        assert_eq!(a.count(r#"SELECT count(*) FROM sync_log WHERE "column"='title' AND value<>''"#), 1);
        sync(&mut a, &mut b, 100).unwrap();
        assert_eq!(b.rows(), a.rows());
        assert_eq!(b.count("SELECT count(*) FROM sessions WHERE id='gone'"), 0);
        assert_eq!(b.count("SELECT count(*) FROM conversation_events"), 2);
        // Rewritten after it was trimmed, as expiring old output does: the old row serves nothing.
        a.event("kept", 2, "shortened");
        sync(&mut a, &mut b, 100).unwrap();
        assert_eq!(b.rows(), a.rows());
    }

    #[test]
    fn returning_machine_keeps_its_unsent_changes() {
        let (Some(mut a), Some(mut b)) = (Machine::new(), Machine::new()) else { return };
        history(&mut a);
        a.session("doomed");
        sync(&mut a, &mut b, 100).unwrap();
        b.session("unsent");
        b.event("unsent", 1, "written offline");
        b.run("UPDATE sessions SET name='renamed offline' WHERE id='kept'");
        a.run("UPDATE sessions SET title='while away' WHERE id='kept'");
        a.event("kept", 2, "edited while away");
        a.run("DELETE FROM sessions WHERE id='doomed'");
        a.trim();
        sync(&mut a, &mut b, 100).unwrap();
        b.trim();
        sync(&mut b, &mut a, 100).unwrap();
        assert_eq!(a.rows(), b.rows());
        for m in [&mut a, &mut b] {
            assert_eq!(m.count("SELECT count(*) FROM conversation_events WHERE session_id='unsent'"), 1);
            assert_eq!(m.count("SELECT count(*) FROM sessions WHERE name='renamed offline' AND title='while away'"), 1);
            assert_eq!(m.count("SELECT count(*) FROM sessions WHERE id IN ('gone','doomed')"), 0);
        }
    }

    /// A new `target` must end on `source`'s own position although the newest batch and one in the
    /// middle hand it nothing, and then have nothing left to ask for.
    fn reaches_the_head(source: &mut Machine, target: &mut Machine, rows_in_newest: i64) {
        let origin = decode(&site(&mut source.db).unwrap()).unwrap();
        let param = blob(&origin);
        let head = position(&mut source.db, &param).unwrap();
        let empty = "SELECT count(*) FROM sync_batches b WHERE b.origin=(SELECT site FROM sync_meta)
            AND NOT EXISTS(SELECT 1 FROM sync_log l WHERE l.batch=b.id)";
        assert_eq!(source.count(&format!("SELECT count(*) FROM sync_log WHERE batch=(SELECT id FROM sync_batches
            WHERE origin=(SELECT site FROM sync_meta) AND seq={head})")), rows_in_newest);
        assert!(source.count(&format!("{empty} AND b.seq<{head}")) > 0, "no batch in the middle is empty");
        sync(source, target, 100).unwrap();
        assert_eq!(position(&mut target.db, &param).unwrap(), head);
        assert_eq!(target.rows(), source.rows());
        // The index, then one request per origin from its head with nothing in the answer.
        let again = sync(source, target, 100).unwrap();
        assert_eq!(again.len(), positions(&mut source.db).unwrap().len() + 1);
        assert!(again.iter().all(|(_, changes)| *changes == 0), "{again:?}");
        let from_head = format!("&origin={}&after={head}", hex(&origin));
        assert!(again.iter().any(|(path, _)| path.ends_with(&from_head)), "{again:?}");
        let acked = "SELECT seq FROM sync_peer_acks WHERE peer='peer' AND origin=?";
        assert_eq!(scalar(&mut source.db, acked, &[&param]).unwrap(), head);
    }

    #[test]
    fn a_receiver_reaches_the_head_past_batches_trimmed_away() {
        let (Some(mut a), Some(mut b), Some(mut early), Some(mut late)) =
            (Machine::new(), Machine::new(), Machine::new(), Machine::new())
        else {
            return;
        };
        a.session("s");
        a.run("UPDATE sessions SET title='one' WHERE id='s'");
        a.run("UPDATE sessions SET title='two' WHERE id='s'");
        // Another machine replaces all the newest batch wrote, so trimming empties it.
        a.run("UPDATE sessions SET name='mine' WHERE id='s'");
        sync(&mut a, &mut b, 100).unwrap();
        b.run("UPDATE sessions SET name='theirs' WHERE id='s'");
        sync(&mut b, &mut a, 100).unwrap();
        a.trim();
        reaches_the_head(&mut a, &mut early, 0);
        // The newest batch keeps a row that no page carries: its event left without a new batch.
        a.event("s", 1, "gone");
        a.trim();
        a.run("UPDATE sync_meta SET applying=1; DELETE FROM conversation_events; UPDATE sessions SET last_seq=0; UPDATE sync_meta SET applying=0");
        reaches_the_head(&mut a, &mut late, 1);
    }

    /// `cargo build --release -p ap_db`, then run the `ap-host` test binary with
    /// `AGENTPACK_RUST_DB=<that library> trim_lock_time --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: writes a 1 GB database and times every trim transaction"]
    fn trim_lock_time() {
        use std::time::{Duration, Instant};
        let Some(mut m) = Machine::new() else { return };
        for chat in 0..200 {
            m.session(&format!("chat{chat}"));
        }
        // The shape of a real database: about 3.6 log rows a batch, event bodies of a few KB with a
        // long tail, a quarter of the events rewritten later and one batch of 1,200 events.
        let event = |seq: i64| {
            let size = match seq % 100 {
                0 => 200_000,
                1..=9 => 10_000,
                _ => 600,
            };
            format!("'chat{}',{seq},json_object('seq',{seq},'text',hex(zeroblob({})))", seq % 200, size / 2)
        };
        for seq in 1..=150_000_i64 {
            m.run(&format!(
                "BEGIN; INSERT INTO conversation_events(session_id,seq,body) VALUES ({});
                 UPDATE sessions SET last_seq={seq},last_event_at={seq} WHERE id='chat{}'; COMMIT",
                event(seq),
                seq % 200
            ));
            if seq % 4 == 0 {
                m.run(&format!(
                    "UPDATE conversation_events SET body=json_set(body,'$.done',1) WHERE session_id='chat{}' AND seq={seq}",
                    seq % 200
                ));
            }
        }
        m.run("INSERT INTO conversation_events(session_id,seq,body) SELECT 'chat0',200000+key,
               json_object('seq',200000+key,'text',hex(zeroblob(1000))) FROM json_each('[' || rtrim(replace(hex(zeroblob(600)),'0','0,'),',') || ']')");
        m.run("INSERT INTO sync_peer_acks(peer,origin,seq) SELECT 'peer',origin,seq FROM peer_positions");
        // A checkpoint runs after a commit has released the write lock, so it stays out of the timing.
        m.run("PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE)");
        let sizes = "SELECT (SELECT page_count*page_size FROM pragma_page_count(),pragma_page_size())";
        println!(
            "{} MB, {} batches, {} log rows",
            m.count(sizes) >> 20,
            m.count("SELECT count(*) FROM sync_batches"),
            m.count("SELECT count(*) FROM sync_log")
        );
        for (name, sql, parameters) in [
            ("SUPERSEDED", trim::SUPERSEDED.as_bytes(), 3),
            ("DUPLICATED", trim::DUPLICATED.as_bytes(), 3),
            ("PAGE", trim::PAGE, 2),
            ("FLOORS", trim::FLOORS.as_bytes(), 2),
        ] {
            let explain = [b"EXPLAIN QUERY PLAN ".as_slice(), sql].concat();
            println!("{name}:");
            let unused = integer(0);
            bound_rows(&mut m.db, DB_PREPARE, &explain, &vec![unused.as_slice(); parameters], 4, |row| {
                for _ in 0..3 {
                    take_integer(row)?;
                }
                let step = state::db_string(row)?;
                println!("  {step}");
                // `l` and `d` are the log: every access to it must go through an index.
                assert!(!["SCAN l", "SCAN d"].iter().any(|scan| step.starts_with(scan)), "{step}");
                Ok(())
            })
            .unwrap();
        }
        let mut now = state::now_ms().unwrap();
        for pass in ["first pass", "weekly rescan"] {
            let mut times = Vec::new();
            loop {
                let started = Instant::now();
                let more = trim::step(&mut m.db, now, trim::BATCHES).unwrap();
                times.push(started.elapsed());
                m.run("PRAGMA wal_checkpoint(PASSIVE)");
                if !more {
                    break;
                }
            }
            // The 1,200-event batch is the newest, so it falls in the last chunk that does work.
            let last = times[times.len() - 2];
            times.sort_unstable();
            println!(
                "{pass}: {} transactions, median {:?}, p99 {:?}, worst {:?}, the large batch {last:?}, total {:?}",
                times.len(),
                times[times.len() / 2],
                times[times.len() * 99 / 100],
                times[times.len() - 1],
                times.iter().sum::<Duration>()
            );
            println!("  {} log rows left", m.count("SELECT count(*) FROM sync_log"));
            now += 8 * 86_400_000;
        }
    }

    #[test]
    fn interrupted_catch_up_resumes_from_its_cursor() {
        let (Some(mut a), Some(mut b)) = (Machine::new(), Machine::new()) else { return };
        a.session("big");
        for seq in 1..=4 {
            a.run(&format!("INSERT INTO conversation_events VALUES ('big',{seq},json_object('seq',{seq},'text',hex(zeroblob(600000))))"));
        }
        // One transaction over a page travels as a chunked transfer.
        a.run("INSERT INTO conversation_events SELECT 'big',value,json_object('seq',value,'text',hex(zeroblob(600000)))
               FROM json_each('[5,6,7,8]')");
        a.run("UPDATE sessions SET last_seq=8 WHERE id='big'");
        a.trim();
        let origin = blob(&decode(&site(&mut a.db).unwrap()).unwrap());
        let (mut attempts, mut cursor) = (0, 0);
        while let Err(error) = sync(&mut a, &mut b, attempts + 2) {
            assert_eq!(error, "line dropped");
            let now = position(&mut b.db, &origin).unwrap();
            assert!(now >= cursor);
            (attempts, cursor) = (attempts + 1, now);
            assert!(attempts < 8);
        }
        assert!(attempts > 0 && cursor > 0);
        assert_eq!(b.rows(), a.rows());
    }

    #[test]
    fn deletions_survive_trimming_and_stale_copies() {
        let (Some(mut a), Some(mut stale), Some(mut fresh)) = (Machine::new(), Machine::new(), Machine::new()) else {
            return;
        };
        a.session("gone");
        a.event("gone", 1, "secret");
        sync(&mut a, &mut stale, 100).unwrap();
        a.run("DELETE FROM conversation_events WHERE session_id='gone'");
        a.run("DELETE FROM sessions WHERE id='gone'");
        // A second pull acknowledges the deletions, so their clocks are collected.
        sync(&mut a, &mut fresh, 100).unwrap();
        sync(&mut a, &mut fresh, 100).unwrap();
        assert_eq!(a.count("SELECT (SELECT count(*) FROM event_clock)+(SELECT count(*) FROM field_clock WHERE \"column\"='-1')"), 0);
        a.trim();
        sync(&mut stale, &mut a, 100).unwrap();
        let mut late = Machine::new().unwrap();
        sync(&mut stale, &mut late, 100).unwrap();
        sync(&mut a, &mut late, 100).unwrap();
        sync(&mut a, &mut stale, 100).unwrap();
        for m in [&mut a, &mut stale, &mut fresh, &mut late] {
            assert_eq!(m.count("SELECT (SELECT count(*) FROM sessions)+(SELECT count(*) FROM conversation_events)"), 0);
        }
    }

    #[test]
    fn a_new_machine_reads_an_archived_chats_counters_without_its_events() {
        let (Some(mut owner), Some(mut main)) = (Machine::new(), Machine::new()) else { return };
        owner.session("c");
        owner.run("UPDATE sessions SET transport='acp',last_event_at=1,conversation_state='idle' WHERE id='c'");
        owner.event("c", 1, "a");
        // Events that change nothing else about the chat do not log its counters.
        owner.event("c", 2, "b");
        owner.event("c", 3, "b");
        sync(&mut owner, &mut main, 100).unwrap();
        // Any database with the event table will hold the archive.
        let mut archive = Machine::new().unwrap();
        main.run("BEGIN IMMEDIATE");
        super::super::archive::move_session(&mut main.db, &mut archive.db, main.home.path(), "c", i64::MAX, 2).unwrap();
        main.run("COMMIT");
        assert_eq!(main.count("SELECT archived_seq FROM sessions WHERE id='c'"), 3);
        sync(&mut main, &mut owner, 100).unwrap();
        owner.trim();
        main.trim();
        // Whichever machine's changes arrive first.
        for owner_first in [true, false] {
            let mut late = Machine::new().unwrap();
            let mut sources = [&mut owner, &mut main];
            if !owner_first {
                sources.reverse();
            }
            for source in sources {
                sync(source, &mut late, 100).unwrap();
            }
            assert_eq!(late.count("SELECT count(*) FROM conversation_events"), 0);
            assert_eq!(late.count("SELECT last_seq FROM sessions WHERE id='c'"), 3);
        }
    }

    #[test]
    fn three_machines_end_identical_whatever_each_trimmed() {
        let (Some(a), Some(b), Some(c)) = (Machine::new(), Machine::new(), Machine::new()) else { return };
        let mut mesh = [a, b, c];
        for (m, id) in mesh.iter_mut().zip(["a", "b", "c"]) {
            m.session(id);
            m.event(id, 1, id);
            m.run(&format!("INSERT INTO agent_defaults(key,value) VALUES ('shared','{id}')"));
        }
        let pull = |mesh: &mut [Machine; 3], from: usize, to: usize| {
            let [a, b, c] = mesh;
            let (from, to) = match (from, to) {
                (0, 1) => (a, b),
                (1, 0) => (b, a),
                (0, 2) => (a, c),
                (2, 0) => (c, a),
                (1, 2) => (b, c),
                _ => (c, b),
            };
            sync(from, to, 100).unwrap();
        };
        pull(&mut mesh, 0, 1);
        mesh[1].run("UPDATE sessions SET name='renamed by b' WHERE id='a'");
        mesh[1].run("UPDATE agent_defaults SET value='later' WHERE key='shared'");
        mesh[1].trim();
        pull(&mut mesh, 1, 2);
        mesh[0].event("a", 1, "rewritten");
        mesh[0].run("UPDATE sessions SET name='renamed by a' WHERE id='a'");
        mesh[0].trim();
        mesh[2].run("DELETE FROM conversation_events WHERE session_id='c'; UPDATE sessions SET last_seq=0 WHERE id='c'");
        mesh[2].trim();
        for _ in 0..2 {
            for (from, to) in [(0, 1), (1, 2), (2, 0), (1, 0), (2, 1), (0, 2)] {
                pull(&mut mesh, from, to);
            }
            for m in &mut mesh {
                m.trim();
            }
        }
        let expected = mesh[0].rows();
        assert_eq!(mesh[1].rows(), expected);
        assert_eq!(mesh[2].rows(), expected);
        assert_eq!(mesh[0].count("SELECT count(*) FROM conversation_events"), 2);
    }

    #[test]
    fn trims_only_what_every_active_machine_has() {
        let (Some(mut a), Some(mut b)) = (Machine::new(), Machine::new()) else { return };
        let now = state::now_ms().unwrap();
        let bodies = r#"SELECT count(*) FROM sync_log WHERE "table"='conversation_events' AND value IS NOT NULL"#;
        a.session("s");
        a.event("s", 1, "one");
        // Nothing is acknowledged by the enrolled peer yet.
        while trim::step(&mut a.db, now, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(bodies), 1);
        // A second pull reports the first one's cursor.
        sync(&mut a, &mut b, 100).unwrap();
        sync(&mut a, &mut b, 100).unwrap();
        a.event("s", 2, "two");
        while trim::step(&mut a.db, now, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(bodies), 1);
        // A peer on an older wire schema holds back even what it acknowledged.
        sync(&mut a, &mut b, 100).unwrap();
        sync(&mut a, &mut b, 100).unwrap();
        // Set outside capture: only the peer itself may replicate its own row.
        let local = |sql: &str| format!("UPDATE sync_meta SET applying=1; {sql}; UPDATE sync_meta SET applying=0");
        a.run(&local("INSERT INTO mesh_nodes(node_id,schema_version) VALUES ('peer',1)"));
        while trim::step(&mut a.db, now, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(bodies), 1);
        a.run(&local("DELETE FROM mesh_nodes"));
        a.event("s", 3, "three");
        while trim::step(&mut a.db, now, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(bodies), 1);
        // Unseen for 14 days, it no longer counts.
        while trim::step(&mut a.db, now + 15 * 86_400_000, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(bodies), 0);
        sync(&mut a, &mut b, 100).unwrap();
        assert_eq!(b.rows(), a.rows());
    }

    #[test]
    fn one_transaction_trims_one_machines_share() {
        let (Some(mut a), Some(mut b)) = (Machine::new(), Machine::new()) else { return };
        for (machine, id) in [(&mut a, "a"), (&mut b, "b")] {
            machine.session(id);
            machine.run("UPDATE sessions SET title='one'");
            machine.run("UPDATE sessions SET title='two'");
        }
        sync(&mut b, &mut a, 100).unwrap();
        a.run("DELETE FROM registry_peers");
        let titles = r#"SELECT count(*) FROM sync_log WHERE "column"='title' AND value<>''"#;
        let now = state::now_ms().unwrap();
        for left in [3, 2] {
            assert!(trim::step(&mut a.db, now, trim::BATCHES).unwrap());
            assert_eq!(a.count(titles), left);
        }
        assert!(!trim::step(&mut a.db, now, trim::BATCHES).unwrap());
    }

    #[test]
    fn a_background_pass_waits_for_a_long_read_and_shrinks_a_slow_chunk() {
        let Some(mut a) = Machine::new() else { return };
        let (reading, ready) = std::sync::mpsc::channel();
        let home = a.home.path().to_owned();
        let reader = std::thread::spawn(move || {
            let path = std::env::var_os("AGENTPACK_RUST_DB").unwrap();
            let lib = libraries::open_test_lib(Path::new(&path), "libap_db").unwrap();
            let mut db = state::bootstrap::open(&home, &lib).unwrap();
            execute(&mut db, DB_EXEC, &[b"BEGIN"]).unwrap();
            scalar(&mut db, "SELECT count(*) FROM sync_meta", &[]).unwrap();
            reading.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            execute(&mut db, DB_EXEC, &[b"COMMIT"]).unwrap();
        });
        ready.recv().unwrap();
        let started = std::time::Instant::now();
        a.run("PRAGMA wal_autocheckpoint=0");
        a.run("CREATE TABLE junk AS SELECT zeroblob(20000000) AS bytes");
        let mut size = 100;
        state::give_way(&mut a.db, std::time::Duration::from_millis(30), &mut size, 10..=200).unwrap();
        assert!(started.elapsed().as_millis() >= 200);
        assert_eq!(size, 50);
        state::give_way(&mut a.db, std::time::Duration::ZERO, &mut size, 10..=200).unwrap();
        assert_eq!(size, 100);
        reader.join().unwrap();
    }

    #[test]
    fn a_held_batch_and_a_long_log_are_trimmed_in_their_turn() {
        let Some(mut a) = Machine::new() else { return };
        a.run("DELETE FROM registry_peers");
        a.session("s");
        a.event("s", 1, "held");
        a.run("INSERT INTO sync_deferred(peer,version,sessions,changes)
               SELECT origin,max(seq),'[]','[]' FROM sync_batches");
        for n in 0..600 {
            a.run(&format!("UPDATE sessions SET title='{n}' WHERE id='s'"));
        }
        let now = state::now_ms().unwrap();
        let titles = r#"SELECT count(*) FROM sync_log WHERE "column"='title'"#;
        assert!(trim::step(&mut a.db, now, trim::BATCHES).unwrap());
        assert!(a.count(titles) > 1);
        while trim::step(&mut a.db, now, trim::BATCHES).unwrap() {}
        assert_eq!(a.count(titles), 1);
        assert_eq!(a.count(r#"SELECT count(*) FROM sync_log WHERE "column"='body' AND value IS NOT NULL"#), 1);
    }
}

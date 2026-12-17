use super::*;
use state::{db_string, scan_bound_rows};
use std::collections::VecDeque;
use tiny_http::Header;

const BYTES: usize = 4 << 20;
#[derive(Default)]
struct Tail {
    lines: VecDeque<(i64, Arc<str>)>,
    bytes: usize,
    evicted: i64,
    seq: i64,
    truncated: bool,
    closed: bool,
    derived: String,
}
impl Tail {
    fn push(&mut self, seq: i64, line: String) {
        self.seq = seq;
        self.bytes += line.len() + 1;
        self.lines.push_back((seq, line.into()));
        while self.bytes > BYTES {
            let (id, removed) = self.lines.pop_front().unwrap();
            self.bytes -= removed.len() + 1;
            self.truncated = true;
            self.evicted = id;
        }
    }
}
#[derive(Default)]
struct Feed {
    tail: Mutex<Tail>,
    changed: Condvar,
}

pub(super) struct Log<'a> {
    pub db: &'a mut Handle,
    pub id: String,
    pub seq: i64,
    pub fold: reduce::Thread,
    pub queue: VecDeque<Value>,
    pub goal: Value,
    feed: Arc<Feed>,
}
impl Drop for Log<'_> {
    fn drop(&mut self) {
        self.feed.tail.lock().unwrap().closed = true;
        self.feed.changed.notify_all();
    }
}
impl<'a> Log<'a> {
    pub fn open(db: &'a mut Handle, id: &str) -> Result<Self> {
        let mut log = Self {
            db,
            id: id.into(),
            seq: 0,
            fold: Default::default(),
            queue: VecDeque::new(),
            goal: Value::Null,
            feed: Arc::default(),
        };
        let key = text_param(id);
        let mut tail = log.feed.tail.lock().unwrap();
        bound_rows(log.db,DB_PREPARE,b"SELECT last_seq,conversation_truncated,goal FROM sessions WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0",&[&key],3,|row|{
            log.seq=take_integer(row)?;tail.truncated=take_integer(row)?!=0;
            let goal=db_string(row)?;if !goal.is_empty(){log.goal=serde_json::from_str(&goal).map_err(|_|"invalid goal")?;}
            Ok(())
        })?;
        scan_bound_rows(
            log.db,
            DB_PREPARE,
            b"SELECT body FROM conversation_events WHERE session_id=? ORDER BY seq",
            &[&key],
            1,
            BYTES + 128,
            |row| {
                let line = db_string(row)?;
                let e: Value = serde_json::from_str(&line).map_err(|_| "invalid event")?;
                let seq = e["seq"].as_i64().ok_or("invalid sequence")?;
                if seq <= tail.seq || seq > log.seq {
                    return Err("invalid sequence".into());
                }
                log.fold.apply(&e);
                update_queue(&mut log.queue, &e);
                tail.push(seq, line);
                Ok(true)
            },
        )?;
        tail.seq = log.seq;
        tail.derived = log.derived();
        drop(tail);
        Ok(log)
    }
    pub fn seen(&mut self, key: &str) -> Result<bool> {
        let mut seen = false;
        bound_rows(self.db,DB_PREPARE,b"SELECT 1 FROM conversation_events WHERE session_id=? AND json_extract(body,'$.payload.queueId')=? AND json_extract(body,'$.kind') IN ('queued_prompt','prompt','dequeued_prompt') LIMIT 1",&[&text_param(&self.id),&text_param(key)],1,|row|{seen=take_integer(row)?==1;Ok(())})?;
        Ok(seen)
    }
    fn derived(&self) -> String {
        let s = &self.fold.state;
        let mut d = json!({"conversation_state":s.status(),"working":s.working,"needs_you":s.needs_you,"through":self.seq});
        if !s.waiting.is_empty() {
            d["waiting"] = json!(s.waiting);
        }
        d.to_string()
    }
    pub fn loss(&mut self) -> Result<()> {
        execute(self.db,DB_EXEC,&[b"UPDATE sessions SET conversation_truncated=1 WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)",&text_param(&self.id)])?;
        self.feed.tail.lock().unwrap().truncated = true;
        self.feed.changed.notify_all();
        Ok(())
    }
    pub fn append(&mut self, kind: &str, payload: Value) -> Result<()> {
        self.record(kind, payload, now() / 1_000_000)
    }
    pub fn record(&mut self, kind: &str, payload: Value, ts: i64) -> Result<()> {
        let seq = self.seq.checked_add(1).ok_or("sequence exhausted")?;
        let e = json!({"seq":seq,"ts":ts,"kind":kind,"payload":payload});
        let line = e.to_string();
        if line.len() >= BYTES {
            self.loss()?;
            return Err("oversize event".into());
        }
        let mut fold = self.fold.clone();
        fold.apply(&e);
        let goal = if kind != "goal_update" {
            &self.goal
        } else if payload["state"] == "cleared" {
            &Value::Null
        } else {
            &payload
        };
        let title = if kind == "session_info_update" {
            field(&payload, "title").trim()
        } else {
            ""
        };
        let key = text_param(&self.id);
        let index = integer(seq);
        let waiting = if fold.state.waiting.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&fold.state.waiting)?
        };
        let checkpoint = json!({"thread":fold,"seq":seq,"goal":goal,"goal_known":true}).to_string();
        let truncated = {
            let tail = self.feed.tail.lock().unwrap();
            tail.truncated || tail.bytes + line.len() + 1 > BYTES
        };
        execute(self.db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
        let result = (|| -> Result<()> {
            let mut updated = false;
            let saved_goal = if goal.is_null() {
                String::new()
            } else {
                goal.to_string()
            };
            bound_rows(
                self.db,
                DB_PREPARE,
                b"UPDATE sessions SET last_seq=?1,last_event_at=?2,conversation_state=?3,
                  waiting=?4,goal=?5,title=coalesce(nullif(?6,''),title),
                  conversation_truncated=max(conversation_truncated,?9)
                  WHERE id=?7 AND last_seq=?8 AND archived_at=0
                  AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING 1",
                &[
                    &index,
                    &integer(now()),
                    &text_param(fold.state.status()),
                    &text_param(&waiting),
                    &text_param(&saved_goal),
                    &text_param(title),
                    &key,
                    &integer(self.seq),
                    &integer(i64::from(truncated)),
                ],
                1,
                |row| {
                    updated = take_integer(row)? == 1;
                    Ok(())
                },
            )?;
            if !updated {
                return Err("lost session ownership".into());
            }
            execute(
                self.db,
                DB_EXEC,
                &[
                    b"INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?)",
                    &key,
                    &index,
                    &text_param(&line),
                ],
            )?;
            execute(self.db,DB_EXEC,&[b"INSERT INTO conversation_checkpoints(session_id,seq,body) VALUES(?,?,?) ON CONFLICT(session_id) DO UPDATE SET seq=excluded.seq,body=excluded.body",&key,&index,&text_param(&checkpoint)])?;
            execute(self.db, DB_EXEC, &[b"COMMIT"])?;
            Ok(())
        })();
        if let Err(e) = result {
            failure("acp.persist", 500, "");
            execute(self.db, DB_EXEC, &[b"ROLLBACK"])?;
            return Err(e);
        }
        if kind == "goal_update" {
            self.goal = goal.clone();
        }
        self.seq = seq;
        self.fold = fold;
        update_queue(&mut self.queue, &e);
        let mut tail = self.feed.tail.lock().unwrap();
        tail.push(seq, line);
        tail.derived = self.derived();
        self.feed.changed.notify_all();
        Ok(())
    }
    pub fn serve(&mut self, req: Request, home: &Path) {
        let stream = query(req.url(), "stream").as_deref() == Some("1")
            || header(&req, "Accept").contains("text/event-stream");
        let mut since = query(req.url(), "since")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or_default()
            .max(0);
        let tail = self.feed.tail.lock().unwrap();
        if stream {
            if Arc::strong_count(&self.feed) > 16 {
                return fail(req, 503, "too many streams");
            }
            since = since.max(header(&req, "Last-Event-ID").parse().unwrap_or_default());
            let feed = self.feed.clone();
            let home = home.to_owned();
            let id = self.id.clone();
            thread::spawn(move || {
                if follow(req, since, &feed, &home, &id).is_err() {
                    failure("acp.deliver", 500, "");
                }
            });
            return;
        }
        let tag = format!("\"c{}-{}\"", self.seq, tail.truncated);
        let cached = header(&req, "If-None-Match")
            .split(',')
            .any(|v| matches!(v.trim(), "*") || v.trim().trim_start_matches("W/") == tag);
        let (mut out, gap) = if !cached && since > 0 && since < tail.evicted {
            recover(self.db, &self.id, since, tail.evicted, false)
        } else {
            (Vec::new(), false)
        };
        if !cached {
            for (_, line) in tail.lines.iter().filter(|(i, _)| *i > since) {
                out.extend(line.as_bytes());
                out.push(b'\n');
            }
        }
        let mut response = Response::from_data(out)
            .with_header(Header::from_bytes("ETag", tag).unwrap())
            .with_header(Header::from_bytes("Content-Type", "application/x-ndjson").unwrap());
        if cached {
            response = response.with_status_code(304);
        }
        if !cached && (tail.truncated || gap) {
            response.add_header(Header::from_bytes("X-Agentpack-Truncated", "true").unwrap());
        }
        drop(tail);
        if req.respond(response).is_err() {
            failure("acp.deliver", 500, "");
        }
    }
}
fn update_queue(queue: &mut VecDeque<Value>, e: &Value) {
    let p = &e["payload"];
    let key = field(p, "queueId");
    if key.is_empty() {
        return;
    }
    let old = queue.iter().position(|v| v["queueId"] == key);
    match field(e, "kind") {
        "queued_prompt" => {
            if let Some(i) = old {
                queue.remove(i);
            }
            if p["steer"] == true {
                queue.push_front(p.clone());
            } else {
                queue.insert(old.unwrap_or(queue.len()), p.clone());
            }
        }
        "prompt" | "dequeued_prompt" => {
            if let Some(i) = old {
                queue.remove(i);
            }
        }
        _ => {}
    }
}
// Fetch one older page from SQLite before declaring a replay gap.
fn recover(db: &mut Handle, id: &str, since: i64, through: i64, stream: bool) -> (Vec<u8>, bool) {
    use crate::gateway::conversation::{render_page, Page};
    let span = Page {
        since,
        before: through.saturating_add(1),
        stream,
    };
    match render_page(db, &text_param(id), &span, (through, false), None) {
        Ok((data, _, cursor, cut)) => (data, cut || cursor != through),
        Err(_) => {
            failure("acp.replay", 500, "");
            (Vec::new(), true)
        }
    }
}
fn follow(req: Request, mut since: i64, feed: &Feed, home: &Path, id: &str) -> io::Result<()> {
    let mut response = Response::from_data(Vec::new())
        .with_chunked_threshold(0)
        .with_header(Header::from_bytes("Content-Type", "text/event-stream").unwrap())
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    if feed.tail.lock().unwrap().truncated {
        response.add_header(Header::from_bytes("X-Agentpack-Truncated", "true").unwrap());
    }
    let version = req.http_version().clone();
    let mut out = req.into_writer();
    response.raw_print(&mut out, version, &[], true, None)?;
    out.flush()?;
    let mut sent = false;
    let mut initial = true;
    loop {
        let mut tail = feed.tail.lock().unwrap();
        if !initial {
            tail = feed
                .changed
                .wait_timeout_while(tail, Duration::from_secs(25), |t| {
                    !t.closed && t.seq <= since && (sent || !t.truncated)
                })
                .unwrap()
                .0;
        }
        let evicted = tail.evicted;
        let after = since;
        let mut chunk = String::new();
        for (i, line) in &tail.lines {
            if *i > since {
                chunk.push_str(&format!("id: {i}\ndata: {line}\n\n"));
                since = *i;
            }
        }
        if !sent && tail.truncated {
            chunk.push_str("event: truncated\n\n");
            sent = true;
        }
        if !chunk.is_empty() || initial {
            chunk.push_str(&format!("event: derived\ndata: {}\n\n", tail.derived));
        } else {
            chunk.push_str(": ping\n\n");
        }
        initial = false;
        let closed = tail.closed;
        drop(tail);
        if after > 0 && after < evicted {
            let recovered = libraries::load_pinned("db")
                .and_then(|lib| state::open_plain_read_only(&lib, &home.join("state.db")));
            let (page, cut) = match recovered {
                Ok(mut db) => recover(&mut db, id, after, evicted, true),
                Err(_) => {
                    failure("acp.replay", 500, "");
                    (Vec::new(), true)
                }
            };
            if cut {
                let gap = "event: gap\n\n";
                write!(out, "{:x}\r\n{gap}\r\n", gap.len())?;
            }
            if !page.is_empty() {
                write!(out, "{:x}\r\n", page.len())?;
                out.write_all(&page)?;
                out.write_all(b"\r\n")?;
            }
        }
        write!(out, "{:x}\r\n{chunk}\r\n", chunk.len())?;
        out.flush()?;
        if closed {
            return out.write_all(b"0\r\n\r\n");
        }
    }
}
#[test]
fn replay_bound_is_bytes() {
    let mut tail = Tail::default();
    for n in 1..=10000 {
        tail.push(n, "x".into());
    }
    assert_eq!(tail.lines.len(), 10000);
    tail.push(10001, "x".repeat(BYTES - 1));
    assert_eq!(tail.evicted, 10000);
    assert_eq!(tail.bytes, BYTES);
    assert!(tail.truncated);
}

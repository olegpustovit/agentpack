use super::*;
use state::{db_string, scan_bound_rows};
use std::collections::VecDeque;
use tiny_http::Header;

const BYTES: usize = 4 << 20;

fn pending_handoff(current: Option<i64>, kind: &str, payload: &Value, seq: i64) -> Option<i64> {
    match kind {
        "notice" if payload["code"] == "harness_changed" && payload["sessionUpdate"].is_null() => Some(seq),
        "notice" if payload["code"] == "moved" => Some(seq), // the agent's own session stayed on the old machine
        "turn_end" if payload["_subagent"].is_null() && !matches!(field(payload, "stopReason"), "" | "error" | "cancelled") => None,
        _ => current,
    }
}

fn handoff_text(mut newest: Vec<(String, String)>) -> Option<String> {
    if newest.is_empty() { return None; }
    let mut budget: usize = 24 * 1024;
    newest.retain_mut(|(_, message)| {
        let Some(room) = budget.checked_sub(16) else { return false; };
        let bytes = message.floor_char_boundary(room.min(message.len()));
        message.truncate(bytes);
        budget -= bytes + 16;
        !message.is_empty()
    });
    let mut text = String::from("Recent excerpts from this chat before it switched agents or moved to this machine. Use them as background for the next message. Work may have been cut off, and after a move files outside the checkout are still on the old machine.\n");
    for (kind, message) in newest.into_iter().rev() {
        text.push_str(if kind == "prompt" { "\nUser: " } else { "\nAssistant: " });
        text.push_str(&message);
    }
    Some(text)
}

#[test]
fn switched_agent_gets_only_the_earlier_visible_chat_until_a_turn_finishes() {
    let Some(db) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(Path::new(&db), "libap_db").unwrap();
    let mut db = state::bootstrap::open(home.path(), &lib).unwrap();
    execute(&mut db, DB_EXEC, &[b"INSERT INTO sessions(id,directory,harness,last_seq,node_id)
        SELECT 'chat','/test','claude',7,node_id FROM local_node"]).unwrap();
    for (i, (kind, payload)) in [
        ("prompt", json!({"text":{"text":"Build the proposal"}})),
        ("agent_message_chunk", json!({"text":{"text":"I inspected the deployment"}})),
        ("agent_message_chunk", json!({"text":"Helper-only text","_subagent":"helper"})),
        ("tool_call", json!({"text":"Private tool result"})),
        ("notice", json!({"code":"harness_changed","title":"Switched coding agents"})),
        ("prompt", json!({"text":{"text":"Continue"}})),
        ("turn_end", json!({"stopReason":"error"})),
    ].into_iter().enumerate() {
        let seq = i as i64 + 1;
        let body = json!({"seq":seq,"ts":seq,"kind":kind,"payload":payload});
        execute(&mut db, DB_EXEC, &[b"INSERT INTO conversation_events(session_id,seq,body) VALUES ('chat',?,?)", &integer(seq), &text_param(&body.to_string())]).unwrap();
    }
    let mut log = Log::open(&mut db, "chat", "claude").unwrap();
    assert_eq!(pending_handoff(None, "notice", &json!({"code":"moved","sessionUpdate":"notice"}), 5), Some(5));
    assert_eq!(pending_handoff(None, "notice", &json!({"code":"moving","sessionUpdate":"notice"}), 5), None);
    let context = log.handoff_context().unwrap().unwrap();
    assert!(context.ends_with("\nUser: Build the proposal\nAssistant: I inspected the deployment"));
    for text in ["Helper-only text", "Private tool result", "Continue"] { assert!(!context.contains(text)); }
    log.append("turn_end", json!({"stopReason":"end_turn"})).unwrap();
    drop(log);
    assert!(Log::open(&mut db, "chat", "claude").unwrap().handoff_context().unwrap().is_none());
}

#[test]
fn a_thousand_tool_events_keep_the_database_small() {
    let Some(library) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(Path::new(&library), "libap_db").unwrap();
    let mut db = state::bootstrap::open(home.path(), &lib).unwrap();
    execute(&mut db, DB_EXEC, &[b"INSERT INTO sessions(id,directory,harness,node_id) SELECT 'chat','/test','claude',node_id FROM local_node"]).unwrap();
    let size = |db: &mut Handle| {
        crate::gateway::integer_query(db, b"SELECT page_count*page_size FROM pragma_page_count,pragma_page_size", &[]).unwrap().unwrap()
    };
    let before = size(&mut db);
    let mut log = Log::open(&mut db, "chat", "claude").unwrap();
    log.dir = Some(home.path().into());
    let output = "x".repeat(8000);
    for n in 0..1000 {
        log.append("tool_call_update", json!({"toolCallId":format!("t{n}"),"status":"completed","rawOutput":output})).unwrap();
    }
    drop(log);
    // Whole outputs would be 16 MB: one copy in the events and one in the sync log.
    let grown = size(&mut db) - before;
    assert!(grown < 7 << 20, "{grown}");
    let counters = crate::gateway::integer_query(&mut db, b"SELECT count(*) FROM sync_log WHERE \"table\"='sessions' AND \"column\" IN ('last_seq','last_event_at')", &[]).unwrap().unwrap();
    assert!(counters <= 6, "{counters}");
}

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
    fn merge_head(&mut self) -> bool {
        let [(first, left), (_, right), ..] = self.lines.make_contiguous() else {
            return false;
        };
        if left.len() + right.len() > 66000 || !left.contains("agent_message_chunk") {
            return false;
        }
        let (Ok(a), Ok(b)) = (serde_json::from_str(left), serde_json::from_str(right)) else {
            return false;
        };
        let Some(e) = chunk(&a, &b, false) else {
            return false;
        };
        let line = e.to_string();
        let seq = *first;
        self.bytes -= left.len() + right.len() + 2;
        self.bytes += line.len() + 1;
        self.lines.pop_front();
        self.lines[0] = (seq, line.into());
        true
    }
    fn push(&mut self, seq: i64, line: String) {
        self.seq = seq;
        self.bytes += line.len() + 1;
        self.lines.push_back((seq, line.into()));
        while self.bytes > BYTES {
            self.truncated = true;
            if self.merge_head() {
                continue;
            }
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
    pub harness: String,
    pub seq: i64,
    pub fold: ap_thread::Thread,
    pub queue: VecDeque<Value>,
    pub goal: Value,
    pub clears: goal::Clears,
    handoff: Option<i64>,
    message: [String; 3],
    stored: Value,
    restored: i64,
    children: Children,
    tools: ToolInputs,
    title: String,
    feed: Arc<Feed>,
    /// Where full tool output goes, and this machine's id for readers elsewhere.
    pub dir: Option<PathBuf>,
    node: String,
}
impl Drop for Log<'_> {
    fn drop(&mut self) {
        self.feed.tail.lock().unwrap().closed = true;
        self.feed.changed.notify_all();
    }
}
impl<'a> Log<'a> {
    pub(super) fn has_live_children(&self) -> bool {
        self.children.0.values().any(|child| child["state"] != "idle")
    }

    pub fn open(db: &'a mut Handle, id: &str, harness: &str) -> Result<Self> {
        let mut log = Self {
            db,
            id: id.into(),
            harness: harness.into(),
            seq: 0,
            fold: Default::default(),
            queue: VecDeque::new(),
            goal: Value::Null,
            clears: Default::default(),
            handoff: None,
            message: Default::default(),
            stored: Value::Null,
            restored: 0,
            children: Children::default(),
            tools: ToolInputs::default(),
            title: String::new(),
            feed: Arc::default(),
            dir: None,
            node: String::new(),
        };
        bound_rows(log.db, DB_PREPARE, b"SELECT node_id FROM local_node WHERE id=1", &[], 1, |row| {
            log.node = db_string(row)?;
            Ok(())
        })?;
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
                log.children.apply(&e);
                log.clears.apply(&e);
                log.handoff = pending_handoff(log.handoff, field(&e, "kind"), &e["payload"], seq);
                if e["kind"] == "session_info_update" && !title(&e["payload"]).is_empty() {
                    log.title = title(&e["payload"]).into();
                }
                if line.len() <= 4250 {
                    log.stored = e.clone();
                } else {
                    log.stored = Value::Null;
                }
                update_queue(&mut log.queue, &e);
                tail.push(seq, line);
                Ok(true)
            },
        )?;
        log.restored = log.seq;
        tail.seq = log.seq;
        tail.derived = log.derived();
        drop(tail);
        Ok(log)
    }
    pub fn snapshot(&self) -> Result<Vec<Value>> {
        self.feed
            .tail
            .lock()
            .unwrap()
            .lines
            .iter()
            .map(|(_, line)| Ok(serde_json::from_str(line)?))
            .collect()
    }
    pub fn handoff_context(&mut self) -> Result<Option<String>> {
        let Some(before) = self.handoff else { return Ok(None) };
        let mut messages = Vec::new();
        scan_bound_rows(self.db, DB_PREPARE, b"SELECT kind, substr(coalesce(json_extract(body,'$.payload.text.text'),
            CASE WHEN json_type(body,'$.payload.text')='text' THEN json_extract(body,'$.payload.text') END, ''),1,4096)
            FROM conversation_events WHERE session_id=? AND seq<? AND kind IN ('prompt','agent_message_chunk')
            AND json_type(body,'$.payload._subagent') IS NULL ORDER BY seq DESC LIMIT 48",
            &[&text_param(&self.id), &integer(before)], 2, 20 << 10, |row| {
                let kind = db_string(row)?;
                let text = db_string(row)?;
                if !text.trim().is_empty() { messages.push((kind, text)); }
                Ok(true)
            })?;
        Ok(handoff_text(messages))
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
        let children = self.children.summaries();
        if !children.is_empty() {
            d["subagents"] = json!(children);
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
    pub fn record(&mut self, kind: &str, mut payload: Value, ts: i64) -> Result<()> {
        let seq = self.seq.checked_add(1).ok_or("sequence exhausted")?;
        separate(&mut self.message, kind, &mut payload);
        self.tools.compact(
            kind,
            seq,
            self.feed.tail.lock().unwrap().evicted,
            &mut payload,
        );
        if let Some(dir) = &self.dir {
            // The file is written before the event that names it commits.
            if let Some((mut short, full)) = blobs::shorten(kind, &payload) {
                match blobs::store_output(dir, &full) {
                    Ok(sha) => {
                        short["fullOutput"]["sha"] = json!(sha);
                        short["fullOutput"]["node"] = json!(self.node);
                        payload = short;
                    }
                    // Nothing is lost: the event keeps the whole output.
                    Err(_) => failure("worker.output", 500, ""),
                }
            }
        }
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
        let mut children = self.children.clone();
        children.apply(&e);
        let summaries = children.summaries();
        let subagents = if summaries.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&summaries)?
        };
        let next_title = if kind == "session_info_update" {
            title(&payload)
        } else {
            ""
        };
        let checkpoint_title = if next_title.is_empty() {
            &self.title
        } else {
            next_title
        };
        let key = text_param(&self.id);
        let index = integer(seq);
        let joined = chunk(&self.stored, &e, true);
        let stored_seq = joined
            .as_ref()
            .and_then(|v| v["seq"].as_i64())
            .unwrap_or(seq);
        let stored = joined.as_ref().map(Value::to_string);
        let waiting = if fold.state.waiting.is_empty() {
            String::new()
        } else {
            serde_json::to_string(&fold.state.waiting)?
        };
        let checkpoint = json!({"thread":fold,"seq":seq,"goal":goal,"goal_known":true,"subagents":children.0,"title":checkpoint_title}).to_string();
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
                  waiting=?4,goal=?5,subagents=?10,title=coalesce(nullif(?6,''),nullif(title,''),?11),
                  conversation_truncated=max(conversation_truncated,?9)
                  WHERE id=?7 AND last_seq=?8 AND archived_at=0
                  AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING 1",
                &[
                    &index,
                    &integer(now()),
                    &text_param(fold.state.status()),
                    &text_param(&waiting),
                    &text_param(&saved_goal),
                    &text_param(next_title),
                    &key,
                    &integer(self.seq),
                    &integer(i64::from(truncated)),
                    &text_param(&subagents),
                    &text_param(&if kind=="prompt" || kind=="queued_prompt" {prompt::title(&payload)}else{String::new()}),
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
                    b"INSERT INTO conversation_events(session_id,seq,body) VALUES(?,?,?) ON CONFLICT(session_id,seq) DO UPDATE SET body=excluded.body WHERE body<>excluded.body",
                    &key,
                    &integer(stored_seq),
                    &text_param(stored.as_deref().unwrap_or(&line)),
                ],
            )?;
            usage::record(self.db, &key, &e, self.restored)?;
            if kind == "agent_exit" {
                execute(self.db,DB_EXEC,&[b"UPDATE sessions SET state=json_set(state,'$.running',json('false')) WHERE id=? AND json_extract(state,'$.running')=1",&key])?;
            }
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
        self.handoff = pending_handoff(self.handoff, kind, &payload, seq);
        if !next_title.is_empty() {
            self.title = next_title.into();
        }
        self.children = children;
        self.clears.apply(&e);
        self.stored = if matches!(kind, "agent_message_chunk" | "agent_thought_chunk")
            && line.len() <= 4250
        {
            joined.unwrap_or_else(|| e.clone())
        } else {
            Value::Null
        };
        self.fold = fold;
        update_queue(&mut self.queue, &e);
        let mut tail = self.feed.tail.lock().unwrap();
        tail.push(seq, line);
        tail.derived = self.derived();
        self.feed.changed.notify_all();
        Ok(())
    }
    // Each attached stream holds the feed until its next write fails, at most one ping later.
    pub fn has_viewers(&self) -> bool {
        Arc::strong_count(&self.feed) > 1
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

fn title(payload: &Value) -> &str {
    let name = field(payload, "title").trim();
    if name.chars().count() > 80 || name.chars().any(char::is_control) {
        ""
    } else {
        name
    }
}

/// Readers join consecutive chunks into one text, so a new message starts its own paragraph.
fn separate(last: &mut [String; 3], kind: &str, payload: &mut Value) {
    match kind {
        "agent_message_chunk" | "agent_thought_chunk" => {
            let id = payload.as_object_mut().and_then(|map| map.remove("messageId"));
            let next = [kind, field(payload, "_subagent"), id.as_ref().and_then(Value::as_str).unwrap_or_default()].map(str::to_owned);
            if last[..2] == next[..2] && !last[2].is_empty() && !next[2].is_empty() && last[2] != next[2] {
                if let Some(text) = payload["text"]["text"].as_str() {
                    payload["text"]["text"] = json!(format!("\n\n{text}"));
                }
            }
            *last = next;
        }
        // These draw no row between two texts.
        "usage_update" | "session_info_update" | "available_commands_update" | "config_option_update"
        | "agent_configuration" | "queued_prompt" | "async_task_spawned" | "async_task_state_update" => {}
        _ => {
            if kind == "user_message_chunk" {
                payload.as_object_mut().and_then(|map| map.remove("messageId"));
            }
            *last = Default::default();
        }
    }
}
#[test]
fn a_new_message_starts_its_own_paragraph() {
    let mut last = Default::default();
    let mut send = |kind: &str, id: &str, text: &str| {
        let mut payload = json!({"text":{"text":text},"messageId":id});
        separate(&mut last, kind, &mut payload);
        assert!(payload.get("messageId").is_none() || kind == "usage_update");
        field(&payload["text"], "text").to_owned()
    };
    assert_eq!(send("agent_message_chunk", "a", "One"), "One");
    assert_eq!(send("agent_message_chunk", "a", " more"), " more");
    send("usage_update", "", "");
    assert_eq!(send("agent_message_chunk", "b", "Two"), "\n\nTwo");
    assert_eq!(send("agent_message_chunk", "", "no id"), "no id");
    send("user_message_chunk", "u", "hi");
    assert_eq!(send("agent_message_chunk", "c", "Three"), "Three");
}

fn chunk(a: &Value, b: &Value, stored: bool) -> Option<Value> {
    let kind = field(a, "kind");
    if !(kind == "agent_message_chunk" || stored && kind == "agent_thought_chunk")
        || b["kind"] != kind
    {
        return None;
    }
    let left = &a["payload"];
    let right = &b["payload"];
    let limit = if stored { 4096 } else { 65536 };
    if left["_subagent"] != right["_subagent"]
        || left.to_string().len() + right.to_string().len() > limit
    {
        return None;
    }
    let mut images = Vec::new();
    for p in [left, right] {
        if stored
            && (!p["text"]["text"].is_string()
                || p["text"].as_object()?.len() != 1
                || p.as_object()?
                    .keys()
                    .any(|k| k != "text" && k != "_subagent"))
        {
            return None;
        }
        if let Some(list) = p["images"].as_array() {
            images.extend_from_slice(list);
        } else {
            for k in ["image", "resource_link"] {
                if !p[k].is_null() {
                    images.push(p[k].clone());
                }
            }
        }
    }
    let mut merged = a.clone();
    let mut payload = json!({"text":{"text":format!("{}{}",field(&left["text"],"text"),field(&right["text"],"text"))}});
    if let Some(child) = left.get("_subagent") {
        payload["_subagent"] = child.clone();
    }
    if !images.is_empty() {
        payload["images"] = json!(images);
    }
    if !stored {
        merged["ts"] = b["ts"].clone();
    }
    merged["payload"] = payload;
    Some(merged)
}

#[derive(Clone, Default)]
struct Children(BTreeMap<String, Value>);
impl Children {
    fn apply(&mut self, entry: &Value) {
        let p = &entry["payload"];
        let id = field(p, "sessionId");
        match field(entry, "kind") {
            "agent_exit" => self.0.clear(),
            "subagent_update" if !id.is_empty() => {
                let child = self
                    .0
                    .entry(id.into())
                    .or_insert_with(|| json!({"state":"unknown","started_at":entry["ts"]}));
                if p["title"].is_string() {
                    child["title"] = p["title"].clone();
                }
                let state = field(&p["state"], "state");
                if state == "idle" && child["state"] != "idle" {
                    child["ended_at"] = entry["ts"].clone();
                    child["ended_seq"] = entry["seq"].clone();
                }
                if !state.is_empty() {
                    child["state"] = json!(state);
                }
            }
            _ => (),
        }
    }
    fn summaries(&self) -> Vec<Value> {
        let mut children: Vec<_> = self.0.iter().collect();
        children.sort_by_key(|(_, child)| std::cmp::Reverse(child["ended_seq"].as_i64()));
        let mut finished = 0;
        children.retain(|(_, c)| {
            if c["state"] != "idle" {
                return true;
            }
            finished += 1;
            finished <= 5
        });
        children.sort_by_key(|(id, c)| (c["started_at"].as_i64(), *id));
        children
            .into_iter()
            .map(|(id, c)| {
                let mut item = c.clone();
                let map = item.as_object_mut().unwrap();
                map.remove("ended_seq");
                if map["state"] != "idle" {
                    map.remove("ended_at");
                }
                item["id"] = json!(id);
                item
            })
            .collect()
    }
}

#[derive(Default)]
struct ToolInputs(BTreeMap<(String, String), (i64, [u8; 32])>);
impl ToolInputs {
    fn compact(&mut self, kind: &str, seq: i64, evicted: i64, p: &mut Value) {
        use sha2::{Digest, Sha256};
        if !matches!(kind, "tool_call" | "tool_call_update") {
            return;
        }
        if let Some(text) = p["rawInput"]["content"]
            .as_str()
            .filter(|s| s.len() > 11)
            .map(str::to_owned)
        {
            for block in p
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if block["type"] == "diff" && block["newText"] == text {
                    block.as_object_mut().unwrap().remove("newText");
                    block["newTextFromInput"] = json!(true);
                }
            }
        }
        let call = field(p, "toolCallId");
        let child = field(p, "_subagent");
        if call.is_empty() || call.len() + child.len() > 252 {
            return;
        }
        let key = (call.into(), child.into());
        let Some(input) = p.get("rawInput") else {
            if kind == "tool_call" {
                self.0.remove(&key);
            }
            return;
        };
        let hash: [u8; 32] = Sha256::digest(input.to_string()).into();
        if kind == "tool_call" {
            if self.0.len() == 128 {
                self.0.clear();
            }
            self.0.insert(key, (seq, hash));
        } else if let Some((original, previous)) = self.0.get(&key) {
            if *previous != hash {
                self.0.remove(&key);
            } else if *original > evicted {
                p.as_object_mut().unwrap().remove("rawInput");
            }
        }
    }
}

#[test]
fn coalesce_only_compatible_chunks() {
    let a = json!({"kind":"agent_message_chunk","seq":4,"ts":10,"payload":{"text":{"text":"hi"}}});
    let mut b =
        json!({"kind":"agent_message_chunk","seq":5,"ts":11,"payload":{"text":{"text":"!"}}});
    let merged = chunk(&a, &b, true).unwrap();
    assert_eq!(merged["seq"], 4);
    assert_eq!(merged["ts"], 10);
    assert_eq!(merged["payload"]["text"]["text"], "hi!");
    b["payload"]["image"] = json!({"blob":"sha256:image"});
    assert!(chunk(&a, &b, true).is_none());
    assert_eq!(
        chunk(&a, &b, false).unwrap()["payload"]["images"][0],
        b["payload"]["image"]
    );
    b["payload"]["_subagent"] = json!("other");
    assert!(chunk(&a, &b, false).is_none());
}

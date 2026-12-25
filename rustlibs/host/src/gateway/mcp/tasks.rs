// Agent tasks: chats message each other with send_message and reply. Each message is an ordinary
// prompt with a header naming its sender and task (the receiving side is conversation::message);
// the answer is queued in the asking chat, which wakes it. Mirrors internal/gateway/mcp/tasks.go.
use super::*;
use crate::state::{scan_bound_rows, take};
use std::cell::RefCell;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

const MAX_HOPS: i64 = 4; // an ask made while answering another counts one hop more
const MAX_ASKS_PER_MINUTE: i64 = 20;
const TEXT_MAX: usize = 64 << 10;
pub(super) const WAIT_MAX: Duration = Duration::from_secs(25);
const WAIT_POLL: Duration = Duration::from_millis(500);
const INTERVAL: Duration = Duration::from_secs(2);
const RETENTION_INTERVAL: Duration = Duration::from_secs(60);
// Stored task images and transcript events can exceed the default 64 KiB typed row.
const TASK_FRAME: usize = 16 << 20;
const RETENTION_NS: i64 = 7 * 24 * 3600 * 1_000_000_000;
const RETRY_DELAY: Duration = Duration::from_secs(30);
const DELIVERY_WINDOW_NS: i64 = 24 * 3600 * 1_000_000_000;
const RESUME_GRACE_NS: i64 = 3 * 60 * 1_000_000_000;
const AUTO_RESUME_PROMPT: &str = "Your last turn was cut off because this machine went offline or restarted. Continue where you left off.";
const AUTO_RESUME_WINDOW_MS: i64 = 10 * 60 * 1000;
const HELPER_REPLY_MAX: usize = 64 << 10;
const REPLY_STATES: [&str; 4] = ["completed", "input_required", "failed", "rejected"];
const NOT_A_CHAT: &str = "reply, tasks and cancel with task_id work on the tasks of a chat's agent";
const ASKER_STOPPED: &str = "the asking chat is stopped";

// replyWaits keeps a reply out of the asking chat's queue while its agent waits for that task with
// wait. The reply then goes in as a one-line note if the wait returned it, so the agent reads each
// answer once, or whole if it did not, after a short grace for the next wait of a loop.
struct ReplyWait {
    waiters: usize,
    taken: bool,
    generation: u64,
    held: Option<Box<dyn FnOnce(bool) + Send>>,
}

static REPLY_WAITS: Mutex<Option<(u64, HashMap<String, ReplyWait>)>> = Mutex::new(None);
const REPLY_WAIT_GRACE: Duration = Duration::from_secs(2);
// takenReply: the note queued for a reply the agent's wait already returned.
pub(in crate::gateway) const TAKEN_REPLY: &str =
    "(Your wait or answers call already returned this; act on it there.)";

fn waits_start(ids: &[String]) {
    let mut waits = REPLY_WAITS.lock().unwrap();
    let (generation, waits) = waits.get_or_insert_default();
    for id in ids {
        *generation += 1;
        let wait = waits.entry(id.clone()).or_insert(ReplyWait {
            waiters: 0,
            taken: false,
            generation: *generation,
            held: None,
        });
        wait.waiters += 1;
    }
}

// end closes one wait; taken reports whether it returned the task's answer.
fn waits_end(ids: &[String], taken: impl Fn(&str) -> bool) {
    let mut guard = REPLY_WAITS.lock().unwrap();
    let (_, waits) = guard.get_or_insert_default();
    for id in ids {
        let Some(wait) = waits.get_mut(id) else {
            continue;
        };
        wait.waiters -= 1;
        wait.taken |= taken(id);
        if wait.waiters > 0 {
            continue;
        }
        let (id, generation, delay) = (
            id.clone(),
            wait.generation,
            if wait.taken {
                Duration::ZERO
            } else {
                REPLY_WAIT_GRACE
            },
        );
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            let mut guard = REPLY_WAITS.lock().unwrap();
            let (_, waits) = guard.get_or_insert_default();
            if waits
                .get(&id)
                .is_none_or(|w| w.generation != generation || w.waiters > 0)
            {
                return;
            }
            let wait = waits.remove(&id).unwrap();
            drop(guard);
            if let Some(held) = wait.held {
                held(wait.taken);
            }
        });
    }
}

// hold keeps queue for later when the task is being waited for, or was within the grace.
pub(in crate::gateway) fn hold(id: &str, queue: Box<dyn FnOnce(bool) + Send>) -> bool {
    let mut guard = REPLY_WAITS.lock().unwrap();
    let (_, waits) = guard.get_or_insert_default();
    let Some(wait) = waits.get_mut(id) else {
        return false;
    };
    wait.held = Some(queue);
    true
}

// Tasks whose answer is being delivered now (m.agentTasks).
static DELIVERING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

// A typed SQLite cell as JSON: integers, floats, text and blobs as strings, null.
fn cell(row: &mut &[u8]) -> Result<Value, String> {
    let [kind] = take::<1>(row)?;
    let length = u32::from_le_bytes(take(row)?) as usize;
    let (value, rest) = row
        .split_at_checked(length)
        .ok_or("truncated typed database response")?;
    *row = rest;
    Ok(match kind {
        1 => i64::from_le_bytes(value.try_into().map_err(|_| "invalid integer")?).into(),
        2 => f64::from_le_bytes(value.try_into().map_err(|_| "invalid float")?).into(),
        3 | 4 => String::from_utf8_lossy(value).into_owned().into(),
        _ => Value::Null,
    })
}

fn rows(
    db: &mut Handle,
    sql: &str,
    params: &[Vec<u8>],
    columns: u32,
) -> Result<Vec<Vec<Value>>, String> {
    let params: Vec<&[u8]> = params.iter().map(Vec::as_slice).collect();
    let mut out = Vec::new();
    scan_bound_rows(db, DB_PREPARE, sql.as_bytes(), &params, columns, TASK_FRAME, |row| {
        out.push(
            (0..columns)
                .map(|_| cell(row))
                .collect::<Result<Vec<_>, _>>()?,
        );
        Ok(true)
    })?;
    Ok(out)
}

fn t(value: &str) -> Vec<u8> {
    text_param(value)
}

fn n(value: i64) -> Vec<u8> {
    integer(value).to_vec()
}

const NULL: [u8; 1] = [5];

// MCP requests and the delivery pass already run on workers. Keep the SQLite connection on
// that worker, including across delivery passes. Only live gateway state needs the event queue.
thread_local! {
    static TASK_DB: RefCell<Option<Handle>> = const { RefCell::new(None) };
}

fn with_db<T>(work: impl FnOnce(&mut Handle) -> Result<T, String>) -> Result<T, String> {
    TASK_DB.with(|db| {
        let mut db = db.borrow_mut();
        if db.is_none() {
            *db = Some(sessions::connection()?);
        }
        work(db.as_mut().unwrap())
    })
}

impl Ctx<'_> {
    fn query(
        &self,
        sql: &'static str,
        params: Vec<Vec<u8>>,
        columns: u32,
    ) -> Result<Vec<Vec<Value>>, String> {
        with_db(|db| rows(db, sql, &params, columns))
            .inspect_err(|e| self.sender.event.lock().unwrap().fail(e))
    }

    fn exec(&self, sql: &'static str, params: Vec<Vec<u8>>) -> Result<i64, String> {
        let params: Vec<&[u8]> = std::iter::once(sql.as_bytes())
            .chain(params.iter().map(Vec::as_slice))
            .collect();
        let changed = with_db(|db| {
            execute(db, DB_EXEC, &params)?;
            integer_query(db, b"SELECT changes()", &[]).map(Option::unwrap_or_default)
        })
        .inspect_err(|e| self.sender.event.lock().unwrap().fail(e))?;
        if changed != 0 {
            self.sender.sender.post(Box::new(|g, _| g.events.emit(events::Message::topic("agent-tasks"))));
        }
        Ok(changed)
    }

    fn local(&self) -> Result<String, String> {
        with_db(|db| mesh::node_id(db).map_err(|(_, message)| message.to_owned()))
    }
}

fn s(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn i(value: &Value) -> i64 {
    value.as_i64().unwrap_or_default()
}

// caller: the chat whose agent calls a task tool, and this node's ID.
fn caller(ctx: &Ctx) -> Result<(Value, String), String> {
    if ctx.actor.chat.is_empty() {
        return Err(NOT_A_CHAT.into());
    }
    let chat = tools::stored(ctx, &ctx.actor.chat)?.ok_or("session not found")?;
    Ok((chat, ctx.local()?))
}

fn chat_name(chat: &Value) -> String {
    let name = s(&chat["name"]);
    if name.is_empty() {
        s(&chat["title"])
    } else {
        name
    }
}

fn task_text(text: &str, images: bool) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() && !images {
        return Err("text or image is required".into());
    }
    if text.len() > TEXT_MAX {
        return Err(format!("a message holds at most {} KiB", TEXT_MAX >> 10));
    }
    Ok(text.to_owned())
}

fn valid_task_id(id: &str) -> bool {
    id.starts_with("t_")
        && (16..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// validRef: a node or context ID, short and printable.
fn valid_ref(reference: &str, empty: bool) -> bool {
    (empty || !reference.is_empty())
        && reference.len() <= 128
        && reference
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control())
}

fn new_task_id() -> Result<String, String> {
    Ok(format!(
        "t_{}",
        &oauth::random_token().map_err(|e| e.1.to_owned())?[..16]
    ))
}

// The local node is written as "".
fn remote(node: &str, local: &str) -> String {
    if node == local {
        String::new()
    } else {
        node.to_owned()
    }
}

// postWhileStarting queues behind a running turn and waits out a chat still starting.
pub(super) fn post_while_starting(
    ctx: &Ctx,
    node: &str,
    id: &str,
    path: &str,
    body: &Value,
    wait: Duration,
) -> Result<Vec<u8>, (u16, String)> {
    let deadline = std::time::Instant::now() + wait;
    let target = tools::on_node(&format!("/api/sessions/{}{path}", tools::segment(id)), node);
    loop {
        let result = ctx.api(Method::Post, &target, body.to_string().into_bytes());
        // A missing route (an older machine) is not a chat that is still starting.
        match &result {
            Err((404, message))
                if !message.contains("404 page not found")
                    && std::time::Instant::now() < deadline =>
            {
                if tools::stored(ctx, id)
                    .ok()
                    .flatten()
                    .is_some_and(|info| !info["ended_at"].is_null())
                {
                    return result;
                }
                std::thread::sleep(WAIT_POLL);
            }
            _ => return result,
        }
    }
}

// deliver sends a message to a chat on node, waiting out a chat that is still starting.
fn deliver(
    ctx: &Ctx,
    node: &str,
    id: &str,
    message: &Value,
    wait: Duration,
) -> Result<bool, (u16, String)> {
    match post_while_starting(ctx, node, id, "/conversation/message", message, wait) {
        Err((404, m)) if !node.is_empty() && m.contains("404 page not found") => Err((
            404,
            "that machine's agentpack cannot receive agent messages yet; update it".into(),
        )),
        result => result.map(|body| {
            !serde_json::from_slice::<Value>(&body)
                .is_ok_and(|value| value["delivery"] == "unconfirmed")
        }),
    }
}

// agentMessage as Go marshals it: empty fields left out.
fn message(fields: &[(&str, Value)]) -> Value {
    let mut out = serde_json::Map::new();
    for (key, value) in fields {
        let empty = matches!(value, Value::Null)
            || value == ""
            || value == 0
            || value == false
            || value.as_array().is_some_and(Vec::is_empty);
        if !empty || matches!(*key, "task" | "kind" | "from_session") {
            out.insert((*key).into(), value.clone());
        }
    }
    Value::Object(out)
}

// send_message: a person's message is queued, an agent's becomes a task.
pub(super) fn send_message(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    let text = s(&input["text"]);
    let images_in = input["images"].as_array().cloned().unwrap_or_default();
    if text.trim().is_empty() && images_in.is_empty() {
        return Err("text or image is required".into());
    }
    let images = images::read(ctx, &images_in)?;
    let (node, id, now) = (
        s(&input["node"]),
        s(&input["session_id"]),
        input["send_now"] == true,
    );
    if !ctx.actor.chat.is_empty() {
        let asked = ask(
            ctx,
            &node,
            &id,
            &text,
            &s(&input["context_id"]),
            now,
            &images,
        )?;
        let mut out = json!({"accepted": true});
        out.as_object_mut()
            .unwrap()
            .extend(asked.as_object().unwrap().clone());
        return Ok(out);
    }
    send_prompt(ctx, &node, &id, &text, now, WAIT_MAX, &images)
}

// sendPrompt queues a person's prompt, with its images uploaded to the chat first.
pub(super) fn send_prompt(
    ctx: &Ctx,
    node: &str,
    id: &str,
    text: &str,
    steer: bool,
    wait: Duration,
    images: &[images::Image],
) -> Result<Value, String> {
    let result = if images.is_empty() {
        post_while_starting(
            ctx,
            node,
            id,
            "/conversation/prompt",
            &json!({"steer": steer, "text": text}),
            wait,
        )
    } else {
        let refs = images::upload(ctx, node, id, images)?;
        let mut body = json!({"text": text, "images": refs});
        if steer {
            body["steer"] = true.into();
        }
        post_while_starting(ctx, node, id, "/conversation/prompt/images", &body, wait)
    };
    let out: Value = serde_json::from_slice(&result.map_err(|e| e.1)?)
        .map_err(|e| format!("unexpected gateway answer: {e}"))?;
    let mut sent = json!({"accepted": out["accepted"] == true});
    if out["queued"].as_str().is_some_and(|q| !q.is_empty()) {
        sent["queued"] = out["queued"].clone();
    }
    Ok(sent)
}

// ask sends a message to a chat of the same account on any machine and records the task.
pub(super) fn ask(
    ctx: &Ctx,
    node: &str,
    to: &str,
    text: &str,
    context: &str,
    send_now: bool,
    images: &[images::Image],
) -> Result<Value, String> {
    let (me, local) = caller(ctx)?;
    let text = task_text(text, !images.is_empty())?;
    let node = remote(node, &local);
    let me_id = s(&me["id"]);
    if to == me_id && node.is_empty() {
        return Err("a chat cannot ask itself".into());
    }
    if !to.starts_with("session-") || to.contains(['/', '\\']) || to == "session-." {
        return Err("session_id is a chat from list_sessions".into());
    }
    if !valid_ref(context, true) {
        return Err("invalid context_id".into());
    }
    let recent = ctx.query(
        "SELECT count(*) FROM agent_tasks WHERE role='out' AND from_session=? AND created_at>?",
        vec![t(&me_id), n(now_ns() - 60_000_000_000)],
        1,
    )?;
    if recent.first().map_or(0, |r| i(&r[0])) >= MAX_ASKS_PER_MINUTE {
        return Err(format!(
            "this chat sent {MAX_ASKS_PER_MINUTE} messages in the last minute; wait for answers"
        ));
    }
    // An ask made while answering another task continues its context, one hop further.
    let answering = ctx.query("SELECT hops+1,context_id FROM agent_tasks WHERE role='in' AND to_session=? AND state IN ('submitted','working','input_required') ORDER BY hops DESC LIMIT 1", vec![t(&me_id)], 2)?;
    let (hops, inherited) = answering
        .first()
        .map_or((0, String::new()), |r| (i(&r[0]), s(&r[1])));
    if hops > MAX_HOPS {
        return Err(format!(
            "this request already passed through {MAX_HOPS} chats; answer it instead of asking further"
        ));
    }
    let (task, now) = (new_task_id()?, now_ns());
    let context = [context, &inherited, &task]
        .into_iter()
        .find(|c| !c.is_empty())
        .unwrap()
        .to_owned();
    ctx.exec("INSERT INTO agent_tasks(id,role,context_id,from_session,from_node,to_session,to_node,state,request,hops,created_at,updated_at) VALUES (?,'out',?,?,?,?,?,?,?,?,?,?)",
        vec![t(&task), t(&context), t(&me_id), t(&local), t(to), t(&node), t("submitted"), t(&text), n(hops), n(now), n(now)])?;
    let body = message(&[
        ("task", task.clone().into()),
        ("context", context.clone().into()),
        ("kind", "ask".into()),
        ("from_session", me_id.into()),
        ("from_node", local.into()),
        ("from_name", chat_name(&me).into()),
        ("from_agent", me["harness"].clone()),
        ("text", text.into()),
        ("images", images::json(images)),
        ("hops", hops.into()),
        ("send_now", send_now.into()),
        ("operation", format!("{task}-a-{now}").into()),
    ]);
    match deliver(ctx, &node, to, &body, WAIT_MAX) {
        Ok(true) => Ok(json!({"task_id":task,"context_id":context,"state":"submitted"})),
        Ok(false) | Err((502 | 503 | 504, _)) => {
            // A timed-out request can still be queued. Keep its identity for a late reply.
            Ok(json!({"task_id":task,"context_id":context,"state":"submitted","delivery":"unconfirmed"}))
        }
        Err((_, e)) => {
            let _ = ctx.exec(
                "DELETE FROM agent_tasks WHERE id=? AND role='out'",
                vec![t(&task)],
            );
            Err(e)
        }
    }
}

fn out_task(
    ctx: &Ctx,
    task: &str,
    from: &str,
) -> Result<(String, String, String, i64, String), String> {
    let found = ctx.query("SELECT to_session,to_node,context_id,hops,state FROM agent_tasks WHERE id=? AND role='out' AND from_session=?", vec![t(task), t(from)], 5)?;
    let row = found
        .first()
        .ok_or_else(|| format!("task {task} is not one this chat sent or was sent"))?;
    Ok((s(&row[0]), s(&row[1]), s(&row[2]), i(&row[3]), s(&row[4])))
}

// reply answers a task this chat was asked, or answers the question of a chat this chat asked.
pub(super) fn reply(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    if ctx.actor.chat.is_empty() {
        return Err(NOT_A_CHAT.into());
    }
    let images = images::read(
        ctx,
        input["images"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    )?;
    let task = s(&input["task_id"]);
    let (me, local) = caller(ctx)?;
    let text = task_text(&s(&input["text"]), !images.is_empty())?;
    let state = Some(s(&input["state"]))
        .filter(|s| !s.is_empty())
        .unwrap_or("completed".into());
    if !REPLY_STATES.contains(&state.as_str()) {
        return Err("state is completed, input_required, failed or rejected".into());
    }
    let (me_id, now) = (s(&me["id"]), now_ns());
    let stored_images = if images.is_empty() {
        NULL.to_vec()
    } else {
        t(&images::json(&images).to_string())
    };
    let changed = ctx.exec("UPDATE agent_tasks SET state=?,result=?,result_images=?,delivered=0,updated_at=? WHERE id=? AND role='in' AND to_session=? AND state IN ('submitted','working')",
        vec![t(&state), t(&text), stored_images, n(now), t(&task), t(&me_id)])?;
    if changed == 1 {
        let delivered = deliver_replies(ctx, &task).is_ok();
        let queued = ctx.query("SELECT id FROM agent_tasks WHERE role='in' AND to_session=? AND state='submitted' ORDER BY created_at", vec![t(&me_id)], 1)?;
        let mut out = json!({"state": state, "delivered": delivered});
        if !queued.is_empty() {
            out["queued"] = queued
                .iter()
                .map(|r| r[0].clone())
                .collect::<Vec<_>>()
                .into();
        }
        return Ok(out);
    }
    if let Some(asked) = ctx
        .query(
            "SELECT state FROM agent_tasks WHERE id=? AND role='in' AND to_session=?",
            vec![t(&task), t(&me_id)],
            1,
        )?
        .first()
    {
        return Err(format!(
            "task {task} is not waiting on this chat: it is {}",
            s(&asked[0])
        ));
    }
    // The asking chat answers the question the agent it asked sent back; the task goes back to that agent.
    let (to, node, context, hops, out_state) = out_task(ctx, &task, &me_id)?;
    if out_state != "input_required" {
        return Err(format!("task {task} is not waiting on this chat"));
    }
    let body = message(&[
        ("task", task.clone().into()),
        ("context", context.into()),
        ("kind", "ask".into()),
        ("from_session", me_id.into()),
        ("from_node", local.into()),
        ("from_name", chat_name(&me).into()),
        ("from_agent", me["harness"].clone()),
        ("text", text.into()),
        ("images", images::json(&images)),
        ("hops", hops.into()),
        ("operation", format!("{task}-a-{now}").into()),
    ]);
    deliver(ctx, &node, &to, &body, WAIT_MAX).map_err(|e| e.1)?;
    ctx.exec(
        "UPDATE agent_tasks SET state=?,updated_at=? WHERE id=? AND role='out' AND state=?",
        vec![t("submitted"), n(now), t(&task), t("input_required")],
    )?;
    Ok(json!({"state": "submitted", "delivered": true}))
}

// cancelTask cancels a task this chat sent: the asked agent stops working on it and cannot answer it.
pub(super) fn cancel(ctx: &Ctx, task: &str) -> Result<Value, String> {
    let (me, local) = caller(ctx)?;
    let (to, node, _, _, state) = out_task(ctx, task, &s(&me["id"]))?;
    if !matches!(state.as_str(), "submitted" | "working" | "input_required") {
        return Err(format!("task {task} already ended {state}"));
    }
    let body = message(&[
        ("task", task.into()),
        ("kind", "cancel".into()),
        ("from_session", me["id"].clone()),
        ("from_node", local.into()),
    ]);
    match deliver(ctx, &node, &to, &body, Duration::ZERO) {
        Ok(_) | Err((409 | 410, _)) => (), // the other side already forgot or finished it
        Err((_, e)) => return Err(e),
    }
    ctx.exec(
        "UPDATE agent_tasks SET state=?,updated_at=? WHERE id=? AND role='out'",
        vec![t("canceled"), n(now_ns()), t(task)],
    )?;
    Ok(json!({"cancelled": true, "state": "canceled"}))
}

pub(super) fn clip(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > limit {
        return text.chars().take(limit - 1).collect::<String>() + "…";
    }
    text
}

// tasks lists the caller's tasks, newest first: all, those of one context, or the listed IDs.
pub(super) fn list(ctx: &Ctx, context: &str, ids: &[String]) -> Result<Vec<Value>, String> {
    let (me, local) = caller(ctx)?;
    let ids = if ids.is_empty() {
        String::new()
    } else {
        serde_json::to_string(ids).unwrap_or_default()
    };
    let found = ctx.query("SELECT id,context_id,role,from_session,from_node,to_session,to_node,state,request,result,updated_at FROM agent_tasks
 WHERE (role='in' AND to_session=?1 OR role='out' AND from_session=?1) AND (?2='' OR context_id=?2) AND (?3='' OR id IN (SELECT value FROM json_each(?3)))
 ORDER BY updated_at DESC LIMIT ?4", vec![t(&s(&me["id"])), t(context), t(&ids), n(50)], 11)?;
    let mut out = Vec::new();
    for row in found {
        let received = row[2] == "in";
        let (session, node) = if received {
            (s(&row[3]), s(&row[4]))
        } else {
            (s(&row[5]), s(&row[6]))
        };
        let mut task = json!({"task_id": row[0], "context_id": row[1], "direction": if received { "received" } else { "sent" }, "session_id": session});
        if !remote(&node, &local).is_empty() {
            task["node"] = node.into();
        }
        task["state"] = row[7].clone();
        task["request"] = clip(&s(&row[8]), 4 << 10).into();
        let result = clip(&s(&row[9]), 8 << 10);
        if !result.is_empty() {
            task["result"] = result.into();
        }
        task["updated_at"] = saved_sessions::timestamp(i(&row[10]))
            .unwrap_or("0001-01-01T00:00:00Z".into())
            .into();
        if let Some(info) = tools::stored(ctx, &session)? {
            let mut chat = json!({"state": tools::view_state(&info)});
            if info["waiting"].as_array().is_some_and(|w| !w.is_empty()) {
                chat["background"] = info["waiting"].clone();
            }
            if !info["last_event_at"].is_null() {
                chat["last_event_at"] = info["last_event_at"].clone();
            }
            task["chat"] = chat;
        }
        out.push(task);
    }
    Ok(out)
}

// wait until any listed session reaches the condition or any listed task changes, for at most 25 s.
pub(super) fn wait(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    let strings = |key: &str| {
        input[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (sessions, tasks) = (strings("session_ids"), strings("task_ids"));
    if sessions.len() + tasks.len() == 0 || sessions.len() > 50 || tasks.len() > 50 {
        return Err("list 1 to 50 session IDs or task IDs".into());
    }
    let until = Some(s(&input["until"]))
        .filter(|u| !u.is_empty())
        .unwrap_or("any".into());
    let seconds = i(&input["timeout_seconds"]);
    let timeout = if seconds > 0 && Duration::from_secs(seconds as u64) < WAIT_MAX {
        Duration::from_secs(seconds as u64)
    } else {
        WAIT_MAX
    };
    let watching = !ctx.actor.chat.is_empty() && !tasks.is_empty();
    if watching {
        waits_start(&tasks);
    }
    let out = wait_until(ctx, &sessions, &tasks, &until, timeout);
    if watching {
        let returned = out
            .as_ref()
            .map(|out| out["tasks"].clone())
            .unwrap_or_default();
        waits_end(&tasks, |id| {
            returned.as_array().into_iter().flatten().any(|task| {
                task["task_id"] == id
                    && !matches!(task["state"].as_str(), Some("submitted" | "working"))
            })
        });
    }
    out
}

fn wait_until(
    ctx: &Ctx,
    sessions: &[String],
    tasks: &[String],
    until: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = std::time::Instant::now() + timeout;
    let changes = ctx.gateway(|g| g.events.listen())?;
    let mut first: Option<(HashMap<String, Value>, HashMap<String, Value>)> = None;
    loop {
        let views = if sessions.is_empty() {
            Vec::new()
        } else {
            watched(ctx, &sessions)?
        };
        let listed = if tasks.is_empty() {
            Vec::new()
        } else {
            list(ctx, "", &tasks)?
        };
        let (states, task_states) = first.get_or_insert_with(|| {
            (
                views
                    .iter()
                    .map(|v| (s(&v["id"]), v["state"].clone()))
                    .collect(),
                listed
                    .iter()
                    .map(|t| (s(&t["task_id"]), t["state"].clone()))
                    .collect(),
            )
        });
        let mut reached = views.iter().any(|v| match until {
            "needs_you" => v["state"] == "needs_you",
            "idle" => v["state"] == "idle" || v["state"] == "stopped",
            _ => Some(&v["state"]) != states.get(&s(&v["id"])),
        });
        for task in &listed {
            reached |= Some(&task["state"]) != task_states.get(&s(&task["task_id"]))
                || !matches!(task["state"].as_str(), Some("submitted" | "working"));
        }
        if reached || std::time::Instant::now() >= deadline {
            let mut out = json!({"reached": reached, "sessions": views});
            if !listed.is_empty() {
                out["tasks"] = listed.into();
            }
            return Ok(out);
        }
        // Worker changes written through another process may arrive without a hub event.
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let _ = changes.recv_event(Duration::from_secs(1).min(remaining));
    }
}

// watched views each listed session, as stopped once it left the mesh-wide list.
fn watched(ctx: &Ctx, ids: &[String]) -> Result<Vec<Value>, String> {
    let all = tools::get(ctx, "/api/sessions")?;
    Ok(ids
        .iter()
        .map(|id| {
            all.as_array()
                .into_iter()
                .flatten()
                .filter(|info| info["id"] == id.as_str())
                .last()
                .map(tools::session_view)
                .unwrap_or_else(|| json!({"id": id, "agent": "", "directory": "", "chat": false, "state": "stopped", "reachable": false}))
        })
        .collect())
}

// deliverReplies sends answered tasks back to the chats that asked; only (when set) the given task.
fn deliver_replies(ctx: &Ctx, only: &str) -> Result<(), String> {
    let pending = ctx.query("SELECT id,context_id,from_session,from_node,to_session,state,result,updated_at FROM agent_tasks WHERE role='in' AND delivered=0 AND (?1='' OR id=?1)", vec![t(only)], 8)?;
    let mut failures = Vec::new();
    let mut stopped = false;
    for row in pending {
        let task = s(&row[0]);
        if !DELIVERING
            .lock()
            .unwrap()
            .get_or_insert_default()
            .insert(task.clone())
        {
            continue;
        }
        let body = message(&[
            ("task", task.clone().into()),
            ("context", row[1].clone()),
            ("state", row[5].clone()),
            ("text", row[6].clone()),
        ]);
        match deliver_reply(ctx, body, &s(&row[3]), &s(&row[2]), &s(&row[4]), i(&row[7])) {
            Err(e) if e == ASKER_STOPPED => stopped = true,
            Err(e) => failures.push(e),
            Ok(()) => (),
        }
        DELIVERING
            .lock()
            .unwrap()
            .get_or_insert_default()
            .remove(&task);
    }
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    if stopped {
        return Err(ASKER_STOPPED.into());
    }
    Ok(())
}

fn deliver_reply(
    ctx: &Ctx,
    mut body: Value,
    node: &str,
    to: &str,
    answering: &str,
    updated: i64,
) -> Result<(), String> {
    let task = s(&body["task"]);
    let found = ctx.query("SELECT result_images FROM agent_tasks WHERE id=? AND role='in' AND updated_at=? AND delivered=0", vec![t(&task), n(updated)], 1)?;
    let Some(row) = found.first() else {
        return Ok(());
    };
    if let Some(images) = row[0].as_str().filter(|i| !i.is_empty()) {
        body["images"] =
            serde_json::from_str(images).map_err(|_| "could not decode stored reply images")?;
    }
    send_from_answerer(ctx, body, node, to, answering, updated)?;
    ctx.exec("UPDATE agent_tasks SET delivered=1,result_images=NULL WHERE id=? AND role='in' AND updated_at=?", vec![t(&task), n(updated)])?;
    Ok(())
}

// sendFromAnswerer sends a reply (or, with kind set, a status) as the answering chat. It returns
// Ok once no more attempts are needed: delivered, or undeliverable for good.
fn send_from_answerer(
    ctx: &Ctx,
    mut body: Value,
    node: &str,
    to: &str,
    answering: &str,
    updated: i64,
) -> Result<(), String> {
    let local = ctx.local()?;
    let node = remote(node, &local);
    let Some(answerer) = tools::stored(ctx, answering)? else {
        return Ok(());
    }; // nobody can act for a removed chat
    let Some(started) = answerer.get("started_by").filter(|v| v.is_object()) else {
        return Ok(());
    };
    let owner = ctx.gateway({
        let (email, incarnation) = (s(&started["user"]), s(&started["incarnation"]));
        move |g| owner(g.db, &email, &incarnation).unwrap_or(false)
    })?;
    let actor = Actor {
        kind: s(&started["kind"]),
        email: s(&started["user"]),
        incarnation: s(&started["incarnation"]),
        owner,
        chat: answering.to_owned(),
        local_paths: false,
        crew_delivery: None,
    };
    let as_answerer = Ctx {
        sender: ctx.sender,
        actor: &actor,
    };
    body["from_session"] = answering.into();
    body["from_node"] = local.into();
    body["from_name"] = chat_name(&answerer).into();
    body["from_agent"] = answerer["harness"].clone();
    let reply = body["kind"].is_null();
    if reply {
        body["kind"] = "reply".into();
        body["operation"] = format!("{}-r-{updated}", s(&body["task"])).into();
    }
    let body = message(
        &body
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect::<Vec<_>>(),
    );
    match deliver(&as_answerer, &node, to, &body, Duration::ZERO) {
        Ok(_) => Ok(()),
        Err(_) if now_ns() - updated > DELIVERY_WINDOW_NS => Ok(()),
        Err((410, _)) if !reply => Ok(()), // a status for a task its asker does not have
        Err((409 | 410, _)) if reply => Err(ASKER_STOPPED.into()),
        Err((_, e)) => Err(format!("task {}: {e}", s(&body["task"]))),
    }
}

// Tasks asked of this machine's chats and the log position each had at the last pass.
#[derive(Default)]
struct Pass {
    seen: HashMap<String, i64>,
    retry: Option<std::time::Instant>,
    retention: Option<std::time::Instant>,
}

// TaskPass marks asked tasks working once their turn starts, answers those whose turn ended
// without reply with that turn's last message, fails those whose chat stopped, and delivers
// answers not delivered yet (tasks.go TaskPass).
fn task_pass(ctx: &Ctx, pass: &mut Pass) -> Result<(), String> {
    let open = ctx.query("SELECT t.id,t.to_session,t.from_session,t.from_node,t.state,t.result,t.since_seq,coalesce(s.last_seq,-1),coalesce(s.ended_at,1),coalesce(s.waiting,''),coalesce(s.conversation_state,''),t.request,coalesce(s.last_event_at,0)
 FROM agent_tasks t LEFT JOIN sessions s ON s.id=t.to_session WHERE t.role='in' AND t.state IN ('submitted','working') ORDER BY t.created_at", vec![], 13)?;
    let mut seen = HashMap::new();
    let mut failures = Vec::new();
    let mut answered = Vec::new();
    for row in open {
        let (id, session, from, from_node, state, progress) = (
            s(&row[0]),
            s(&row[1]),
            s(&row[2]),
            s(&row[3]),
            s(&row[4]),
            s(&row[5]),
        );
        let (since, last, end, active) = (i(&row[6]), i(&row[7]), i(&row[8]), i(&row[12]));
        let (waiting, chat, request) = (s(&row[9]), s(&row[10]), s(&row[11]));
        seen.insert(id.clone(), last);
        if pass.seen.get(&id) == Some(&last) && end == 0 && progress.is_empty() {
            continue;
        }
        let turn = match turn_answer(ctx, &id, &session, since) {
            Ok(turn) => turn,
            Err(e) => {
                seen.remove(&id);
                failures.push(e);
                continue;
            }
        };
        let stopped = end != 0;
        let ended = turn.ended && !(turn.cut && stopped && progress.is_empty());
        let mut answer = turn.answer.clone();
        let now = now_ns();
        let status = |text: &str| {
            let body = message(&[
                ("task", id.clone().into()),
                ("kind", "status".into()),
                ("text", text.into()),
            ]);
            let _ = send_from_answerer(ctx, body, &from_node, &from, &session, now);
        };
        let state = if ended && !turn.failure.is_empty() {
            let last = answer.trim();
            answer = if last.is_empty() || turn.failure.contains(last) {
                turn.failure.clone()
            } else {
                format!("{}\n\nIts last message:\n\n{answer}", turn.failure)
            };
            "failed"
        } else if ended
            && !stopped
            && !turn.next
            && (background_work(&waiting) || chat == "working" || chat == "needs_you")
        {
            if answer != progress {
                match ctx.exec("UPDATE agent_tasks SET state=?,result=?,updated_at=? WHERE id=? AND role='in' AND state IN ('submitted','working')", vec![t("working"), t(&answer), n(now), t(&id)]) {
                    Ok(_) => status(&answer),
                    Err(e) => failures.push(e),
                }
            }
            continue;
        } else if ended && stopped && !progress.is_empty() {
            answer = format!(
                "The chat stopped while background work it started for this task was still running. restart_session resumes it; ask again after.\n{}\n\nIts last message:\n\n{progress}",
                stop_detail(ctx, &session, since, active, &request)
            );
            "failed"
        } else if ended {
            if answer.trim().is_empty() {
                answer = "The agent ended its turn without a message.".into();
                "failed"
            } else {
                "completed"
            }
        } else if stopped && (turn.resuming || now - end < RESUME_GRACE_NS) {
            // shortcut: Go also waits while the reaper's own resume is pending (host.ResumePending); the Rust reaper is WP07's.
            continue; // a turn cut off by a dead worker resumes by itself, and then answers
        } else if stopped {
            answer = format!(
                "The chat stopped before answering. restart_session resumes its conversation; ask again after.\n{}",
                stop_detail(ctx, &session, since, active, &request)
            );
            "failed"
        } else {
            if turn.started && state == "submitted" {
                match ctx.exec("UPDATE agent_tasks SET state=?,updated_at=? WHERE id=? AND role='in' AND state=?", vec![t("working"), n(now), t(&id), t("submitted")]) {
                    Ok(_) => status(""),
                    Err(e) => failures.push(e),
                }
            }
            continue;
        };
        match ctx.exec("UPDATE agent_tasks SET state=?,result=?,delivered=0,updated_at=? WHERE id=? AND role='in' AND state IN ('submitted','working')", vec![t(state), t(&answer), n(now), t(&id)]) {
            Ok(_) => answered.push(id),
            Err(e) => failures.push(e),
        }
    }
    pass.seen = seen;
    for id in answered {
        if let Err(e) = deliver_replies(ctx, &id) {
            if e != ASKER_STOPPED {
                failures.push(e);
            }
        }
    }
    let now = std::time::Instant::now();
    if pass.retry.is_none_or(|at| now >= at) {
        if let Err(e) = deliver_replies(ctx, "") {
            pass.retry = Some(now + RETRY_DELAY);
            if e != ASKER_STOPPED {
                failures.push(e);
            }
        }
    }
    if pass.retention.is_none_or(|at| now >= at) {
        pass.retention = Some(now + RETENTION_INTERVAL);
        if let Err(e) = ctx.exec(
            "DELETE FROM agent_tasks WHERE updated_at<?",
            vec![n(now_ns() - RETENTION_NS)],
        ) {
            failures.push(e);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("\n"))
    }
}

// stopDetail tells the asker which chat stopped, why, when it was last active and what it was asked.
fn stop_detail(ctx: &Ctx, id: &str, since: i64, active: i64, request: &str) -> String {
    let notice = ctx.query("SELECT coalesce(json_extract(body,'$.payload.title'),''),coalesce(json_extract(body,'$.payload.description'),'') FROM conversation_events
 WHERE session_id=? AND seq>? AND kind='notice' AND json_extract(body,'$.payload.severity')='error' ORDER BY seq DESC LIMIT 1", vec![t(id), n(since)], 2);
    let reason = match notice.ok().and_then(|rows| rows.into_iter().next()) {
        Some(row) => format!("{}: {}", s(&row[0]), s(&row[1]))
            .trim_end_matches(": ")
            .to_owned(),
        None => "its agent or worker process exited, or someone stopped it".into(),
    };
    let last = if active > 0 {
        chrono::DateTime::from_timestamp_nanos(active)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    } else {
        "unknown".into()
    };
    let request = if request.chars().count() > 200 {
        request.chars().take(200).collect::<String>() + "…"
    } else {
        request.to_owned()
    };
    format!("Chat: {id}\nReason: {reason}\nLast activity: {last}\nTask: {request}")
}

// backgroundWork: the chat's stored waiting list holds work it will still wake for.
fn background_work(waiting: &str) -> bool {
    let now = crate::state::now_ms().unwrap_or_default();
    serde_json::from_str::<Vec<Value>>(waiting).is_ok_and(|items| {
        items.iter().any(|item| {
            item["until"]
                .as_i64()
                .is_none_or(|until| until == 0 || until > now)
        })
    })
}

#[derive(Default)]
struct Turn {
    started: bool,
    ended: bool,
    next: bool,
    cut: bool,
    failure: String,
    resuming: bool,
    answer: String,
}

// turnAnswer: whether the turn that took the task's message started and, once a turn after it
// ended, what the agent wrote in the last turn that ended before another agent's message.
fn turn_answer(ctx: &Ctx, task: &str, session: &str, since: i64) -> Result<Turn, String> {
    let mut out = Turn::default();
    let start = ctx.query("SELECT seq FROM conversation_events WHERE session_id=? AND seq>? AND kind='prompt' AND json_extract(body,'$.payload.from.task')=? ORDER BY seq LIMIT 1", vec![t(session), n(since), t(task)], 1)?;
    let Some(start) = start.first().map(|r| i(&r[0])) else {
        return Ok(out);
    };
    out.started = true;
    let found = ctx.query("WITH stop AS (SELECT coalesce(min(seq),1<<62) AS seq FROM conversation_events WHERE session_id=?1 AND seq>?2 AND kind='prompt'
  AND json_extract(body,'$.payload.from.kind')='ask' AND json_extract(body,'$.payload.from.task')<>?3),
 woken AS (SELECT json_extract(body,'$.payload.asyncTaskId') AS id FROM conversation_events WHERE session_id=?1 AND seq>?2 AND kind='async_task_spawned'
  AND json_extract(body,'$.payload.taskType')='turn'),
 ends AS (SELECT seq,kind FROM conversation_events WHERE session_id=?1 AND seq>?2 AND json_extract(body,'$.payload._subagent') IS NULL
  AND (kind IN ('turn_end','agent_exit') OR kind='async_task_state_update' AND json_extract(body,'$.payload.asyncTaskId') IN (SELECT id FROM woken))),
 answered AS (SELECT coalesce((SELECT max(seq) FROM ends WHERE kind<>'agent_exit' AND seq<(SELECT seq FROM stop)),
  (SELECT min(seq) FROM ends WHERE kind<>'agent_exit' AND seq>(SELECT seq FROM stop)),0) AS seq)
 SELECT (SELECT seq FROM answered),coalesce((SELECT max(seq) FROM ends WHERE seq<(SELECT seq FROM answered)),0),(SELECT seq FROM stop)<1<<62,
  (SELECT json_extract(body,'$.payload.stopReason') FROM conversation_events WHERE session_id=?1 AND seq=(SELECT seq FROM answered)),
  EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1 AND seq>?2 AND kind='queued_prompt' AND json_extract(body,'$.payload.text.text')=?4
   AND json_extract(body,'$.ts')>?5)", vec![t(session), n(start), t(task), t(AUTO_RESUME_PROMPT), n(crate::state::now_ms().unwrap_or_default() - AUTO_RESUME_WINDOW_MS)], 5)?;
    let Some(row) = found.first() else {
        return Ok(out);
    };
    let (last, previous) = (i(&row[0]), i(&row[1]));
    out.next = i(&row[2]) != 0;
    out.resuming = i(&row[4]) != 0;
    if last == 0 {
        return Ok(out);
    }
    out.cut = matches!(row[3].as_str(), Some("error" | "cancelled"));
    let bodies = ctx.query("SELECT body FROM conversation_events WHERE session_id=? AND seq>=? AND seq<=? ORDER BY seq", vec![t(session), n(start.max(previous + 1)), n(last)], 1)?;
    let entries: Vec<Value> = bodies
        .iter()
        .filter_map(|r| serde_json::from_str(r[0].as_str()?).ok())
        .collect();
    for entry in &entries {
        if entry["kind"] == "notice" && entry["payload"]["turnFailed"] == true {
            out.failure = format!(
                "{}: {}",
                s(&entry["payload"]["title"]),
                s(&entry["payload"]["description"])
            )
            .trim_end_matches(": ")
            .to_owned();
        }
    }
    out.ended = true;
    out.answer = helper_reply(&entries).1;
    Ok(out)
}

// helperReply: whether a turn ended, and the messages its own agent wrote.
pub(super) fn helper_reply(entries: &[Value]) -> (bool, String) {
    let mut reply = String::new();
    let mut last = "";
    let mut done = false;
    for item in entries
        .iter()
        .filter_map(transcript::item)
        .filter(|item| item.subagent.is_empty())
    {
        if item.kind == "message" {
            if last != "message" && !reply.is_empty() {
                reply.push_str("\n\n");
            }
            reply.push_str(&item.text);
        }
        last = item.kind;
        if matches!(item.kind, "turn_end" | "exit") {
            done = true;
            break;
        }
    }
    if reply.len() > HELPER_REPLY_MAX {
        let mut cut = reply.len() - (HELPER_REPLY_MAX - '…'.len_utf8());
        while !reply.is_char_boundary(cut) {
            cut += 1;
        }
        reply = format!("…{}", &reply[cut..]);
    }
    (done, reply)
}

// The gateway.agent_tasks task: a pass every two seconds while the gateway serves.
pub(in crate::gateway) fn spawn(g: &mut Gateway) {
    let logs = g.logs.hook.logs();
    let sender = g.mesh.sender.clone();
    let code = g.mcp.code.clone();
    let spawned = std::thread::Builder::new()
        .name("gateway.agent_tasks".into())
        .spawn(move || {
            let mut pass = Pass::default();
            let actor = Actor::default();
            while sender.alive() {
                code.connected.reap();
                let mut event = crate::state::obs::Event::new(
                    &logs.node,
                    "gateway",
                    "background",
                    "gateway.agent_tasks",
                    "",
                );
                event.name = "pass".into();
                let link = Link {
                    sender: sender.clone(),
                    event: Arc::new(Mutex::new(event)),
                };
                let ctx = Ctx {
                    sender: &link,
                    actor: &actor,
                };
                let result = task_pass(&ctx, &mut pass);
                let mut event = std::mem::take(&mut *link.event.lock().unwrap());
                if let Err(e) = result {
                    event.fail(&e);
                }
                if event.level == "error" {
                    logs.record(event);
                }
                std::thread::sleep(INTERVAL);
            }
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("start gateway.agent_tasks failed");
    }
}

#[path = "images.rs"]
pub(super) mod images;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_reply_joins_its_own_messages() {
        let entries = [
            json!({"seq": 1, "kind": "agent_message_chunk", "payload": {"text": {"text": "a"}}}),
            json!({"seq": 2, "kind": "agent_message_chunk", "payload": {"text": {"text": "b"}}}),
            json!({"seq": 3, "kind": "tool_call", "payload": {"toolCallId": "t"}}),
            json!({"seq": 4, "kind": "agent_message_chunk", "payload": {"text": {"text": "c"}, "_subagent": "x"}}),
            json!({"seq": 5, "kind": "agent_message_chunk", "payload": {"text": {"text": "d"}}}),
            json!({"seq": 6, "kind": "turn_end", "payload": {}}),
            json!({"seq": 7, "kind": "agent_message_chunk", "payload": {"text": {"text": "late"}}}),
        ];
        assert_eq!(helper_reply(&entries), (true, "ab\n\nd".into()));
        let long = [json!({"kind": "agent_message_chunk", "payload": {"text": {"text": "é".repeat(HELPER_REPLY_MAX)}}})];
        let (_, reply) = helper_reply(&long);
        assert!(reply.starts_with('…') && reply.len() <= HELPER_REPLY_MAX);
        assert!(valid_task_id("t_0123456789abcdef") && !valid_task_id("x_0123456789abcdef"));
        assert_eq!(clip(" a  b\nc ", 10), "a b c");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert!(
            background_work(r#"[{"kind":"shell"}]"#)
                && !background_work(r#"[{"kind":"wake","until":1}]"#)
                && !background_work("")
        );
        let body = message(&[
            ("task", "t".into()),
            ("kind", "ask".into()),
            ("from_session", "".into()),
            ("hops", 0.into()),
            ("text", "x".into()),
        ]);
        assert_eq!(
            body,
            json!({"task": "t", "kind": "ask", "from_session": "", "text": "x"})
        );
    }
}

use super::*;
use super::tasks::images;
use crate::gateway::sessions::start;
use serde_json::json;
use std::sync::Mutex;

const HELPER_NAME: &str = "give the helper a short task name, such as ‘Check OAuth redirects’";
const MAX_DEPTH: usize = 2;
const MAX_RUNNING: i64 = 6;
static STARTING: Mutex<()> = Mutex::new(());

pub(super) fn call(ctx: &Ctx, name: &str, input: Value) -> Result<Value, String> {
    match name {
        "fork_session" => fork(ctx, &input),
        "run_helper" => helper(ctx, input),
        _ => start_session(ctx, &input),
    }
}

fn text<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap_or_default()
}

fn post(ctx: &Ctx, path: &str, node: &str, body: Value) -> Result<Value, String> {
    let body = if body.is_null() {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    tools::decode(
        ctx.api(Method::Post, &tools::on_node(path, node), body)
            .map_err(|e| e.1)?,
    )
}

fn fork(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    let name = text(input, "name");
    let parent = &ctx.actor.chat;
    if !parent.is_empty() && name.trim().is_empty() {
        return Err(HELPER_NAME.into());
    }
    let _reservation = reserve(ctx, parent, "", false)?;
    let path = format!(
        "/api/sessions/{}/fork",
        tools::segment(text(input, "session_id"))
    );
    let body = if parent.is_empty() && name.is_empty() {
        Value::Null
    } else {
        json!({"parent_id":parent,"name":name})
    };
    post(ctx, &path, text(input, "node"), body).map(|row| tools::session_view(&row))
}

fn helper(ctx: &Ctx, input: Value) -> Result<Value, String> {
    if ctx.actor.chat.is_empty() {
        return Err("run_helper is for a chat's agent; use start_session".into());
    }
    let prompt = text(&input, "prompt");
    let attachments = input["images"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if prompt.trim().is_empty() && attachments.is_empty() {
        return Err("text or image is required".into());
    }
    let row = tools::stored(ctx, &ctx.actor.chat)?.ok_or("session not found")?;
    let images = images::read(ctx, attachments)?;
    let mut launch = json!({"directory":row["directory"],"mode":row["mode"],"name":input["name"]});
    let harness = text(&input, "agent");
    launch["agent"] = if harness.is_empty() {
        row["harness"].clone()
    } else {
        harness.into()
    };
    for key in ["model", "effort"] {
        if input.get(key).is_some() {
            launch[key] = input[key].clone();
        }
    }
    if !row["git_identity"].is_null() {
        launch["git_identity"] = row["git_identity"].clone();
    }
    let session = start_session(ctx, &launch)?;
    let task = tasks::ask(ctx, "", text(&session, "id"), prompt, "", false, &images)?;
    Ok(json!({"session":session,"task_id":task["task_id"]}))
}

fn start_session(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    let chat = &ctx.actor.chat;
    let terminal = input["terminal"] == true;
    let top = input["top_level"] == true;
    let name = text(input, "name");
    let requested_parent = text(input, "parent_id");
    if terminal && !chat.is_empty() {
        return Err(tools::AGENT_SCOPE.into());
    }
    if !chat.is_empty() && !top && name.trim().is_empty() {
        return Err(HELPER_NAME.into());
    }
    let local = ctx.gateway(|g| mesh::node_id(g.db))?.map_err(|e| e.1)?;
    let node = text(input, "node");
    let node = if node == local { "" } else { node };
    let prompt = text(input, "prompt");
    let attachments = input["images"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if terminal && (!prompt.is_empty() || !attachments.is_empty()) {
        return Err("a terminal session takes no prompt".into());
    }
    if top && (!requested_parent.is_empty() || terminal) {
        return Err("top_level requires a chat without parent_id".into());
    }
    let (model, effort) = (text(input, "model"), text(input, "effort"));
    if (!model.is_empty() || !effort.is_empty())
        && (terminal || ![model, effort].into_iter().all(start::valid_choice))
    {
        return Err("model and effort must be valid ACP choice IDs for a chat".into());
    }
    let images = images::read(ctx, attachments)?;
    let parent = if top {
        ""
    } else if chat.is_empty() {
        requested_parent
    } else {
        chat
    };
    let _reservation = reserve(ctx, parent, node, top)?;
    let mut body = json!({"directory":text(input,"directory"),"harness":text(input,"agent"),"mode":text(input,"mode"),"name":name,"parent_id":parent,"transport":if terminal {"terminal"} else {"acp"}});
    if let Some(identity) = input.get("git_identity") {
        body["git_identity"] = identity.clone();
    }
    let first = !terminal && (chat.is_empty() || top && node.is_empty());
    if !terminal {
        body["model"] = model.into();
        body["effort"] = effort.into();
    }
    if first {
        body["id"] = format!("session-{}", start::random_hex(16).map_err(|e| e.1)?).into();
        body["first_message"] = prompt.into();
        body["first_images"] = images::json(&images);
    }
    let row = post(ctx, "/api/sessions", node, body)?;
    if !first && (!prompt.is_empty() || !images.is_empty()) {
        first_prompt(ctx, node, text(&row, "id"), prompt, images);
    }
    Ok(tools::session_view(&row))
}

fn reserve(
    ctx: &Ctx,
    parent: &str,
    node: &str,
    top: bool,
) -> Result<Option<std::sync::MutexGuard<'static, ()>>, String> {
    if parent.is_empty() && (!top || ctx.actor.chat.is_empty()) {
        return Ok(None);
    }
    let guard = STARTING.lock().map_err(|_| "session start unavailable")?;
    let (parent, node, chat) = (parent.to_owned(), node.to_owned(), ctx.actor.chat.clone());
    ctx.gateway(move |g| -> Result<(), String> {
        if top {
            let count = integer_query(g.db, br#"SELECT count(*) FROM sessions AS s JOIN sessions AS caller
              ON caller.id=? AND s.owner_email=caller.owner_email
              WHERE s.node_id=COALESCE(NULLIF(?,''),caller.node_id) AND s.parent_id='' AND s.ended_at=0 AND s.archived_at=0 AND s.conversation_state<>'idle'
              AND json_extract(s.started_by,'$.agent')<>''"#, &[&text_param(&chat),&text_param(&node)]).map_err(|_| "session start unavailable")?;
            if count.unwrap_or_default() >= MAX_RUNNING {
                return Err(format!("this account already runs {MAX_RUNNING} top-level chats started by agents"));
            }
            return Ok(());
        }
        let mut root = parent;
        for depth in 0..=MAX_DEPTH {
            if depth == MAX_DEPTH { return Err(format!("helpers can be at most {MAX_DEPTH} levels deep")); }
            let mut next = None;
            bound_rows(g.db,DB_PREPARE,b"SELECT parent_id FROM sessions WHERE id=?",&[&text_param(&root)],1,|row| {
                next = Some(db_string(row)?);
                Ok(())
            }).map_err(|_|"session start unavailable")?;
            let next = next.ok_or("parent session not found")?;
            if next.is_empty() { break; }
            root = next;
        }
        let count = integer_query(g.db, b"WITH RECURSIVE tree(id) AS (
          SELECT id FROM sessions WHERE parent_id=? UNION SELECT sessions.id FROM sessions JOIN tree ON sessions.parent_id=tree.id)
          SELECT count(*) FROM sessions WHERE id IN (SELECT id FROM tree) AND ended_at=0 AND archived_at=0 AND conversation_state<>'idle'", &[&text_param(&root)]).map_err(|_|"session start unavailable")?;
        if count.unwrap_or_default() >= MAX_RUNNING {
            return Err(format!("this chat already runs {MAX_RUNNING} helpers; stop one first"));
        }
        Ok(())
    })??;
    Ok(Some(guard))
}

fn first_prompt(ctx: &Ctx, node: &str, chat: &str, prompt: &str, images: Vec<images::Image>) {
    let Ok(logs) = ctx.gateway(|g| g.logs.hook.logs()) else {
        return;
    };
    let (node, chat, prompt) = (node.to_owned(), chat.to_owned(), prompt.to_owned());
    let actor = ctx.actor.clone();
    let mut event = crate::state::obs::Event::new(
        &logs.node,
        "gateway",
        "mcp.first_prompt",
        "first_prompt",
        &ctx.sender.traceparent(),
    );
    event.session_id = chat.clone();
    let event = Arc::new(Mutex::new(event));
    let sender = Link {
        sender: ctx.sender.sender.clone(),
        event: Arc::clone(&event),
    };
    let runtime = Arc::clone(&logs);
    if std::thread::Builder::new()
        .name("mcp.first_prompt".into())
        .spawn(move || {
            let ctx = Ctx {
                sender: &sender,
                actor: &actor,
            };
            let result = tasks::ask(&ctx, &node, &chat, &prompt, "", false, &images);
            let mut event = sender.event.lock().unwrap();
            if result.is_err() {
                event.fail("could not deliver the first prompt");
            }
            runtime.record(event.clone());
        })
        .is_err()
    {
        let mut event = event.lock().unwrap();
        event.fail("could not start first prompt delivery");
        logs.record(event.clone());
    }
}

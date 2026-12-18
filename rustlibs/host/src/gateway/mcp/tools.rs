// The tools the Rust gateway serves. Each mirrors its handler in internal/gateway/mcp/tools.go;
// most call the gateway's own REST route in-process as the MCP actor.
use super::*;
use serde_json::json;

// mcpPageSize keeps list pages far below codemode's 1 MB result limit.
const PAGE: usize = 50;

pub(super) fn call(ctx: &Ctx, name: &str, input: Value) -> Result<Value, String> {
    let actor = ctx.actor;
    let field = |key: &str| input[key].as_str().unwrap_or_default().to_owned();
    match name {
        "tell_agent" => {
            let actor = actor.clone();
            ctx.gateway(move |g| crew_threads::mcp_tell(g, &actor, input))??
                .finish()
        }
        "ask_owner" | "ask_agent" | "handoff" | "start_build" | "report_progress"
        | "post_update" | "recall" | "remember" | "forget" | "save_skill" | "update_charter" => {
            let (token, proof) = actor.crew_delivery.clone().ok_or("crew tool call denied")?;
            let chat = actor.chat.clone();
            if name == "start_build" {
                return ctx
                    .gateway(move |g| crew_threads::mcp_build(g, &chat, &token, &proof, input))??
                    .finish();
            }
            let name = name.to_owned();
            ctx.gateway(move |g| crew_threads::mcp_tool(g, &chat, &token, &proof, &name, input))?
        }
        "list_issues" => {
            let mut path = "/api/logs/issues".to_owned();
            if !field("status").is_empty() {
                path += &format!("?status={}", query(&field("status")));
            }
            let issues = get(ctx, &path)?;
            let (issues, next) = page(issues, &field("cursor"))?;
            Ok(with_cursor(json!({"issues": issues}), next))
        }
        "get_issue" => get(
            ctx,
            &format!("/api/logs/issues/{}", segment(&field("fingerprint"))),
        ),
        "resolve_issue" => {
            let body = json!({"version": field("version"), "note": field("note")});
            let path = format!(
                "/api/logs/issues/{}/resolve",
                segment(&field("fingerprint"))
            );
            decode(
                ctx.api(Method::Post, &path, body.to_string().into_bytes())
                    .map_err(|e| e.1)?,
            )
        }
        "get_trace" => {
            let mut values = vec![("after", field("cursor")), ("page", "1".to_owned())];
            if input["all_nodes"] == Value::Bool(true) {
                values.insert(0, ("all_nodes", "1".to_owned()));
            }
            let encoded: Vec<String> = values
                .iter()
                .map(|(k, v)| format!("{k}={}", query(v)))
                .collect();
            get(
                ctx,
                &format!(
                    "/api/logs/traces/{}?{}",
                    segment(&field("trace_id")),
                    encoded.join("&")
                ),
            )
        }
        "list_sessions" => {
            let mut sessions = match get(ctx, &on_node("/api/sessions", &field("node")))? {
                Value::Array(sessions) => sessions,
                _ => Vec::new(),
            };
            // A chat finds its own helpers on the first page, however long ago they were used.
            if !actor.chat.is_empty() {
                sessions.sort_by_key(|s| s["parent_id"].as_str() != Some(actor.chat.as_str()));
            }
            let (sessions, next) = page(Value::Array(sessions), &field("cursor"))?;
            let views: Vec<Value> = sessions
                .as_array()
                .into_iter()
                .flatten()
                .map(session_view)
                .collect();
            Ok(with_cursor(json!({"sessions": views}), next))
        }
        "start_session" | "run_helper" | "fork_session" => chats::call(ctx, name, input),
        "list_secrets" => list_secrets(ctx),
        "show" => show(ctx, &input),
        "list_apps" | "define_app" | "set_project_env" | "start_app" | "stop_app"
        | "read_app_logs" => apps::call(ctx, name, input),
        "get_attention" => attention(ctx),
        "send_message" => tasks::send_message(ctx, &input),
        "reply" => tasks::reply(ctx, &input),
        "tasks" => {
            let ids: Vec<String> = input["task_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Ok(json!({"tasks": tasks::list(ctx, &field("context_id"), &ids)?}))
        }
        "wait" => tasks::wait(ctx, &input),
        "respond_permission" => {
            refuse_agent(ctx)?;
            let (node, id, request_id) = (field("node"), field("session_id"), field("request_id"));
            let (request, _) = find_request(
                ctx,
                &node,
                &id,
                "permission",
                "permission_result",
                &request_id,
            )?;
            let mut option = field("option_id");
            for choice in &request.options {
                if option.is_empty()
                    && !field("decision").is_empty()
                    && choice["decision"] == input["decision"]
                {
                    option = choice["id"].as_str().unwrap_or_default().to_owned();
                }
            }
            if option.is_empty() {
                return Err("this request offers no option of that kind; pass option_id".into());
            }
            let body = json!({"option_id": option, "request_id": request_id});
            let path = on_node(
                &format!("/api/sessions/{}/conversation/permission", segment(&id)),
                &node,
            );
            answer_once(
                ctx,
                &node,
                &id,
                "permission",
                "permission_result",
                &request_id,
                &option,
                || ctx.api(Method::Post, &path, body.to_string().into_bytes()),
            )
        }
        "answer_question" => {
            refuse_agent(ctx)?;
            let (node, id, question) = (field("node"), field("session_id"), field("question_id"));
            let body = json!({"elicitation_id": question, "value": field("answer")});
            let path = on_node(
                &format!("/api/sessions/{}/conversation/elicitation", segment(&id)),
                &node,
            );
            answer_once(
                ctx,
                &node,
                &id,
                "question",
                "answer",
                &question,
                &field("answer"),
                || ctx.api(Method::Post, &path, body.to_string().into_bytes()),
            )
        }
        "cancel" => {
            if field("task_id").is_empty() == field("session_id").is_empty() {
                return Err("pass task_id or session_id".into());
            }
            if !field("task_id").is_empty() {
                return tasks::cancel(ctx, &field("task_id"));
            }
            agent_may_change(ctx, &field("node"), &field("session_id"))?;
            let body = if field("subagent").is_empty() {
                Vec::new()
            } else {
                json!({"subagent": field("subagent")})
                    .to_string()
                    .into_bytes()
            };
            let path = on_node(
                &format!(
                    "/api/sessions/{}/conversation/cancel",
                    segment(&field("session_id"))
                ),
                &field("node"),
            );
            decode(ctx.api(Method::Post, &path, body).map_err(|e| e.1)?)
        }
        "read_conversation" => {
            let since = match field("cursor").as_str() {
                "" => 0,
                cursor => cursor
                    .parse::<i64>()
                    .ok()
                    .filter(|s| *s >= 0)
                    .ok_or("invalid cursor")?,
            };
            let (entries, truncated) =
                conversation(ctx, &field("node"), &field("session_id"), since)?;
            let (items, next) = transcript::transcript(&entries);
            let mut out = with_cursor(
                json!({"items": items.iter().map(transcript::Item::json).collect::<Vec<_>>()}),
                next,
            );
            if truncated {
                out["truncated"] = true.into();
            }
            Ok(out)
        }
        "list_nodes" => Ok(json!({"nodes": get(ctx, "/api/nodes")?})),
        "list_recent_folders" => {
            let folders = get(ctx, &on_node("/api/recent", &field("node")))?;
            let folders: Vec<Value> = folders
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| {
                    let mut out = json!({"directory": f["directory"], "agent": f["harness"], "available": f["available"] == true});
                    for (from, to) in [("project_key", "project_key"), ("node_id", "node_id"), ("mode", "mode"), ("unavailable_reason", "unavailable_reason"), ("last_used", "last_used")] {
                        if f[from].as_str().is_some_and(|v| !v.is_empty() && v != "0001-01-01T00:00:00Z") {
                            out[to] = f[from].clone();
                        }
                    }
                    out
                })
                .collect();
            Ok(json!({"folders": if folders.is_empty() { Value::Null } else { folders.into() }}))
        }
        "get_limits" => get(ctx, &on_node("/api/limits", &field("node"))),
        "get_usage" => {
            let parse = |value: &str| {
                if value.is_empty() {
                    return Ok(None);
                }
                chrono::DateTime::parse_from_rfc3339(value)
                    .map(|date| Some(date.timestamp()))
                    .map_err(|_| "from and to must be RFC 3339 times")
            };
            let to = parse(&field("to"))?.unwrap_or_else(|| {
                chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).timestamp()
            });
            let from = parse(&field("from"))?.unwrap_or(to - 7 * 86400);
            let path = format!("/api/usage?from={from}&to={to}");
            let data = ctx.api(Method::Get, &path, Vec::new()).map_err(|e| e.1)?;
            if data.len() > RESULT_LIMIT / 3 {
                return Err("usage for this range is too large; narrow from and to".into());
            }
            Ok(json!({"usage": decode(data)?}))
        }
        "list_project_artifacts" => {
            let path = format!(
                "/api/projects/artifacts?directory={}",
                query(&field("directory"))
            );
            let data = ctx
                .api(Method::Get, &on_node(&path, &field("node")), Vec::new())
                .map_err(project_package_error)?;
            decode(data)
        }
        "save_project_package" => {
            let path = on_node("/api/library/packages", &field("node"));
            let mut input = input;
            input.as_object_mut().unwrap().remove("node");
            let data = ctx
                .api(Method::Post, &path, input.to_string().into_bytes())
                .map_err(project_package_error)?;
            decode(data)
        }
        "install_package" => {
            let body = json!({"directory": input["directory"], "spec": input["spec"]});
            let path = on_node("/api/packages", &field("node"));
            let data = ctx
                .api(Method::Post, &path, body.to_string().into_bytes())
                .map_err(|(_, message)| message)?;
            Ok(json!({"installed": decode(data)?["installed"] == true}))
        }
        "list_packages" => {
            let path = format!("/api/packages?directory={}", query(&field("directory")));
            Ok(json!({"packages": get(ctx, &on_node(&path, &field("node")))?}))
        }
        "list_chat_options" => {
            let values = [
                ("definition_root", field("directory")),
                ("harness", field("agent")),
                ("mode", field("mode")),
                ("model_fallback", "1".to_owned()),
                ("owner", field("node")),
            ];
            let encoded: Vec<String> = values
                .iter()
                .map(|(k, v)| format!("{k}={}", query(v)))
                .collect();
            let mut out = get(ctx, &format!("/api/agent-snapshot?{}", encoded.join("&")))?;
            let mut options = json!({});
            if out.get("config").is_some_and(|c| !c.is_null()) {
                options["config"] = out["config"].take();
            }
            options["identities"] = json!([]);
            if matches!(actor.kind.as_str(), "browser" | "mcp") && !actor.email.is_empty() {
                let email = actor.email.clone();
                let identities = ctx.gateway(move |g| {
                    let mut options = Vec::new();
                    bound_rows(g.db, DB_PREPARE, b"SELECT id,label,email FROM git_identities WHERE account=?1 AND EXISTS(SELECT 1 FROM users WHERE email=?1 AND disabled=0) ORDER BY created_at,id", &[&text_param(&email)], 3, |row| {
                        options.push(json!({"id": db_string(row)?, "label": db_string(row)?, "email": db_string(row)?}));
                        Ok(())
                    })
                    .inspect_err(|e| g.logs.hook.fail_msg(e))
                    .map(|_| options)
                })?;
                options["identities"] =
                    identities.map_err(|_| "Git identities unavailable")?.into();
            }
            Ok(options)
        }
        "read_terminal" => {
            let limit = input["limit"]
                .as_i64()
                .filter(|l| *l != 0)
                .unwrap_or(32 << 10);
            let path = format!(
                "/api/sessions/{}/output?offset={}&limit={limit}",
                segment(&field("session_id")),
                input["offset"].as_u64().unwrap_or(0)
            );
            get(ctx, &on_node(&path, &field("node")))
        }
        "write_terminal" => {
            if !actor.chat.is_empty() {
                return Err(AGENT_SCOPE.into());
            }
            let text = field("input");
            if text.is_empty() || text.len() > 32 << 10 {
                return Err("input must contain 1 to 32768 bytes".into());
            }
            let path = format!("/api/sessions/{}/input", segment(&field("session_id")));
            decode(
                ctx.api(
                    Method::Post,
                    &on_node(&path, &field("node")),
                    text.into_bytes(),
                )
                .map_err(|e| e.1)?,
            )
        }
        "stop_session" => {
            agent_may_change(ctx, &field("node"), &field("session_id"))?;
            let path = format!("/api/sessions/{}/stop", segment(&field("session_id")));
            decode(
                ctx.api(Method::Post, &on_node(&path, &field("node")), Vec::new())
                    .map_err(|e| e.1)?,
            )
        }
        "restart_session" => {
            let id = field("session_id");
            let path = |action: &str| {
                on_node(
                    &format!("/api/sessions/{}/{action}", segment(&id)),
                    &field("node"),
                )
            };
            // A stopped chat has no worker to restart; resuming it sends nothing to its agent, so any
            // chat's agent may revive its account's stopped chats. The resume route checks the account.
            if stored(ctx, &id)?
                .is_some_and(|info| info["transport"] == "acp" && view_state(&info) == "stopped")
            {
                let resumed = ctx.api(Method::Post, &path("resume"), br#"{"text":""}"#.to_vec());
                return resumed.map(|_| json!({"restarted": true})).map_err(|e| e.1);
            }
            agent_may_change(ctx, &field("node"), &id)?;
            let body = json!({"operation_id": field("operation_id")})
                .to_string()
                .into_bytes();
            decode(
                ctx.api(Method::Post, &path("restart"), body)
                    .map_err(|e| e.1)?,
            )
        }
        _ => Err(unserved(name)),
    }
}

// listSecrets: names of the account's sign-ins and connections; no field can carry a value.
fn list_secrets(ctx: &Ctx) -> Result<Value, String> {
    let agents = match ctx.api(Method::Get, "/api/agents/shared", Vec::new()) {
        Ok(data) => decode(data)?["agents"].clone(),
        Err((403, _)) => Value::Null,
        Err((_, message)) => return Err(message),
    };
    let agents = if agents.as_array().is_some_and(|a| !a.is_empty()) {
        agents
    } else {
        json!([])
    };
    let list = get(ctx, "/api/mcp/credentials")?;
    let mut connections = Vec::new();
    for credential in list["credentials"].as_array().into_iter().flatten() {
        let env = credential["kind"] == "env";
        let mut connection = json!({"id": credential["id"].as_str().unwrap_or_default(), "kind": credential["kind"].as_str().unwrap_or_default(), "label": credential["label"].as_str().unwrap_or_default(), "status": credential["status"].as_str().unwrap_or_default()});
        if env
            && credential["names"]
                .as_array()
                .is_some_and(|n| !n.is_empty())
        {
            connection["variables"] = credential["names"].clone();
        }
        let given = env
            && credential["plugins"]
                .as_array()
                .is_some_and(|p| p.iter().any(|p| p == "agentpack:agents"));
        connection["given_to_agents"] = given.into();
        connections.push(connection);
    }
    let mut github = Vec::new();
    let email = ctx.actor.email.clone();
    if !email.is_empty() {
        let sealed = "CASE WHEN json_valid(secret) THEN json_type(secret,'$.seal_format') IS NOT NULL ELSE 0 END";
        let sql = format!(
            "SELECT id,label,coalesce(secret->>'gh_login',''),coalesce(secret->'gh_scopes','[]') FROM git_identities WHERE account=?1 AND (CASE WHEN ({sealed}) THEN coalesce(secret->>'gh_connected',0) ELSE coalesce(secret->>'gh_token','')<>'' END) AND EXISTS(SELECT 1 FROM users WHERE email=?1 AND disabled=0) ORDER BY created_at,id"
        );
        let read = ctx.gateway(move |g| {
            let mut github = Vec::new();
            bound_rows(g.db, DB_PREPARE, sql.as_bytes(), &[&text_param(&email)], 4, |row| {
                let mut info = json!({"id": db_string(row)?, "label": db_string(row)?, "login": db_string(row)?});
                // Go decodes them into []string: null or a list of strings.
                let scopes: Value = serde_json::from_str(&db_string(row)?)
                    .ok()
                    .filter(|v: &Value| v.is_null() || v.as_array().is_some_and(|a| a.iter().all(Value::is_string)))
                    .ok_or("unreadable GitHub identity scopes")?;
                if scopes.as_array().is_some_and(|s| !s.is_empty()) {
                    info["scopes"] = scopes;
                }
                github.push(info);
                Ok(())
            })
            .inspect_err(|e| g.logs.hook.fail_msg(e))
            .map(|_| github)
        })?;
        github = read.map_err(|_| "GitHub identities unavailable")?;
    }
    Ok(json!({"agents": agents, "connections": connections, "github": github}))
}

// show adds a card to the calling chat: uploads its image and HTML to the chat, then the card.
fn show(ctx: &Ctx, input: &Value) -> Result<Value, String> {
    use crate::gateway::worker::conversation::{blobs, controls};
    use base64::Engine;
    if ctx.actor.chat.is_empty() {
        return Err("show is for a chat's agent: it adds a card to that chat".into());
    }
    let chat = stored(ctx, &ctx.actor.chat)?.ok_or("session not found")?;
    let title = input["title"].as_str().unwrap_or_default();
    let mut block = json!({"title": title});
    if input["markdown"].as_str().is_some_and(|m| !m.is_empty()) {
        block["markdown"] = input["markdown"].clone();
    }
    if input["table"].is_object() {
        block["table"] =
            json!({"columns": input["table"]["columns"], "rows": input["table"]["rows"]});
    }
    let html = input["html"].as_str().map(str::as_bytes);
    if let Some(html) = html {
        if html.is_empty() || html.len() > 512 << 10 {
            return Err("HTML must be 1 to 524288 bytes of UTF-8".into());
        }
        let height = input["height"].as_i64().unwrap_or(320).clamp(80, 2000);
        block["html"] = json!({"title": title, "height": height});
    } else if !input["height"].is_null() {
        return Err("height requires HTML".into());
    }
    const MAX_BLOB: usize = 20 << 20;
    let mut image = None;
    if input["image_path"].as_str().is_some_and(|p| !p.is_empty()) || input["image"].is_object() {
        let data = if input["image"].is_object() {
            let encoded = input["image"]["data"].as_str().unwrap_or_default();
            if encoded.len() / 4 * 3 > MAX_BLOB {
                return Err("an image holds at most 20 MiB".into());
            }
            base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| "image data is not base64")?
        } else {
            let name = std::path::Path::new(chat["directory"].as_str().unwrap_or_default())
                .join(input["image_path"].as_str().unwrap_or_default());
            let file = std::fs::File::open(&name)
                .map_err(|e| format!("image_path: open {}: {}", name.display(), go_error(&e)))?;
            let mut data = Vec::new();
            file.take(MAX_BLOB as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|e| format!("image_path: read {}: {}", name.display(), go_error(&e)))?;
            data
        };
        if data.is_empty() || data.len() > MAX_BLOB {
            return Err("an image holds 1 byte to 20 MiB".into());
        }
        let mime = blobs::mime(&data);
        if !mime.starts_with("image/") {
            return Err("only PNG, JPEG, GIF and WebP images can be shown".into());
        }
        block["image"] = json!({"mime": mime});
        image = Some(data);
    }
    controls::valid_block(&block).map_err(|(_, message)| message.to_owned())?;
    let path = format!("/api/sessions/{}/conversation/", segment(&ctx.actor.chat));
    let upload = |data: Vec<u8>, what: &str| -> Result<Value, String> {
        let stored = decode(
            ctx.api(Method::Post, &format!("{path}blobs"), data)
                .map_err(|e| format!("{what}: {}", e.1))?,
        )?;
        Ok(format!("sha256:{}", stored["sha"].as_str().unwrap_or_default()).into())
    };
    if let Some(data) = image {
        block["image"]["blob"] = upload(data, "image")?;
    }
    if let Some(html) = html {
        block["html"]["blob"] = upload(html.to_vec(), "HTML")?;
    }
    ctx.api(
        Method::Post,
        &format!("{path}show"),
        block.to_string().into_bytes(),
    )
    .map_err(|e| e.1)?;
    Ok(json!({"shown": true}))
}

// Go's text for the common file errors, as os.PathError reports them.
fn go_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "no such file or directory".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        std::io::ErrorKind::IsADirectory => "is a directory".into(),
        _ => error.to_string(),
    }
}

// conversation reads a chat's log after since, and whether older entries are gone.
fn conversation(ctx: &Ctx, node: &str, id: &str, since: i64) -> Result<(Vec<Value>, bool), String> {
    let path = format!("/api/sessions/{}/conversation?since={since}", segment(id));
    let (body, headers) = ctx
        .fetch(Method::Get, &on_node(&path, node), Vec::new())
        .map_err(|e| e.1)?;
    let entries = serde_json::Deserializer::from_slice(&body)
        .into_iter::<Value>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("unexpected conversation: {e}"))?;
    let truncated = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("X-Agentpack-Truncated") && v == "true");
    Ok((entries, truncated))
}

// refuseAgent: only a person answers prompts and questions.
fn refuse_agent(ctx: &Ctx) -> Result<(), String> {
    if ctx.actor.chat.is_empty() {
        return Ok(());
    }
    Err("only a person can answer permission prompts and questions".into())
}

// findRequest returns a request item and the answer it already has, if any.
fn find_request(
    ctx: &Ctx,
    node: &str,
    session: &str,
    kind: &str,
    result: &str,
    id: &str,
) -> Result<(transcript::Item, String), String> {
    let (entries, _) = conversation(ctx, node, session, 0)?;
    let mut request = None;
    let mut answered = String::new();
    for item in entries
        .iter()
        .filter_map(transcript::item)
        .filter(|item| item.id == id)
    {
        if item.kind == kind {
            request = Some(item);
        } else if item.kind == result {
            answered = item.text;
        }
    }
    let request = request.ok_or_else(|| {
        format!(
            "no {} {id:?} in this chat's retained history",
            kind.replace('_', " ")
        )
    })?;
    Ok((request, answered))
}

// answerOnce makes answers idempotent: repeating an applied answer succeeds without a change.
#[allow(clippy::too_many_arguments)]
fn answer_once(
    ctx: &Ctx,
    node: &str,
    session: &str,
    kind: &str,
    result: &str,
    id: &str,
    value: &str,
    send: impl FnOnce() -> Result<Vec<u8>, (u16, String)>,
) -> Result<Value, String> {
    let mut error = None;
    let mut answered = match find_request(ctx, node, session, kind, result, id) {
        Ok((_, answered)) => answered,
        Err(e) => {
            error = Some(e);
            String::new()
        }
    };
    if error.is_none() && answered.is_empty() {
        if let Err((status, message)) = send() {
            if status == 409 {
                answered = find_request(ctx, node, session, kind, result, id)
                    .map(|(_, a)| a)
                    .unwrap_or_default();
            }
            error = Some(message);
        }
    }
    if answered == value {
        return Ok(json!({"answered": true, "already": true, "option_id": value}));
    }
    if !answered.is_empty() {
        return Err(format!("already answered: {answered}"));
    }
    if let Some(error) = error {
        return Err(error);
    }
    let mut out = json!({"answered": true});
    if !value.is_empty() {
        out["option_id"] = value.into();
    }
    Ok(out)
}

// get_attention: the sessions that need you, with the requests the first reachable ones wait on.
fn attention(ctx: &Ctx) -> Result<Value, String> {
    let all = get(ctx, "/api/sessions")?;
    let mut sessions: Vec<Value> = all
        .as_array()
        .into_iter()
        .flatten()
        .map(session_view)
        .filter(|view| view["state"] == "needs_you")
        .collect();
    // Detail for the first few reachable ones keeps the call quick; the rest are listed with their state.
    for view in sessions.iter_mut().take(10) {
        if view["reachable"] == true {
            let waiting = waiting(ctx, view["id"].as_str().unwrap_or_default());
            if !waiting.is_empty() {
                view["waiting"] = waiting.into();
            }
        }
    }
    let line = |session: &Value| {
        let mut who = crate::gateway::worker::conversation::display_name(
            session["agent"].as_str().unwrap_or_default(),
        )
        .to_owned();
        let directory = session["directory"].as_str().unwrap_or_default();
        if !directory.is_empty() {
            let folder = std::path::Path::new(directory)
                .file_name()
                .map_or(directory.to_owned(), |f| f.to_string_lossy().into_owned());
            who += &format!(" in {folder}");
        }
        match session["waiting"].as_array().and_then(|w| w.first()) {
            None => format!("{who} is waiting for you."),
            Some(request) if request["kind"] == "question" => format!(
                "{who} asks: {}",
                tasks::clip(request["text"].as_str().unwrap_or_default(), 120)
            ),
            Some(request) => format!(
                "{who} asks permission: {}.",
                tasks::clip(request["text"].as_str().unwrap_or_default(), 120)
            ),
        }
    };
    let summary = match sessions.len() {
        0 => "Nothing needs you.".to_owned(),
        1 => format!("One session needs you. {}", line(&sessions[0])),
        count => {
            let mut lines = vec![format!("{count} sessions need you.")];
            lines.extend(sessions.iter().take(3).map(line));
            if count > 3 {
                lines.push(format!("And {} more.", count - 3));
            }
            lines.join(" ")
        }
    };
    Ok(json!({"summary": summary, "sessions": sessions}))
}

// waiting lists the permission requests and questions a chat waits on.
fn waiting(ctx: &Ctx, id: &str) -> Vec<Value> {
    let Ok((entries, _)) = conversation(ctx, "", id, 0) else {
        return Vec::new(); // the session item still says it needs you
    };
    let mut thread = crate::gateway::worker::conversation::reduce::Thread::default();
    for entry in &entries {
        thread.apply(entry);
    }
    thread
        .state
        .items
        .iter()
        .filter_map(|request| {
            let kind = match request["kind"].as_str()? {
                "permission" => "permission_request",
                "elicitation" => "elicitation",
                _ => return None,
            };
            transcript::item(&json!({"kind": kind, "payload": request["data"]}))
                .map(|item| item.json())
        })
        .collect()
}

pub(super) const AGENT_SCOPE: &str = "a chat's agent can change only itself and the helper chats it started, and cannot use terminals";

// The stored session as /api/sessions/{id} shows it, or None.
pub(super) fn stored(ctx: &Ctx, id: &str) -> Result<Option<Value>, String> {
    let id = id.to_owned();
    ctx.gateway(move |g| {
        let local = mesh::node_id(g.db).ok()?;
        let row = saved_sessions::lookup(g.db, &id, false, &local).ok()??;
        serde_json::to_value(row).ok()
    })
}

// agentMayChange keeps an in-chat agent to its own tree: it stops, restarts and cancels only itself
// and its helpers, on any machine.
fn agent_may_change(ctx: &Ctx, node: &str, id: &str) -> Result<(), String> {
    let chat = &ctx.actor.chat;
    if chat.is_empty() || id == chat && node.is_empty() {
        return Ok(());
    }
    let mut id = id.to_owned();
    for _ in 0..=2 {
        if id.is_empty() {
            break;
        }
        let Some(info) = stored(ctx, &id)? else { break };
        let parent = info["parent_id"].as_str().unwrap_or_default();
        if parent == chat {
            return Ok(());
        }
        id = parent.to_owned();
    }
    Err(AGENT_SCOPE.into())
}

fn project_package_error((status, message): (u16, String)) -> String {
    if status == 404
        && !serde_json::from_str::<Value>(&message)
            .is_ok_and(|value| value["code"].as_str().is_some_and(|code| !code.is_empty()))
    {
        return "needs_update: The selected gateway lacks this capability or the owner account is required.".into();
    }
    message
}

fn unserved(name: &str) -> String {
    format!("{name} is not served by this gateway yet")
}

pub(super) fn get(ctx: &Ctx, path: &str) -> Result<Value, String> {
    decode(ctx.api(Method::Get, path, Vec::new()).map_err(|e| e.1)?)
}

// ServeAPI routes a call to another machine with ?node=, as the browser does.
pub(super) fn on_node(path: &str, node: &str) -> String {
    if node.is_empty() {
        return path.to_owned();
    }
    let separator = if path.contains('?') { '&' } else { '?' };
    format!("{path}{separator}node={}", query(node))
}

pub(super) fn decode(data: Vec<u8>) -> Result<Value, String> {
    serde_json::from_slice(&data).map_err(|e| format!("unexpected gateway answer: {e}"))
}

fn with_cursor(mut out: Value, next: String) -> Value {
    if !next.is_empty() {
        out["next_cursor"] = next.into();
    }
    out
}

// page returns one page of items; the cursor is the offset of the next page. A JSON null (Go's
// nil slice) stays null.
fn page(items: Value, cursor: &str) -> Result<(Value, String), String> {
    let Value::Array(items) = items else {
        return if cursor.is_empty() || cursor == "0" {
            Ok((Value::Null, String::new()))
        } else {
            Err("invalid cursor".into())
        };
    };
    let start = if cursor.is_empty() {
        0
    } else {
        cursor
            .parse::<usize>()
            .ok()
            .filter(|s| *s <= items.len())
            .ok_or("invalid cursor")?
    };
    let end = items.len().min(start + PAGE);
    let next = if end < items.len() {
        end.to_string()
    } else {
        String::new()
    };
    Ok((Value::Array(items[start..end].to_vec()), next))
}

pub(super) fn query(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes())
        .collect::<String>()
        .replace('*', "%2A")
        .replace("%7E", "~")
}

// url.PathEscape.
pub(super) fn segment(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'$'
            | b'&'
            | b'+'
            | b','
            | b':'
            | b';'
            | b'='
            | b'@' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// viewState: a session's chat state.
pub(super) fn view_state(info: &Value) -> &str {
    let conversation = info["conversation_state"].as_str().unwrap_or_default();
    if conversation == "starting" {
        "starting"
    } else if !info["ended_at"].is_null() || info["state"]["running"] != Value::Bool(true) {
        "stopped"
    } else if matches!(conversation, "needs_you" | "working") {
        conversation
    } else {
        "idle"
    }
}

// sessionView: the compact session every session tool returns.
pub(super) fn session_view(info: &Value) -> Value {
    let text = |key: &str| info[key].as_str().unwrap_or_default();
    let name = if text("name").is_empty() {
        text("title")
    } else {
        text("name")
    };
    let state = view_state(info);
    let mut view = serde_json::Map::new();
    view.insert("id".into(), text("id").into());
    if !text("node_id").is_empty() {
        view.insert("node_id".into(), text("node_id").into());
    }
    if !name.is_empty() {
        view.insert("name".into(), name.into());
    }
    view.insert("agent".into(), text("harness").into());
    view.insert("directory".into(), text("directory").into());
    if !text("mode").is_empty() {
        view.insert("mode".into(), text("mode").into());
    }
    view.insert("chat".into(), (text("transport") == "acp").into());
    view.insert("state".into(), state.into());
    if !text("parent_id").is_empty() {
        view.insert("parent_id".into(), text("parent_id").into());
    }
    if info["tools"] == Value::Bool(true) {
        view.insert("tools".into(), true.into());
    }
    view.insert(
        "reachable".into(),
        (info["reachable"] == Value::Bool(true)).into(),
    );
    for (from, to) in [
        ("last_used", "last_used"),
        ("waiting", "background"),
        ("last_event_at", "last_event_at"),
    ] {
        if !info[from].is_null() && info[from] != json!([]) {
            view.insert(to.into(), info[from].clone());
        }
    }
    Value::Object(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_escapes_like_go() {
        let items = Value::Array((0..120).map(Value::from).collect());
        let (first, next) = page(items.clone(), "").unwrap();
        assert_eq!((first.as_array().unwrap().len(), next.as_str()), (50, "50"));
        let (last, next) = page(items.clone(), "100").unwrap();
        assert_eq!((last.as_array().unwrap().len(), next.as_str()), (20, ""));
        assert!(page(items, "121").is_err());
        assert_eq!(page(Value::Null, "").unwrap().0, Value::Null);
        assert_eq!(query("a b*~/"), "a+b%2A~%2F");
        assert_eq!(segment("a b/c+d"), "a%20b%2Fc+d");
        let view = session_view(
            &json!({"id": "s", "harness": "codex", "directory": "/d", "transport": "acp", "state": {"running": true}, "conversation_state": "working", "title": "T", "waiting": [{"kind": "wake"}]}),
        );
        assert_eq!(
            view,
            json!({"id": "s", "name": "T", "agent": "codex", "directory": "/d", "chat": true, "state": "working", "reachable": false, "background": [{"kind": "wake"}]})
        );
    }
}

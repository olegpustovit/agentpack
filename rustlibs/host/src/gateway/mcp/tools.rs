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
        "list_secrets" => list_secrets(ctx),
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
        let sql = format!("SELECT id,label,coalesce(secret->>'gh_login',''),coalesce(secret->'gh_scopes','[]') FROM git_identities WHERE account=?1 AND (CASE WHEN ({sealed}) THEN coalesce(secret->>'gh_connected',0) ELSE coalesce(secret->>'gh_token','')<>'' END) AND EXISTS(SELECT 1 FROM users WHERE email=?1 AND disabled=0) ORDER BY created_at,id");
        let read = ctx.gateway(move |g| {
            let mut github = Vec::new();
            bound_rows(g.db, DB_PREPARE, sql.as_bytes(), &[&text_param(&email)], 4, |row| {
                let mut info = json!({"id": db_string(row)?, "label": db_string(row)?, "login": db_string(row)?});
                let scopes: Value = serde_json::from_str(&db_string(row)?)
                    .map_err(|_| "unreadable GitHub identity scopes")?;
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

const AGENT_SCOPE: &str = "a chat's agent can change only itself and the helper chats it started, and cannot use terminals";

// The stored session as /api/sessions/{id} shows it, or None.
fn stored(ctx: &Ctx, id: &str) -> Result<Option<Value>, String> {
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

fn unserved(name: &str) -> String {
    format!("{name} is not served by this gateway yet")
}

fn get(ctx: &Ctx, path: &str) -> Result<Value, String> {
    decode(ctx.api(Method::Get, path, Vec::new()).map_err(|e| e.1)?)
}

// ServeAPI routes a call to another machine with ?node=, as the browser does.
fn on_node(path: &str, node: &str) -> String {
    if node.is_empty() {
        return path.to_owned();
    }
    let separator = if path.contains('?') { '&' } else { '?' };
    format!("{path}{separator}node={}", query(node))
}

fn decode(data: Vec<u8>) -> Result<Value, String> {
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

fn query(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes())
        .collect::<String>()
        .replace('*', "%2A")
        .replace("%7E", "~")
}

// url.PathEscape.
fn segment(text: &str) -> String {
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
fn view_state(info: &Value) -> &str {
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
fn session_view(info: &Value) -> Value {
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

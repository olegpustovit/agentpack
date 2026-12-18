// The agentpack MCP server at /mcp: OAuth clients and each chat's own bearer, the stateless
// JSON transport of the Go SDK (StreamableHTTPOptions{Stateless, JSONResponse}), and the tools.
// Tool names, schemas and descriptions come from tools.json, which TestToolInventory writes from
// the Go servers, so both hosts publish the same list. Mirrors internal/gateway/mcp.
mod apps;
mod chats;
pub(super) mod code;
mod connected;
pub(super) mod oauth;
pub(super) mod tasks;
mod tools;
mod transcript;

use super::*;
use routes::{Policy, Router};
use std::sync::LazyLock;
use std::time::Duration;

// Base64 plus JSON and message text.
const MESSAGE_LIMIT: u64 = 12 << 20;
// Every tool result stays inside codemode's 1 MB limit.
const RESULT_LIMIT: usize = 1 << 20;
// MCP requests in flight; each holds a thread, not the receiver.
const MAX_ACTIVE: usize = 32;
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const SUPPORTED: &str = "2026-07-28,2025-11-25,2025-06-18,2025-03-26,2024-11-05";
const APP_TOOLS: [&str; 6] = [
    "list_apps",
    "define_app",
    "set_project_env",
    "start_app",
    "stop_app",
    "read_app_logs",
];

static SERVERS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("tools.json")).expect("valid tools.json"));
static ROUTER: LazyLock<Router> = LazyLock::new(Router::new);

// The verified caller of an MCP request: an OAuth client acting for an account, or a chat's agent
// acting for the account that started the chat.
#[derive(Clone, Default)]
pub(super) struct Actor {
    pub kind: String,
    pub email: String,
    pub incarnation: String,
    pub owner: bool,
    pub chat: String,
    // A person's client on this machine's loopback origin may attach images by absolute path.
    pub local_paths: bool,
    pub crew_delivery: Option<(zeroize::Zeroizing<String>, zeroize::Zeroizing<String>)>,
}

fn owner(db: &mut Handle, email: &str, incarnation: &str) -> Result<bool, Failure> {
    let owner = integer_query(db, b"SELECT EXISTS (SELECT 1 FROM users WHERE email=? AND incarnation=? AND role='owner' AND disabled=0)", &[&text_param(email), &text_param(incarnation)]).map_err(|_| UNAVAILABLE)?;
    Ok(owner == Some(1))
}

// GET and POST /mcp for OAuth clients; Go's mcp.Server.handler before the SDK.
pub(super) fn serve(g: &mut Gateway, request: Request, call: &Call) {
    let base = oauth::base_url(g, &request);
    if unique_header(&request, "Origin")
        .ok()
        .flatten()
        .is_some_and(|o| !o.is_empty() && o != base)
    {
        return call.finish(request, Ok(oauth::oauth_error(403, "invalid_origin")));
    }
    let Some(verified) = oauth::authenticate(g, &request) else {
        let reply = oauth::oauth_error(401, "invalid_token");
        return call.finish(request, Ok(add(reply, "WWW-Authenticate", &format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"agentpack\""))));
    };
    let owner = match owner(g.db, &verified.email, &verified.incarnation) {
        Ok(owner) => owner,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let actor = Actor {
        kind: "mcp".into(),
        email: verified.email,
        incarnation: verified.incarnation,
        owner,
        local_paths: browser_auth::client_address(&request).1 && !request.secure,
        ..Actor::default()
    };
    start(g, request, actor, "std", |request, reply| {
        http::respond(request, reply)
    });
}

// A chat's own agentpack tools credential: loopback only, never through a proxy, and the token
// file written for that chat. The agent acts as the account that started the chat.
pub(super) fn serve_chat(g: &mut Gateway, request: Request) {
    let chat = |request: Request, reply: Reply| {
        let _ = request.respond(private_headers(reply, true));
    };
    match chat_caller(g, &request) {
        Ok(Some((actor, flavour))) => start(g, request, actor, flavour, chat),
        Ok(None) => chat(request, oauth::oauth_error(401, "invalid_token")),
        Err(_) => {
            g.logs.hook.fail_msg("read chat tools session failed");
            chat(request, oauth::oauth_error(401, "invalid_token"))
        }
    }
}

// The verified request leaves the receiver thread: its body, its JSON-RPC exchange and any
// waiting run on a bounded MCP thread, which reaches the gateway in short steps (on_gateway).
fn start(
    g: &mut Gateway,
    mut request: Request,
    actor: Actor,
    flavour: &'static str,
    respond: fn(Request, Reply),
) {
    let Some(slot) = worker_conversation::DispatchSlot::take(&g.mcp.active, MAX_ACTIVE) else {
        return respond(request, text(503, "too many MCP requests"));
    };
    // The request's own obs event: obs.From(ctx) of the Go handler.
    let link = Link {
        sender: g.mesh.sender.clone(),
        event: g.logs.hook.current.borrow().clone(),
    };
    let spawned = std::thread::Builder::new()
        .name("mcp".into())
        .spawn(move || {
            let _slot = slot;
            let reply = transport(&link, &mut request, &actor, flavour);
            respond(request, reply);
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("start MCP request thread failed");
    }
}

// Link is how an MCP thread reaches the gateway: the event channel, and the obs event of the
// request it serves, so a step's failures land on that request's trace and no other.
#[derive(Clone)]
pub(super) struct Link {
    sender: mesh::Sender,
    event: Arc<std::sync::Mutex<crate::state::obs::Event>>,
}

impl Link {
    // The W3C traceparent of the request, for the calls it makes in-process.
    fn traceparent(&self) -> String {
        let event = self.event.lock().unwrap();
        format!("00-{}-{}-01", event.trace_id, event.span_id)
    }
}

// on_gateway runs one step of an MCP request on the receiver thread, which owns the database
// and the route table, and waits for its result. Never call it on the receiver thread.
fn on_gateway<T: Send + 'static>(
    link: &Link,
    work: impl FnOnce(&mut Gateway) -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let event = Arc::clone(&link.event);
    link.sender.post(Box::new(move |g, _| {
        let previous = g.logs.hook.current.replace(event);
        let out = work(g);
        g.logs.hook.current.replace(previous);
        let _ = tx.send(out);
    }));
    rx.recv().ok()
}

fn chat_caller(
    g: &mut Gateway,
    request: &Request,
) -> Result<Option<(Actor, &'static str)>, Failure> {
    let loopback = request
        .remote_addr()
        .is_some_and(|a| a.ip().to_canonical().is_loopback());
    let forwarded = request
        .headers()
        .iter()
        .any(|h| h.field.equiv("X-Forwarded-For") || h.field.equiv("Forwarded"));
    if http::route_path(request.url()).ok().as_deref() != Some("/mcp") || !loopback || forwarded {
        return Ok(None);
    }
    let Some(token) = unique_header(request, "Authorization")
        .ok()
        .flatten()
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return Ok(None);
    };
    let id = token.split('.').next().unwrap_or_default();
    if !worker::valid_id(id) {
        return Ok(None);
    }
    let stored = zeroize::Zeroizing::new(
        worker_conversation::read_private_session_file(g.archive.home, id, "tools.token")
            .unwrap_or_default(),
    );
    if stored.is_empty()
        || !bool::from(subtle::ConstantTimeEq::ct_eq(
            stored.as_slice(),
            token.as_bytes(),
        ))
    {
        return Ok(None);
    }
    let local = mesh::node_id(g.db)?;
    let Some(row) = saved_sessions::lookup(g.db, id, false, &local)? else {
        return Ok(None);
    };
    let Some(started) = row.started_by() else {
        return Ok(None);
    };
    let owner = owner(g.db, &started.user, &started.incarnation)?;
    let actor = Actor {
        kind: started.kind.clone(),
        email: started.user.clone(),
        incarnation: started.incarnation.clone(),
        owner,
        chat: id.to_owned(),
        local_paths: false,
        crew_delivery: row.turn_chat().then(|| {
            let proof = unique_header(request, "Agentpack-Crew-Delivery")
                .ok()
                .flatten()
                .unwrap_or_default();
            (
                zeroize::Zeroizing::new(token.to_owned()),
                zeroize::Zeroizing::new(proof.to_owned()),
            )
        }),
    };
    let flavour = match (row.crew(), row.code_mode()) {
        (true, true) => "crew_code",
        (true, false) => "crew",
        (false, true) => "code",
        (false, false) => "std",
    };
    Ok(Some((actor, flavour)))
}

fn text(status: u16, message: &str) -> Reply {
    error(status, message)
}

// The stateless streamable HTTP transport with JSON responses.
fn transport(sender: &Link, request: &mut Request, actor: &Actor, flavour: &str) -> Reply {
    let version = unique_header(request, "Mcp-Protocol-Version")
        .ok()
        .flatten()
        .unwrap_or("")
        .to_owned();
    if !version.is_empty()
        && !SUPPORTED.split(',').any(|v| v == version)
        && version.as_str() < "2026-07-28"
    {
        return text(
            400,
            &format!("Bad Request: Unsupported protocol version (supported versions: {SUPPORTED})"),
        );
    }
    if *request.method() != Method::Post {
        return add(text(405, "Method Not Allowed"), "Allow", "POST");
    }
    if request
        .body_length()
        .is_some_and(|n| n as u64 > MESSAGE_LIMIT)
    {
        return text(
            413,
            "request exceeds 12 MiB; message images can total at most 8 MiB before base64 encoding",
        );
    }
    let media = unique_header(request, "Content-Type")
        .ok()
        .flatten()
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media != "application/json" {
        return text(415, "Content-Type must be 'application/json'");
    }
    let accept: Vec<String> = request
        .headers()
        .iter()
        .filter(|h| h.field.equiv("Accept"))
        .flat_map(|h| {
            h.value
                .as_str()
                .split(',')
                .map(|s| {
                    s.split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let any = accept.iter().any(|a| a == "*/*");
    if !(any
        || accept
            .iter()
            .any(|a| a == "application/json" || a == "application/*"))
        || !(any
            || accept
                .iter()
                .any(|a| a == "text/event-stream" || a == "text/*"))
    {
        return text(
            400,
            "Accept must contain both 'application/json' and 'text/event-stream'",
        );
    }
    let mut body = Vec::new();
    if request
        .as_reader()
        .take(MESSAGE_LIMIT + 1)
        .read_to_end(&mut body)
        .is_err()
    {
        return text(400, "failed to read body");
    }
    if body.len() as u64 > MESSAGE_LIMIT {
        return text(413, &format!("request body exceeds {MESSAGE_LIMIT} bytes"));
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(e) => return text(400, &format!("malformed payload: {e}")),
    };
    let version = if version.is_empty() {
        "2025-03-26".to_owned()
    } else {
        version
    };
    let (messages, batch) = match message {
        Value::Array(messages) => (messages, true),
        message => (vec![message], false),
    };
    if batch && version.as_str() >= "2025-06-18" {
        return text(
            400,
            &format!(
                "JSON-RPC batching is not supported in 2025-06-18 and later (request version: {version})"
            ),
        );
    }
    if messages.is_empty() {
        return text(400, "malformed payload: empty batch");
    }
    // Every request is checked before any runs; responses and notifications need no answer.
    let mut calls = Vec::new();
    for message in &messages {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        let call = CALLS.contains(&method);
        match message.get("id") {
            None | Some(Value::Null) if call => {
                return text(400, &format!("invalid request: missing id for {method:?}"));
            }
            None | Some(Value::Null) => continue,
            Some(_) if !call => {
                return text(
                    400,
                    &format!("JSON RPC not handled: {method:?} unsupported"),
                );
            }
            Some(id) => calls.push((id, method, message.get("params").unwrap_or(&Value::Null))),
        }
    }
    if calls.is_empty() {
        return Response::from_data(Vec::new()).with_status_code(202);
    }
    let mut responses: Vec<Value> = calls
        .into_iter()
        .map(|(id, method, params)| {
            let mut response = serde_json::json!({"jsonrpc": "2.0", "id": id});
            let body = answer(sender, actor, flavour, method, params);
            response
                .as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            response
        })
        .collect();
    let body = if batch {
        Value::Array(responses)
    } else {
        responses.remove(0)
    };
    let reply = json_response(serde_json::to_string(&body).unwrap_or_default());
    add(reply, "Cache-Control", "no-cache, no-transform")
}

// The methods this server answers.
const CALLS: [&str; 7] = [
    "initialize",
    "ping",
    "logging/setLevel",
    "resources/list",
    "prompts/list",
    "tools/list",
    "tools/call",
];

// answer is one call's result or error object.
fn answer(sender: &Link, actor: &Actor, flavour: &str, method: &str, params: &Value) -> Value {
    let server = &SERVERS[flavour];
    let error =
        |code: i64, message: &str| serde_json::json!({"error": {"code": code, "message": message}});
    let result = |value: Value| serde_json::json!({"result": value});
    match method {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or("");
            let negotiated = if VERSIONS.contains(&requested) {
                requested
            } else {
                VERSIONS[0]
            };
            result(
                serde_json::json!({"capabilities": {"logging": {}, "tools": {"listChanged": true}}, "instructions": server["instructions"], "protocolVersion": negotiated, "serverInfo": {"name": "agentpack", "version": "1"}}),
            )
        }
        "resources/list" => {
            result(serde_json::json!({"ttlMs": 0, "cacheScope": "public", "resources": []}))
        }
        "prompts/list" => {
            result(serde_json::json!({"ttlMs": 0, "cacheScope": "public", "prompts": []}))
        }
        "tools/list" => {
            if params["cursor"].as_str().is_some_and(|c| !c.is_empty()) {
                return error(-32602, "invalid params");
            }
            let mut list = server["list"].clone();
            if let Some(tools) = list["tools"].as_array_mut() {
                tools.retain(|tool| {
                    let name = tool["name"].as_str().unwrap_or("");
                    !(name == "show" && actor.kind == "mcp" && actor.chat.is_empty()
                        || APP_TOOLS.contains(&name) && !actor.owner)
                });
                if let Some(execute) = tools.iter_mut().find(|t| t["name"] == "execute") {
                    let ctx = Ctx { sender, actor };
                    let connected = connected::list(&ctx).unwrap_or_default();
                    if !connected.is_empty() {
                        let mut description = execute["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
                        connected::describe(&mut description, &connected);
                        execute["description"] = description.into();
                    }
                }
            }
            result(list)
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let Some(tool) = server["list"]["tools"]
                .as_array()
                .and_then(|tools| tools.iter().find(|t| t["name"] == name))
            else {
                return error(-32602, &format!("unknown tool {name:?}"));
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Value::Object(Default::default()),
                Some(arguments) => arguments.clone(),
            };
            if let Err(problem) = schema::validate(&tool["inputSchema"], &arguments) {
                return result(tool_error(&format!(
                    "validating \"arguments\": validating root: {problem}"
                )));
            }
            result(call_tool(sender, actor, flavour, name, arguments))
        }
        _ => result(serde_json::json!({})), // ping, logging/setLevel
    }
}

fn tool_error(message: &str) -> Value {
    serde_json::json!({"content": [{"type": "text", "text": message}], "isError": true})
}

// guardToolCalls: the chat's tools switch, then the tool, then the result bound.
fn call_tool(sender: &Link, actor: &Actor, flavour: &str, name: &str, arguments: Value) -> Value {
    let ctx = Ctx { sender, actor };
    if let Err(message) = ctx.tools_enabled() {
        return tool_error(&message);
    }
    let result = if matches!(name, "execute" | "wait_cell" | "tool_search") {
        code::call(&ctx, flavour, name, arguments).unwrap_or_else(|e| tool_error(&e))
    } else {
        match tools::call(&ctx, name, arguments) {
            Ok(out) => {
                let text =
                    saved_sessions::escape_json(&serde_json::to_string(&out).unwrap_or_default());
                serde_json::json!({"content": [{"type": "text", "text": text}], "structuredContent": out})
            }
            Err(message) => tool_error(&message),
        }
    };
    if serde_json::to_string(&result).map_or(true, |data| data.len() > RESULT_LIMIT) {
        return tool_error("result exceeds 1 MB; narrow the request or follow next_cursor");
    }
    result
}

// What a tool runs with on its MCP thread: the caller, and steps on the gateway.
pub(super) struct Ctx<'a> {
    sender: &'a Link,
    pub actor: &'a Actor,
}

// mcpResponse is byte-bounded like Go's: a larger answer fails the call.
const RESPONSE_LIMIT: usize = 4 << 20;
// Go bounds each in-process call with a two-minute context.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

impl Ctx<'_> {
    fn tools_enabled(&self) -> Result<(), String> {
        self.crew_delivery()?;
        if self.actor.chat.is_empty() {
            return Ok(());
        }
        let chat = self.actor.chat.clone();
        match self.gateway(move |g| {
            integer_query(
                g.db,
                b"SELECT tools FROM sessions WHERE id=?",
                &[&text_param(&chat)],
            )
        })? {
            Ok(Some(1)) => Ok(()),
            Ok(_) => Err("agentpack tools are off for this chat".into()),
            Err(_) => Err("gateway operation failed".into()),
        }
    }

    fn crew_delivery(&self) -> Result<(), String> {
        let Some((bearer, proof)) = self.actor.crew_delivery.clone() else {
            return Ok(());
        };
        let denied = "crew tool call denied";
        if proof.is_empty() || !self.actor.owner {
            return Err(denied.into());
        }
        let chat = self.actor.chat.clone();
        let account = self.actor.incarnation.clone();
        let authorized = self.gateway(move |g| {
            let Some((operation, _)) = proof.split_once('.') else { return false; };
            if !worker_conversation::WorkerRecord::load(g.archive.home,&chat).is_ok_and(|rec|rec.proves_crew_delivery(g.archive.home,&bearer,operation,&proof)) {
                return false;
            }
            let mut active = false;
            let result = bound_rows(g.db,DB_PREPARE,br#"
                SELECT t.id, json_extract(t.execution,'$.attempt')
                FROM crew_turns t JOIN sessions s ON s.id=?1 JOIN users u ON u.incarnation=t.account
                JOIN crew_threads h ON h.id=t.thread_id AND h.account=t.account
                JOIN crew_members m ON m.thread_id=t.thread_id AND m.account=t.account AND m.agent_id=t.agent_id
                JOIN crew_agents a ON a.id=t.agent_id AND a.account=t.account
                WHERE u.incarnation=?2 AND u.disabled=0 AND u.role='owner'
                AND json_extract(t.execution,'$.status')='running' AND json_type(t.execution,'$.attempt')='integer'
                AND json_extract(t.execution,'$.session_id')=s.id AND json_type(t.execution,'$.receipt')='object'
                AND s.archived_at=0 AND s.ended_at=0 AND s.closed_at=0 AND s.tools=1 AND s.transport='acp'
                AND s.node_id=(SELECT node_id FROM local_node WHERE id=1) AND s.node_id=h.node_id
                AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0
                AND coalesce(json_extract(a.spec,'$.retired_at'),0)=0 AND json_extract(m.spec,'$.active')=1
                AND json_extract(s.started_by,'$.incarnation')=u.incarnation AND json_extract(s.started_by,'$.user')=u.email
                AND json_extract(s.crew_link,'$.turn_chat')=1
                AND json_extract(s.crew_link,'$.thread_id')=t.thread_id AND json_extract(s.crew_link,'$.agent_id')=t.agent_id
            "#,&[&text_param(&chat),&text_param(&account)],2,|row| {
                let turn = db_string(row)?;
                let attempt = take_integer(row)?;
                if attempt > 0 && worker_conversation::crew_attempt_id(&turn,attempt) == operation { active = true; }
                Ok(())
            });
            if result.is_err() { g.logs.hook.fail_msg("read Crew tool delivery failed"); }
            result.is_ok() && active
        })?;
        if authorized {
            Ok(())
        } else {
            Err(denied.into())
        }
    }

    pub(super) fn gateway<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Gateway) -> T + Send + 'static,
    ) -> Result<T, String> {
        on_gateway(self.sender, work).ok_or_else(|| "gateway stopping".into())
    }

    // do: an in-process REST call through the route table as the MCP actor, under the route's
    // policy and mesh routing, buffered or streamed. Returns the body of a 2xx answer, or the
    // answer's status and text.
    pub(super) fn api(
        &self,
        method: Method,
        target: &str,
        body: Vec<u8>,
    ) -> Result<Vec<u8>, (u16, String)> {
        self.fetch(method, target, body).map(|(body, _)| body)
    }

    // fetch is api with the answer's headers.
    pub(super) fn fetch(
        &self,
        method: Method,
        target: &str,
        body: Vec<u8>,
    ) -> Result<(Vec<u8>, Vec<(String, String)>), (u16, String)> {
        let (done, finished) = std::sync::mpsc::sync_channel(1);
        let capture = Capture {
            data: Arc::default(),
            done: Some(done),
        };
        let data = Arc::clone(&capture.data);
        let (actor, target) = (self.actor.clone(), target.to_owned());
        let parent = self.sender.traceparent();
        let refused = self
            .gateway(move |g| dispatch(g, &actor, method, &target, body, capture, &parent))
            .map_err(|e| (503, e))?;
        if let Some((status, message)) = refused {
            return Err(failure(status, &message));
        }
        let unavailable = || (502, "gateway response unavailable or too large".to_owned());
        finished
            .recv_timeout(CALL_TIMEOUT)
            .map_err(|_| unavailable())?;
        let data = std::mem::take(&mut *data.lock().unwrap());
        let (status, body, headers) =
            parse(&data.ok_or_else(unavailable)?).ok_or_else(unavailable)?;
        if !(200..300).contains(&status) {
            return Err(failure(status, &String::from_utf8_lossy(&body)));
        }
        Ok((body, headers))
    }
}

// apiError: a gateway answer outside 2xx; its text is the tool's error message.
fn failure(status: u16, message: &str) -> (u16, String) {
    let message = message.trim();
    let message = if message.is_empty() {
        status_text(status)
    } else {
        message.to_owned()
    };
    (status, message)
}

// The in-process response: what the handler writes, until it lets the request go.
struct Capture {
    data: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    done: Option<std::sync::mpsc::SyncSender<()>>,
}

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut data = self.data.lock().unwrap();
        let out = data.get_or_insert_default();
        if out.len() + buf.len() > RESPONSE_LIMIT + (64 << 10) {
            *data = None;
            return Err(std::io::ErrorKind::OutOfMemory.into());
        }
        out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

// Runs on the receiver thread: the route's policy for an MCP caller, then the gateway's own
// serving path. Returns a refusal that happened before the route ran.
fn dispatch(
    g: &mut Gateway,
    actor: &Actor,
    method: Method,
    target: &str,
    body: Vec<u8>,
    capture: Capture,
    parent: &str,
) -> Option<(u16, String)> {
    let path = target.split('?').next().unwrap_or_default().to_owned();
    let Some((route, params)) = ROUTER.lookup(method.as_str(), &path) else {
        return Some((404, "404 page not found".into()));
    };
    if route.mesh_only {
        return Some((403, "mesh access only".into()));
    }
    match route.policy {
        Policy::Cli => return Some((403, "local access only".into())),
        Policy::Machine => return Some((403, "machine access only".into())),
        Policy::Owner if !actor.owner => return Some((OWNER.0, OWNER.1.into())),
        _ => (),
    }
    let raw: tiny_http::Request = tiny_http::TestRequest::new()
        .with_method(method)
        .with_path(target)
        .with_body_bytes(body)
        .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap())
        .with_header(tiny_http::Header::from_bytes("traceparent", parent).unwrap())
        .with_writer(Box::new(capture))
        .into();
    // Observed like any request, as a child of the MCP request's trace (Go's do and ServeAPI).
    let request = Request::start(raw, route.pattern, g.diagnostics.as_deref());
    let query = target.split_once('?').map_or(Vec::new(), |(_, q)| {
        url::form_urlencoded::parse(q.as_bytes())
            .into_owned()
            .collect()
    });
    let call = Call {
        route,
        params,
        query,
        caller: Caller::Mcp,
        peer: None,
        hash: None,
        actor: Some(actor.clone()),
    };
    g.run(request, &call, &path);
    None
}

// The status and decoded body of a response the gateway wrote.
fn parse(raw: &[u8]) -> Option<(u16, Vec<u8>, Vec<(String, String)>)> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(at) = response.parse(raw).ok()? else {
        return None;
    };
    let header = |name: &str| {
        response
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| String::from_utf8_lossy(h.value).to_ascii_lowercase())
    };
    let mut body = raw[at..].to_vec();
    if header("Transfer-Encoding").is_some_and(|v| v.contains("chunked")) {
        body.clear();
        chunked_transfer::Decoder::new(&raw[at..])
            .read_to_end(&mut body)
            .ok()?;
    }
    if header("Content-Encoding").is_some_and(|v| v.contains("gzip")) {
        let mut plain = Vec::new();
        flate2::read::GzDecoder::new(body.as_slice())
            .read_to_end(&mut plain)
            .ok()?;
        body = plain;
    }
    let headers = response
        .headers
        .iter()
        .map(|h| {
            (
                h.name.to_owned(),
                String::from_utf8_lossy(h.value).into_owned(),
            )
        })
        .collect();
    (body.len() <= RESPONSE_LIMIT).then_some((response.code?, body, headers))
}

fn status_text(status: u16) -> String {
    match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => return status.to_string(),
    }
    .to_owned()
}

mod schema {
    use serde_json::Value;

    // The subset of JSON Schema the tool inputs use, with jsonschema-go's messages.
    pub(super) fn validate(schema: &Value, value: &Value) -> Result<(), String> {
        check(schema, value, "")
    }

    // Go's %v of a decoded JSON value: strings bare, maps as map[k:v] with sorted keys.
    fn go_value(value: &Value) -> String {
        match value {
            Value::String(text) => text.clone(),
            Value::Null => "<nil>".into(),
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(go_value).collect::<Vec<_>>().join(" ")
            ),
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                format!(
                    "map[{}]",
                    keys.iter()
                        .map(|k| format!("{k}:{}", go_value(&map[*k])))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
            other => other.to_string(),
        }
    }

    fn type_name(value: &Value) -> &'static str {
        match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n)
                if n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0) =>
            {
                "integer"
            }
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }

    fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
        let inner = |problem: String| {
            if at.is_empty() {
                problem
            } else {
                format!("validating {at}: {problem}")
            }
        };
        let actual = type_name(value);
        let types: Vec<&str> = match &schema["type"] {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => schema["types"].as_array().map_or(Vec::new(), |ts| {
                ts.iter().filter_map(Value::as_str).collect()
            }),
        };
        if !types.is_empty()
            && !types
                .iter()
                .any(|t| *t == actual || *t == "number" && actual == "integer")
        {
            let want = if types.len() == 1 {
                format!("{:?}", types[0])
            } else {
                format!("{types:?}")
            };
            return Err(inner(format!(
                "type: {} has type {actual:?}, want {want}",
                go_value(value)
            )));
        }
        if let Some(any) = schema["anyOf"].as_array() {
            let errors: Vec<String> = any
                .iter()
                .enumerate()
                .filter_map(|(i, sub)| check(sub, value, &format!("{at}/anyOf/{i}")).err())
                .collect();
            if errors.len() == any.len() {
                let names = vec!["<anonymous schema>"; any.len()].join(" ");
                return Err(inner(format!(
                    "anyOf: did not validate against any of [{names}]:\n{}",
                    errors.join("\n")
                )));
            }
        }
        if let Some(one) = schema["oneOf"].as_array() {
            let matches = one
                .iter()
                .filter(|sub| check(sub, value, "").is_ok())
                .count();
            if matches == 0 {
                let names = vec!["<anonymous schema>"; one.len()].join(" ");
                return Err(inner(format!(
                    "oneOf: did not validate against any of [{names}]"
                )));
            }
            if matches > 1 {
                return Err(inner(
                    "oneOf: validated against both <anonymous schema> and <anonymous schema>"
                        .into(),
                ));
            }
        }
        if schema
            .get("not")
            .is_some_and(|sub| check(sub, value, "").is_ok())
        {
            return Err(inner("not: validated against <anonymous schema>".into()));
        }
        if let Some(text) = value.as_str() {
            let count = text.chars().count() as u64;
            if let Some(min) = schema["minLength"].as_u64().filter(|m| count < *m) {
                return Err(inner(format!(
                    "minLength: {text:?} contains {count} Unicode code points, fewer than {min}"
                )));
            }
            if let Some(max) = schema["maxLength"].as_u64().filter(|m| count > *m) {
                return Err(inner(format!(
                    "maxLength: {text:?} contains {count} Unicode code points, more than {max}"
                )));
            }
            if let Some(pattern) = schema["pattern"].as_str() {
                if !regex::Regex::new(pattern).is_ok_and(|re| re.is_match(text)) {
                    return Err(inner(format!(
                        "pattern: {text:?} does not match regular expression {pattern:?}"
                    )));
                }
            }
        }
        if let Some(items) = value.as_array() {
            let length = items.len() as u64;
            if schema["uniqueItems"] == true {
                for (i, item) in items.iter().enumerate() {
                    if let Some(j) = items[..i].iter().position(|earlier| earlier == item) {
                        return Err(inner(format!(
                            "uniqueItems: array items {j} and {i} are equal"
                        )));
                    }
                }
            }
            if let Some(min) = schema["minItems"].as_u64().filter(|m| length < *m) {
                return Err(inner(format!(
                    "minItems: array length {length} is less than {min}"
                )));
            }
            if let Some(max) = schema["maxItems"].as_u64().filter(|m| length > *m) {
                return Err(inner(format!(
                    "maxItems: array length {length} is greater than {max}"
                )));
            }
        }
        if let Some(options) = schema["enum"].as_array() {
            if !options.contains(value) {
                let options: Vec<String> = options.iter().map(go_value).collect();
                return Err(inner(format!(
                    "enum: {} does not equal any of: [{}]",
                    go_value(value),
                    options.join(" ")
                )));
            }
        }
        let none = serde_json::Map::new();
        if let Some(object) = value.as_object() {
            let properties = schema["properties"].as_object().unwrap_or(&none);
            if let Some(required) = schema["required"].as_array() {
                let missing: Vec<&str> = required
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|k| !object.contains_key(*k))
                    .collect();
                if !missing.is_empty() {
                    return Err(inner(format!("required: missing properties: {missing:?}")));
                }
            }
            if schema["additionalProperties"] == Value::Bool(false) {
                let extra: Vec<&str> = object
                    .keys()
                    .map(String::as_str)
                    .filter(|k| !properties.contains_key(*k))
                    .collect();
                if !extra.is_empty() {
                    return Err(inner(format!("unexpected additional properties {extra:?}")));
                }
            }
            for (key, property) in properties {
                if let Some(item) = object.get(key) {
                    check(property, item, &format!("{at}/properties/{key}"))?;
                }
            }
        }
        if let (Some(items), Some(schema)) = (value.as_array(), schema.get("items")) {
            for (index, item) in items.iter().enumerate() {
                check(schema, item, &format!("{at}/items/{index}"))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_json_lists_every_flavour() {
        for flavour in ["std", "code", "crew", "crew_code"] {
            assert!(SERVERS[flavour]["instructions"].is_string(), "{flavour}");
            assert!(
                !SERVERS[flavour]["list"]["tools"]
                    .as_array()
                    .unwrap()
                    .is_empty(),
                "{flavour}"
            );
        }
        let issue = SERVERS["std"]["list"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "get_issue")
            .unwrap();
        assert_eq!(
            schema::validate(
                &issue["inputSchema"],
                &serde_json::json!({"fingerprint": 5})
            )
            .unwrap_err(),
            "validating /properties/fingerprint: type: 5 has type \"integer\", want \"string\""
        );
        let nodes = SERVERS["std"]["list"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "list_nodes")
            .unwrap();
        assert_eq!(
            schema::validate(&nodes["inputSchema"], &serde_json::json!({"bogus": 1})).unwrap_err(),
            "unexpected additional properties [\"bogus\"]"
        );
    }
}

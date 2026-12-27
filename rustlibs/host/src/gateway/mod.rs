pub(crate) mod browser_auth;
pub(crate) mod credentials;
mod diagnostics;
mod events;
mod http;
mod mcp;
mod mutation_receipts;
pub(crate) mod mesh;
pub(crate) mod presence;
pub(crate) mod projects;
pub(crate) mod replication;
mod routes;
use http::{Call, Caller, Request};
#[cfg(target_os = "linux")]
mod claude_launch;
mod conversation;
mod crew_threads;
mod crew_tool_auth;
pub(crate) mod entrypoint;
pub(crate) mod lifecycle;
mod saved_sessions;
pub(crate) mod storage;
#[cfg(target_os = "linux")]
pub(crate) mod service;
#[cfg(target_os = "macos")]
#[path = "launchd.rs"]
pub(crate) mod service;
#[cfg(windows)]
#[path = "scheduler.rs"]
pub(crate) mod service;
mod service_process;
pub(crate) mod sessions;
#[path = "../worker/mod.rs"]
pub(crate) mod worker;
mod worker_conversation;
mod worktrees;
mod usage;
pub(crate) mod push;
mod update;

use crate::state::{
    self, accounts, bound_rows, current_schema, db_string, execute, integer, take, take_integer,
    text_param, DB_EXEC, DB_PREPARE,
};
use crate::libraries::{self, Handle};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tiny_http::{Header, Method, Response, Server, StatusCode};

const SESSION_LIFETIME_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const SESSION_SLIDE_MS: i64 = 60 * 60 * 1000;
const BODY_LIMIT: u64 = 1 << 20;
const FIELDS: [(&str, bool); 6] = [
    ("agentpack_tools", true),
    ("replace_subagents", true),
    ("bypass_permissions", false),
    ("auto_approve_helpers", false),
    ("code_mode", true),
    ("remote_commands", true),
];

type Reply = Response<Cursor<Vec<u8>>>;
type Failure = (u16, &'static str);
const UNAVAILABLE: Failure = (500, "gateway operation failed");
const LOGIN: Failure = (401, "login required");
const OWNER: Failure = (403, "only the owner can change this");

pub(crate) fn serve(address: Option<&str>) -> Result<(), String> {
    serve_loopback(address.unwrap_or("127.0.0.1:0"), Listener::Preview)
}

pub(crate) fn serve_gateway(address: Option<&str>) -> Result<(), String> {
    serve_loopback(address.unwrap_or("127.0.0.1:7420"), Listener::Gateway)
}

pub(crate) fn serve_service() -> Result<(), String> {
    serve_loopback("127.0.0.1:0", Listener::Service)
}

pub(crate) fn stop_gateway() -> Result<(), String> {
    let home = lifecycle::home()?;
    if service::stop_installed(&home)? {
        return Ok(());
    }
    lifecycle::stop(&home)?;
    print!("{}", lifecycle::STOPPING);
    Ok(())
}

#[derive(PartialEq)]
enum Listener {
    Preview,
    Gateway,
    Service,
}

fn serve_loopback(address: &str, mode: Listener) -> Result<(), String> {
    let managed = mode != Listener::Preview;
    let address: SocketAddr = address
        .parse()
        .map_err(|_| "expected a loopback IP address and port")?;
    if managed && address.ip() != std::net::Ipv4Addr::LOCALHOST {
        return Err("gateway requires 127.0.0.1".into());
    }
    if !address.ip().is_loopback() {
        return Err("agent-defaults listener requires loopback".into());
    }
    let home = lifecycle::home()?;
    if mode == Listener::Service && !lifecycle::enabled(&home)? {
        return Ok(());
    }
    let library = libraries::load_pinned("db")?;
    let mut lifecycle = managed
        .then(|| lifecycle::Lifecycle::acquire(&home, &library))
        .transpose()?;
    if mode == Listener::Service && !lifecycle::enabled(&home)? {
        return Ok(());
    }
    let mut db = crate::state::bootstrap::open(&home, &library)?;
    if managed {
        replication::restore(&mut db, &home)?;
        mesh::bind_initial(&mut db)?;
    }
    let logs = diagnostics::Logs::open(&home)?;
    if let Err((_, message)) = credentials::mcp::write_index(&mut db, &home) {
        let runtime = logs.hook.logs();
        let mut event = crate::state::obs::Event::new(&runtime.node, "gateway", "gateway", "mcp_index", "");
        event.fail(message);
        runtime.record(event);
    }
    let _omp_overlay = projects::Overlay::start(&home, &logs.hook.logs)?;
    // Another program may have taken the previous port; any free port still works.
    let previous = lifecycle
        .as_ref()
        .filter(|_| address.port() == 0)
        .and_then(lifecycle::Lifecycle::last_port)
        .and_then(|port| {
            Server::http_with_streams(SocketAddr::new(address.ip(), port), routes::stream_socket).ok()
        });
    let server = Arc::new(match previous {
        Some(server) => server,
        None => Server::http_with_streams(address, routes::stream_socket)
            .map_err(|error| error.to_string())?,
    });
    let host = server.server_addr().to_string();
    let origin = format!("http://{host}");
    let (mesh, events) = mesh::Mesh::new(&mut db, &server, managed, &logs)?;
    if let Some(lifecycle) = lifecycle.as_mut() {
        lifecycle.publish(&mut db, &host, &server)?;
    }
    if mode != Listener::Service {
        println!("{origin}");
    }
    let hub = events::Hub::new(&home, logs.hook.logs());
    let state_path = home.join("state.db");
    let readers = http::StateReaders::start(move || {
        let library = libraries::load_pinned("db")?;
        state::open_plain_read_only(&library, &state_path)
    }).map_err(|error| error.to_string())?;
    let mut gateway = Gateway {
        readers,
        replication: replication::start(&mut db, &home, managed, &logs, mesh.sender.clone(), hub.clone())?,
        db: &mut db,
        mesh,
        diagnostics: Some(Box::new(logs.hook.clone())),
        logs,
        project_omp: Default::default(),
        package_catalog: Default::default(),
        host: &host,
        origin: &origin,
        lifecycle: lifecycle.as_ref(),
        archive: conversation::ArchiveSource {
            home: &home,
            library: &library,
        },
        login_limits: browser_auth::LoginLimits::default(),
        credentials: credentials::Credentials::default(),
        mcp: mcp::oauth::Limits::default(),
        worker_slots: worker_conversation::DispatchSlots::default(),
        background: Default::default(),
        sessions: sessions::Sessions::default(),
        events: hub,
        wakes: Default::default(),
        updates: Default::default(),
        usage_limits: Default::default(),
        limits_clients: Default::default(),
        push_tests: Default::default(),
        crew_relay: Default::default(),
        turns: Default::default(),
        #[cfg(target_os = "linux")]
        launches: claude_launch::Launches::default(),
    };
    #[cfg(target_os = "linux")]
    gateway.launches.attach_events(gateway.events.clone());
    let _ = gateway.sessions.events.set(gateway.events.clone());
    let settled = gateway.replication.settled();
    gateway.credentials.mcp.settled = Some(settled.clone());
    if let Some(lc) = lifecycle.as_ref() {
        sessions::reaper::spawn(
            home.clone(),
            gateway.sessions.clone(),
            gateway.logs.hook.logs(),
            sessions::reaper::AutoResume::new(
                lc.stop_signal(),
                gateway.replication.caught_up(true),
                credentials::agent_sync::install_before_resume(Arc::clone(
                    &gateway.credentials.agents.refresh_failed,
                )),
            ),
        );
        let stop = lc.stop_signal();
        projects::checkout::refresh_origins(&mut gateway, stop.clone());
        push::spawn(home.clone(), gateway.logs.hook.logs(), stop.clone());
        worktrees::clean::spawn(
            home.clone(),
            gateway.mesh.sender.clone(),
            gateway.logs.hook.logs(),
            stop.clone(),
            gateway.replication.moves.clone(),
        );
        usage::after_turns(home.clone(), gateway.usage_limits.clone(), stop.clone(), gateway.logs.hook.logs());
        gateway.credentials.agents.wake = credentials::agent_sync::spawn_agent_credentials_loop(
            home.clone(),
            Arc::clone(&stop),
            Arc::clone(&gateway.credentials.agents.refresh_failed),
            gateway.logs.hook.logs(),
            settled.clone(),
        );
        credentials::mcp::spawn_mcp_credentials_loop(
            home.clone(),
            Arc::clone(&stop),
            gateway.logs.hook.logs(),
            gateway.credentials.mcp.refresh_locks.clone(),
            settled,
        );
        gateway.turns = crew_threads::spawn_turns(
            home.clone(),
            Arc::clone(&stop),
            gateway.logs.hook.logs(),
            gateway.sessions.clone(),
            Arc::clone(&gateway.credentials.agents.cached),
            gateway.replication.caught_up(false),
        );
        gateway.crew_relay = crew_threads::spawn_relay(
            home.clone(),
            Arc::clone(&stop),
            gateway.logs.hook.logs(),
            gateway.turns.clone(),
        );
        gateway.wakes = crew_threads::spawn_wakes(
            home.clone(),
            stop,
            gateway.logs.hook.logs(),
            gateway.crew_relay.clone(),
            gateway.turns.clone(),
            gateway.replication.caught_up(false),
        );
    }
    let _catalog_refresh = projects::spawn_catalog_refresh(&gateway);
    mcp::tasks::spawn(&mut gateway);
    let stopping = || {
        lifecycle
            .as_ref()
            .is_some_and(lifecycle::Lifecycle::stopped)
    };
    while !stopping() {
        let request = match server.recv() {
            Ok(request) => request,
            Err(_) if stopping() => break,
            Err(err) if err.kind() == std::io::ErrorKind::Other => {
                if let Ok((name, event)) = events.try_recv() {
                    let _step = name.map(|name| diagnostics::Step::new(&gateway.logs.hook, name));
                    event(&mut gateway, &routes::ROUTER);
                    continue;
                }
                return Err(err.to_string());
            }
            Err(error) => return Err(error.to_string()),
        };
        if stopping() {
            break;
        }
        gateway.dispatch(&routes::ROUTER, request, None);
    }
    // Background loops still own the diagnostics writer when the gateway exits.
    gateway.logs.hook.logs.import(Vec::new())
}

struct Gateway<'a> {
    readers: http::StateReaders,
    replication: replication::Replication,
    mesh: mesh::Mesh,
    db: &'a mut Handle,
    diagnostics: Option<Box<dyn http::Diagnostics>>,
    logs: diagnostics::Logs,
    project_omp: projects::Settings,
    package_catalog: Arc<projects::PackageCatalog>,
    host: &'a str,
    origin: &'a str,
    lifecycle: Option<&'a lifecycle::Lifecycle>,
    archive: conversation::ArchiveSource<'a>,
    login_limits: browser_auth::LoginLimits,
    credentials: credentials::Credentials,
    mcp: mcp::oauth::Limits,
    worker_slots: worker_conversation::DispatchSlots,
    background: Arc<std::sync::atomic::AtomicUsize>,
    sessions: sessions::Sessions,
    events: events::Hub,
    wakes: crew_threads::WakeSignal,
    updates: update::Updates,
    usage_limits: usage::Control,
    limits_clients: Arc<std::sync::atomic::AtomicUsize>,
    push_tests: Arc<std::sync::atomic::AtomicUsize>,
    crew_relay: crew_threads::WakeSignal,
    // Wakes the Crew turn dispatcher after a write that may queue or cancel a turn.
    turns: crew_threads::Dispatcher,
    #[cfg(target_os = "linux")]
    launches: claude_launch::Launches,
}

fn health(_: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    Ok(json_response("{\"ok\":true}\n".into()))
}

fn not_found(_: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    Ok(json_response("{\"error\":\"not found\"}\n".into()).with_status_code(404))
}

fn web_unavailable(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let path = request.url().split('?').next().unwrap_or_default();
    if path.starts_with("/.well-known/oauth-") {
        return mcp::oauth::fallback(g, request, call);
    }
    if matches!(path, "/api" | "/mcp") || ["/mcp/", "/oauth/"].iter().any(|p| path.starts_with(p)) {
        return Err((404, "not found"));
    }
    if !matches!(request.method(), Method::Get | Method::Head) {
        return Ok(add(error(405, "method not allowed"), "Allow", "GET, HEAD"));
    }
    Ok(error(404, "This gateway has no web interface. Use the Agentpack app."))
}

fn config(g: &mut Gateway, request: &mut Request, _: &Call) -> Result<Reply, Failure> {
    let mut config = serde_json::json!({
        "ui_build_id": "",
        "conversation_events": true,
        "partial_gateway_events": true,
        "conversation_config_log": true,
    });
    let header = |name| request.headers().iter().find(|field| field.field.equiv(name));
    if header("Host").is_some_and(|field| field.value.as_str().eq_ignore_ascii_case(g.host))
        && ["Forwarded", "X-Forwarded-For", "X-Forwarded-Host", "X-Forwarded-Proto"]
            .iter().all(|name| header(*name).is_none_or(|field| field.value.as_str().is_empty()))
    {
        config["debug_chat_timings"] = true.into();
    }
    Ok(json_response(format!("{config}\n")))
}

fn status(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let offline = g.events.offline();
    browser_auth::status(g.db, request, g.archive.home, call, offline)
}

fn claim(g: &mut Gateway, request: &mut Request, _: &Call) -> Result<Reply, Failure> {
    browser_auth::claim::handle(g.db, request, g.archive.home, &mut g.login_limits)
}

fn login(g: &mut Gateway, request: &mut Request, _: &Call) -> Result<Reply, Failure> {
    browser_auth::login(g.db, request, &mut g.login_limits)
}

fn logout(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let path = call.route.pattern;
    let all = path.starts_with("POST /api/logout-all");
    let endpoint = if path.ends_with("/push") {
        if !browser_auth::is_app(request) {
            return Err((403, "push sign-out requires an app sign-in"));
        }
        Some(push::read_apns_endpoint(request)?)
    } else {
        None
    };
    let reply = browser_auth::logout(g.db, request, call, all, endpoint.as_deref())?;
    if !all {
        // Revoking every login changes users, which the state topic reports.
        g.events.emit(events::Message::topic("auth"));
    }
    Ok(reply)
}

fn conversation_page(g: &mut Gateway, request: Request, call: &Call) {
    let id = call.params.get("id").unwrap();
    #[cfg(target_os = "linux")]
    if g.lifecycle.is_some() {
        if let Ok(id) = call.param("id") {
            if g.launches.stream(g.db, &id, &request) {
                return g
                    .launches
                    .follow(g.db, request, g.archive.home, id, g.logs.hook.logs());
            }
        }
    }
    match replication::archive::route(g, call, &request) {
        Ok(Some(target)) => return replication::archive::forward(g, request, call, target),
        Err(e) => return call.finish(request, Err(e)),
        Ok(None) => (),
    }
    let result = conversation::read(g.db, call, id, &call.query, &request, &g.archive);
    // Go serves stored pages during session routing, before conditional encoding.
    http::respond(
        request,
        result.unwrap_or_else(|(status, msg)| error(status, msg)),
    );
}

fn agent_defaults(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let update = request.method() == &Method::Put;
    let changes = if update {
        read_changes(request)?
    } else {
        Vec::new()
    };
    let body = transaction(g.db, update, |db| {
        // Recheck identity after reading a potentially slow request body.
        let account = account(db, call)?;
        if update && !account.owner {
            return Err(OWNER);
        }
        for (index, value) in changes {
            let mut key = vec![3];
            key.extend_from_slice(FIELDS[index].0.as_bytes());
            exec(db, &[b"INSERT INTO agent_defaults(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", &key, &integer(i64::from(value))])?;
        }
        defaults(db)
    })?;
    Ok(json_response(body))
}

fn account(db: &mut Handle, call: &Call) -> Result<lifecycle::LocalAccount, Failure> {
    if let Some(peer) = &call.peer {
        return peer.account(db);
    }
    if let Some(actor) = &call.actor {
        return Ok(lifecycle::LocalAccount {
            owner: actor.owner,
            email: actor.email.clone(),
            incarnation: actor.incarnation.clone(),
        });
    }
    if let Some(hash) = call.hash.as_ref() {
        let browser = browser_auth::authenticate(db, hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        return Ok(lifecycle::LocalAccount {
            owner: browser.owner,
            email: browser.email,
            incarnation: browser.incarnation,
        });
    }
    Ok(
        lifecycle::local_account(db)?.unwrap_or(lifecycle::LocalAccount {
            owner: true,
            email: String::new(),
            incarnation: String::new(),
        }),
    )
}

fn json_response(body: String) -> Reply {
    add(
        Response::from_data(body.into_bytes()),
        "Content-Type",
        "application/json",
    )
}

fn integer_query(db: &mut Handle, sql: &[u8], params: &[&[u8]]) -> Result<Option<i64>, String> {
    let mut value = None;
    bound_rows(db, DB_PREPARE, sql, params, 1, |row| {
        value = Some(take_integer(row)?);
        Ok(())
    })?;
    Ok(value)
}

fn transaction<T>(
    db: &mut Handle,
    write: bool,
    action: impl FnOnce(&mut Handle) -> Result<T, Failure>,
) -> Result<T, Failure> {
    exec(db, &[if write { b"BEGIN IMMEDIATE" } else { b"BEGIN" }])?;
    let result = current_schema(db)
        .map_err(|_| UNAVAILABLE)
        .and_then(|_| action(db));
    match result {
        Ok(value) if exec(db, &[b"COMMIT"]).is_ok() => Ok(value),
        result => {
            let _ = exec(db, &[b"ROLLBACK"]);
            result.and(Err(UNAVAILABLE))
        }
    }
}

fn defaults(db: &mut Handle) -> Result<String, Failure> {
    let mut values = FIELDS.map(|(_, default)| default);
    // Only the six product keys affect the response. SQLite INTEGER affinity
    // stores the valid boolean writes as 0 or 1.
    for ((key, _), value) in FIELDS.iter().zip(values.iter_mut()) {
        let mut parameter = vec![3];
        parameter.extend_from_slice(key.as_bytes());
        let mut loaded = None;
        bound_rows(
            db,
            DB_PREPARE,
            b"SELECT value FROM agent_defaults WHERE key=?",
            &[&parameter],
            1,
            |row| {
                loaded = Some(sqlite_bool(row)?);
                Ok(())
            },
        )
        .map_err(|_| UNAVAILABLE)?;
        if let Some(loaded) = loaded {
            *value = loaded;
        }
    }
    // Field order is part of Go's representation and ETag.
    let fields = FIELDS
        .iter()
        .zip(values)
        .map(|((key, _), value)| format!("\"{key}\":{value}"))
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!("{{{fields}}}\n"))
}

fn sqlite_bool(row: &mut &[u8]) -> Result<bool, String> {
    if row.first() == Some(&1) {
        return match take_integer(row)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("invalid stored boolean".into()),
        };
    }
    let [kind] = take::<1>(row)?;
    let length = u32::from_le_bytes(take(row)?) as usize;
    let (value, rest) = row
        .split_at_checked(length)
        .ok_or("invalid stored boolean")?;
    *row = rest;
    if !matches!(kind, 3 | 4) {
        return Err("invalid stored boolean".into());
    }
    match value {
        b"1" | b"t" | b"T" | b"true" | b"TRUE" | b"True" => Ok(true),
        b"0" | b"f" | b"F" | b"false" | b"FALSE" | b"False" => Ok(false),
        _ => Err("invalid stored boolean".into()),
    }
}

// network.ReadJSON: one JSON value of at most 1 MiB, with Go's error texts.
fn read_input<T: serde::de::DeserializeOwned>(request: &mut Request) -> Result<T, Failure> {
    read_input_limit(request, BODY_LIMIT)
}

// network.ReadJSONLimit, for a route whose body may be larger than 1 MiB.
fn read_input_limit<T: serde::de::DeserializeOwned>(
    request: &mut Request,
    limit: u64,
) -> Result<T, Failure> {
    let error = (400, "invalid request");
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() as u64 > limit {
        return Err(error);
    }
    let mut decoder = serde_json::Deserializer::from_slice(&bytes);
    let value = <Value as serde::Deserialize>::deserialize(&mut decoder).map_err(|_| error)?;
    decoder
        .end()
        .map_err(|_| (400, "expected one JSON object"))?;
    T::deserialize(fold_keys(value)).map_err(|_| error)
}

// encoding/json matches object keys to (lowercase) field names case-insensitively, with Unicode
// simple folding.
// shortcut: keys that differ only in case resolve in sorted rather than document order; fine
// until an input sends both spellings on purpose.
fn fold_keys(value: Value) -> Value {
    let Value::Object(object) = value else {
        return value;
    };
    let fold = |key: String| -> String {
        key.chars()
            .map(|c| match c {
                'ſ' => 's',
                '\u{212A}' => 'k',
                c => c.to_ascii_lowercase(),
            })
            .collect()
    };
    Value::Object(object.into_iter().map(|(k, v)| (fold(k), v)).collect())
}

fn read_changes(request: &mut Request) -> Result<Vec<(usize, bool)>, Failure> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(BODY_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| (400, "invalid request"))?;
    if bytes.len() as u64 > BODY_LIMIT {
        return Err((400, "invalid request"));
    }
    let mut stream = serde_json::Deserializer::from_slice(&bytes).into_iter::<Value>();
    let value = stream
        .next()
        .ok_or((400, "invalid request"))?
        .map_err(|_| (400, "invalid request"))?;
    if !value.is_object() && !value.is_null() {
        return Err((400, "invalid request"));
    }
    if stream.next().is_some() {
        return Err((400, "expected one JSON object"));
    }
    let object = value.as_object().ok_or((400, "expected a JSON object"))?;
    object
        .iter()
        .map(|(key, value)| {
            let valid = (400, "expected agent defaults with boolean values");
            let index = FIELDS
                .iter()
                .position(|(name, _)| name == key)
                .ok_or(valid)?;
            Ok((index, value.as_bool().ok_or(valid)?))
        })
        .collect()
}

fn cookie(request: &Request) -> Option<&str> {
    let parts = || {
        request
            .headers()
            .iter()
            .filter(|header| header.field.equiv("Cookie"))
            .flat_map(|header| header.value.as_str().split(';'))
    };
    if parts().take(3001).count() > 3000 {
        return None;
    }
    for part in parts() {
        let (name, value) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
        if name.trim()
            != (if request.secure {
                "__Host-agentpack_session"
            } else {
                "agentpack_session"
            })
        {
            continue;
        }
        let value = value
            .strip_prefix('"')
            .and_then(|text| text.strip_suffix('"'))
            .unwrap_or(value);
        if !value
            .bytes()
            .all(|byte| (0x20..0x7f).contains(&byte) && !matches!(byte, b'"' | b';' | b'\\'))
        {
            continue;
        }
        return (!value.is_empty() && value.len() <= 256).then_some(value);
    }
    None
}

fn unique_header<'a>(
    request: &'a tiny_http::Request,
    name: &'static str,
) -> Result<Option<&'a str>, ()> {
    let mut matching = request
        .headers()
        .iter()
        .filter(|header| header.field.equiv(name));
    let value = matching.next().map(|header| header.value.as_str());
    if matching.next().is_some() {
        return Err(());
    }
    Ok(value)
}

fn now_ms() -> Result<i64, Failure> {
    crate::state::now_ms().map_err(|_| UNAVAILABLE)
}

fn exec(db: &mut Handle, input: &[&[u8]]) -> Result<(), Failure> {
    execute(db, DB_EXEC, input).map_err(|_| UNAVAILABLE)
}

fn error(status: u16, text: &str) -> Reply {
    add(
        Response::from_data(format!("{text}\n").into_bytes()).with_status_code(StatusCode(status)),
        "Content-Type",
        "text/plain; charset=utf-8",
    )
}

fn add(reply: Reply, name: &str, value: &str) -> Reply {
    reply.with_header(Header::from_bytes(name, value).expect("valid HTTP response header"))
}

fn private_headers(mut reply: Reply, api: bool) -> Reply {
    if api
        && !reply
            .headers()
            .iter()
            .any(|header| header.field.equiv("Cache-Control"))
    {
        reply = add(reply, "Cache-Control", "no-store");
    }
    if !reply
        .headers()
        .iter()
        .any(|header| header.field.equiv("X-Content-Type-Options"))
    {
        reply = add(reply, "X-Content-Type-Options", "nosniff");
    }
    if reply
        .headers()
        .iter()
        .any(|h| h.field.equiv("Referrer-Policy"))
    {
        return reply;
    }
    add(reply, "Referrer-Policy", "no-referrer")
}

fn secure_headers(reply: Reply, api: bool) -> Reply {
    let reply = private_headers(reply, api);
    // The OAuth consent page carries its own policy.
    if reply
        .headers()
        .iter()
        .any(|h| h.field.equiv("Content-Security-Policy"))
    {
        return reply;
    }
    add(
        reply,
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' blob:; manifest-src 'self'; object-src 'none'; base-uri 'none'; frame-src 'self'; frame-ancestors 'none'",
    )
}

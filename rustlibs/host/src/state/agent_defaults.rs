mod browser_auth;
#[cfg(target_os = "linux")]
mod claude_launch;
mod conversation;
mod crew_threads;
// The dispatcher must supply a live attempt before the Crew MCP route can use this guard.
#[cfg(all(test, target_os = "linux"))]
mod crew_tool_auth;
pub(crate) mod entrypoint;
pub(crate) mod lifecycle;
mod saved_sessions;
#[cfg(target_os = "linux")]
pub(crate) mod service;
#[cfg(target_os = "macos")]
#[path = "agent_defaults/launchd.rs"]
pub(crate) mod service;
#[cfg(windows)]
#[path = "agent_defaults/scheduler.rs"]
pub(crate) mod service;
mod service_process;
mod worker_conversation;

use super::{
    accounts, bound_rows, current_schema, db_string, execute, integer, take, take_integer,
    text_param, Handle, DB_EXEC, DB_PREPARE,
};
use crate::{libraries, ui};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const ENDPOINT: &str = "/api/agents/defaults";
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
    let mut db = super::bootstrap::open(&home, &library)?;
    let build = ui::Build::installed()?;
    let server = Arc::new(Server::http(address).map_err(|error| error.to_string())?);
    let host = server.server_addr().to_string();
    let origin = format!("http://{host}");
    if let Some(lifecycle) = lifecycle.as_mut() {
        lifecycle.publish(&mut db, &host, &server)?;
    }
    if mode != Listener::Service {
        println!("{origin}");
    }
    #[cfg(target_os = "linux")]
    let mut claude_launches = claude_launch::Launches::default();
    let archive = conversation::ArchiveSource {
        home: &home,
        library: &library,
    };
    let mut login_limits = browser_auth::LoginLimits::default();
    let worker_slots = worker_conversation::DispatchSlots::default();
    let stopping = || {
        lifecycle
            .as_ref()
            .is_some_and(lifecycle::Lifecycle::stopped)
    };
    while !stopping() {
        let mut request = match server.recv() {
            Ok(request) => request,
            Err(_) if !managed || stopping() => break,
            Err(error) => return Err(error.to_string()),
        };
        if stopping() {
            break;
        }
        let supplied_origin =
            unique_header(&request, "Origin").map(|value| value.filter(|value| !value.is_empty()));
        let same_origin = supplied_origin == Ok(Some(origin.as_str()));
        let api = request.url().starts_with("/api/");
        let reply = if !unique_header(&request, "Host").is_ok_and(|value| value == Some(&host)) {
            error(403, "unrecognized gateway host")
        } else if supplied_origin != Ok(None) && !same_origin {
            error(403, "cross-origin access refused")
        } else {
            let path = request.url().split('?').next().unwrap_or_default();
            match path {
                "/healthz" if matches!(request.method(), Method::Get | Method::Head) => add(
                    Response::from_data(b"{\"ok\":true}\n".to_vec()),
                    "Content-Type",
                    "application/json",
                ),
                "/healthz" => add(error(405, "Method Not Allowed"), "Allow", "GET, HEAD"),
                path if lifecycle::Lifecycle::handles(path) => lifecycle.as_ref().map_or_else(
                    || error(404, "not found"),
                    |lifecycle| {
                        lifecycle
                            .respond(&mut db, &request, path, same_origin)
                            .unwrap_or_else(|(status, message)| error(status, message))
                    },
                ),
                "/api/config" => match browser_auth::claimed(&mut db) {
                    Ok(true) => ui::respond(&request, &build, &host),
                    Ok(false) => error(403, "unclaimed"),
                    Err((status, message)) => error(status, message),
                },
                #[cfg(target_os = "linux")]
                "/api/events" if managed => {
                    claude_launches.browser_events(&mut db, request, &home);
                    continue;
                }
                #[cfg(target_os = "linux")]
                path if managed
                    && let Some(id) =
                        claude_launch::session_id(path, "/conversation/native-prompt") =>
                {
                    claude_launches.prompt(&mut db, request, same_origin, &home, &id);
                    continue;
                }
                #[cfg(target_os = "linux")]
                path if managed
                    && let Some(id) = claude_launch::session_id(path, "/conversation/launch") =>
                {
                    claude_launches
                        .respond(&mut db, &mut request, same_origin, &home, &id)
                        .unwrap_or_else(|(status, message)| error(status, message))
                }
                #[cfg(target_os = "linux")]
                path if managed
                    && let Some(id) = claude_launch::session_id(path, "/conversation")
                    && claude_launches.stream(&mut db, &id, &request) =>
                {
                    claude_launches.follow(&mut db, request, &home, id);
                    continue;
                }
                path if let Some(route) = crew_threads::Route::parse(path) => route.respond(
                    &mut db,
                    &mut request,
                    lifecycle.as_ref(),
                    same_origin,
                    &home,
                ),
                #[cfg(target_os = "linux")]
                path if managed
                    && let Some(id) = claude_launches.cancel_route(&home, path, &request) =>
                {
                    claude_launches.cancel(&mut db, &mut request, same_origin, &home, &id)
                        .unwrap_or_else(|(status, message)| error(status, message))
                }
                #[cfg(target_os = "linux")]
                path if managed
                    && let Some((id, kind)) = claude_launches.answer_route(&home, path) =>
                {
                    claude_launches.answer(&mut db, &mut request, same_origin, &home, &id, kind)
                        .unwrap_or_else(|(status, message)| error(status, message))
                }
                path if let Some(route) = worker_conversation::Route::parse(path) => {
                    route.respond(
                        &mut db,
                        request,
                        lifecycle.as_ref(),
                        same_origin,
                        &home,
                        &worker_slots,
                    );
                    continue;
                }
                path if is_ui_path(path) => ui::respond(&request, &build, &host),
                _ => route(
                    &mut request,
                    &mut db,
                    same_origin,
                    &archive,
                    &mut login_limits,
                )
                .unwrap_or_else(|(status, message)| error(status, message)),
            }
        };
        let _ = request.respond(secure_headers(reply, api));
    }
    Ok(())
}

fn is_ui_path(path: &str) -> bool {
    !matches!(path, "/api" | "/mcp")
        && !["/api/", "/mcp/", "/oauth/", "/.well-known/oauth-"]
            .iter()
            .any(|prefix| path.starts_with(prefix))
}

fn route(
    request: &mut Request,
    db: &mut Handle,
    same_origin: bool,
    archive: &conversation::ArchiveSource,
    limits: &mut browser_auth::LoginLimits,
) -> Result<Reply, Failure> {
    let (endpoint, query) = {
        let (path, query) = request.url().split_once('?').unwrap_or((request.url(), ""));
        let endpoint = match path {
            ENDPOINT => ENDPOINT,
            saved_sessions::COLLECTION => saved_sessions::COLLECTION,
            path if saved_sessions::detail_path(path).is_some()
                || conversation::path_id(path).is_some() =>
            {
                path
            }
            "/api/status" => "/api/status",
            "/api/login" => "/api/login",
            "/api/claim" => "/api/claim",
            "/api/logout" => "/api/logout",
            "/api/logout-all" => "/api/logout-all",
            _ => return Err((404, "not found")),
        };
        (
            endpoint,
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect::<Vec<_>>(),
        )
    };
    if endpoint == "/api/claim" && request.method() != &Method::Post && !browser_auth::claimed(db)?
    {
        return Err((403, "unclaimed"));
    }
    let detail = saved_sessions::detail_path(endpoint);
    let conversation_id = conversation::path_id(endpoint);
    let saved =
        endpoint == saved_sessions::COLLECTION || detail.is_some() || conversation_id.is_some();
    let write = matches!(request.method(), Method::Put | Method::Post);
    let read = matches!(request.method(), Method::Get | Method::Head);
    let allowed = match endpoint {
        ENDPOINT if read || request.method() == &Method::Put => None,
        _ if saved && read => None,
        _ if saved => Some("GET, HEAD"),
        "/api/status" if read => None,
        ENDPOINT => Some("GET, HEAD, PUT"),
        "/api/status" => Some("GET, HEAD"),
        _ if request.method() == &Method::Post => None,
        _ => Some("POST"),
    };
    if let Some(methods) = allowed {
        return Ok(add(error(405, "Method Not Allowed"), "Allow", methods));
    }
    if write && !same_origin {
        return Err((403, "origin required"));
    }
    if !saved
        && query
            .iter()
            .any(|(key, value)| key == "node" && !value.is_empty())
    {
        return Err((403, "peer routing is unavailable"));
    }
    if endpoint == "/api/status" {
        return browser_auth::status(db, request, archive.home);
    }
    if endpoint == "/api/claim" {
        return browser_auth::claim::handle(db, request, archive.home, limits);
    }
    if !browser_auth::claimed(db)? {
        return Err((403, "unclaimed"));
    }
    match endpoint {
        "/api/login" => return browser_auth::login(db, request, limits),
        "/api/logout" | "/api/logout-all" => {
            return browser_auth::logout(db, request, endpoint.ends_with("-all"));
        }
        _ => {}
    }
    let update = write;
    let hash = browser_auth::cookie_hash(request).ok_or(LOGIN)?;
    let session = browser_auth::browser_session(db, &hash)?.ok_or(LOGIN)?;
    if let Some(id) = conversation_id {
        return conversation::read(db, &hash, id, &query, request, archive);
    }
    if saved {
        let body = saved_sessions::read(db, &hash, detail, &query)?;
        return Ok(json_response(request, &query, body, false));
    }
    let changes = if update {
        if !session.owner {
            return Err(OWNER);
        }
        read_changes(request)?
    } else {
        Vec::new()
    };
    let body = transaction(db, update, |db| {
        // Recheck identity, revocation and owner membership in the transaction
        // that reads or changes defaults, including after a slow request body.
        let session = browser_auth::authenticate(db, &hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        if update && !session.owner {
            return Err(OWNER);
        }
        for (index, value) in changes {
            let mut key = vec![3];
            key.extend_from_slice(FIELDS[index].0.as_bytes());
            exec(db, &[b"INSERT INTO agent_defaults(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", &key, &integer(i64::from(value))])?;
        }
        defaults(db)
    })?;
    Ok(json_response(request, &query, body, update))
}

fn json_response(
    request: &Request,
    query: &[(String, String)],
    body: String,
    update: bool,
) -> Reply {
    let mut reply = add(
        Response::from_data(body.as_bytes()),
        "Content-Type",
        "application/json",
    );
    if !update
        && !query
            .iter()
            .find(|(key, _)| key == "stream")
            .is_some_and(|(_, value)| value == "1")
        && !unique_header(request, "Accept")
            .ok()
            .flatten()
            .is_some_and(|value| value.contains("text/event-stream"))
    {
        let hash: String = Sha256::digest(body.as_bytes())[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let tag = format!("\"{hash}\"");
        let matched = unique_header(request, "If-None-Match")
            .ok()
            .flatten()
            .is_some_and(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .any(|value| value.strip_prefix("W/").unwrap_or(value) == tag)
            });
        if matched {
            reply = Response::from_data(Vec::new()).with_status_code(304);
        } else {
            reply = add(reply, "Vary", "Accept-Encoding");
        }
        reply = add(
            add(reply, "ETag", &tag),
            "Cache-Control",
            "no-cache, private",
        );
    }
    reply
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
        if name.trim() != "agentpack_session" {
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

fn unique_header<'a>(request: &'a Request, name: &'static str) -> Result<Option<&'a str>, ()> {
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
    super::now_ms().map_err(|_| UNAVAILABLE)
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

fn secure_headers(mut reply: Reply, api: bool) -> Reply {
    if api
        && !reply
            .headers()
            .iter()
            .any(|header| header.field.equiv("Cache-Control"))
    {
        reply = add(reply, "Cache-Control", "no-store");
    }
    let reply = add(reply, "X-Content-Type-Options", "nosniff");
    let reply = add(reply, "Referrer-Policy", "no-referrer");
    add(
        reply,
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' blob:; manifest-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
    )
}

mod diagnostics;
mod legacy_auth;
mod reply;
mod request;
mod upstream;

use diagnostics::Diagnostics;
use reply::{Event, Events, Reply, Stream};
use serde_json::{Value, json};
use std::{
    env,
    io::Read,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_IN_FLIGHT: usize = 8;
const REQUEST_LIMIT: u64 = 32 << 20;

pub(super) struct Proxy {
    url: String,
    token: String,
    server: Arc<Server>,
    stopped: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

struct State {
    upstream: upstream::Upstream,
    models: request::Models,
    token: String,
    stopped: Arc<AtomicBool>,
    counter: AtomicU64,
    active: AtomicUsize,
    diagnostics: Arc<Diagnostics>,
}

impl Proxy {
    pub(super) fn start(project: &Path) -> Result<Self, String> {
        let upstream = upstream::Upstream::load()?;
        let port = env::var("AGENTPACK_PROXY_PORT")
            .ok()
            .and_then(|port| port.trim().parse::<i32>().ok())
            .unwrap_or_default();
        let port = u16::try_from(port).map_err(|_| "invalid Claude proxy port")?;
        let server = Arc::new(
            Server::http((std::net::Ipv4Addr::LOCALHOST, port))
                .map_err(|error| format!("bind Claude proxy: {error}"))?,
        );
        let addr = server
            .server_addr()
            .to_ip()
            .ok_or("Claude proxy requires an IPv4 listener")?;
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        let token_hex = bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let token = format!("agentpack-proxy-{token_hex}");
        let diagnostics = Arc::new(Diagnostics::open(project)?);
        diagnostics.event("proxy_start", upstream.start_fields(addr));
        let stopped = Arc::new(AtomicBool::new(false));
        let state = Arc::new(State {
            upstream,
            models: request::Models::load(),
            token: token.clone(),
            stopped: stopped.clone(),
            counter: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            diagnostics,
        });
        let listener = server.clone();
        let accept = thread::Builder::new()
            .name("claude-proxy".into())
            .spawn(move || {
                while !state.stopped.load(Ordering::Acquire) {
                    match listener.recv_timeout(Duration::from_millis(100)) {
                        Ok(Some(request)) => {
                            if state.active.fetch_add(1, Ordering::AcqRel) >= MAX_IN_FLIGHT {
                                state.active.fetch_sub(1, Ordering::Release);
                                respond(request, 503, error("api_error", "Claude proxy is busy"));
                            } else {
                                let state = state.clone();
                                thread::spawn(move || {
                                    state.handle(request);
                                    state.active.fetch_sub(1, Ordering::Release);
                                });
                            }
                        }
                        Ok(None) => (),
                        Err(_) => {
                            if !state.stopped.load(Ordering::Acquire) {
                                record_failure();
                            }
                            break;
                        }
                    }
                }
                state.diagnostics.event("proxy_stop", json!({"reason":"accept_loop_exit"}));
            })
            .map_err(|error| format!("start Claude proxy: {error}"))?;
        Ok(Self {
            url: format!("http://{addr}"),
            token,
            server,
            stopped,
            accept: Some(accept),
        })
    }

    pub(super) fn apply(&self, command: &mut Command, debug: bool) {
        if debug {
            eprintln!("agentpack: Claude proxy listening on {}", self.url);
        }
        command
            .env_remove("ANTHROPIC_API_KEY")
            .env("ANTHROPIC_BASE_URL", &self.url)
            .env("ANTHROPIC_AUTH_TOKEN", &self.token)
            .env("CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY", "1");
        for (key, value) in [
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", "claude-opus-4-7"),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "claude-sonnet-4-6"),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", "claude-haiku-4-5"),
            ("ANTHROPIC_SMALL_FAST_MODEL", "claude-haiku-4-5"),
        ] {
            if env::var_os(key).is_none() {
                command.env(key, value);
            }
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.server.unblock();
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

impl State {
    fn handle(&self, mut request: Request) {
        let path = request.url().split('?').next().unwrap_or_default();
        match path {
            "/__agentpack/shutdown" => {
                self.stopped.store(true, Ordering::Release);
                return respond(request, 200, json!({"ok":true}));
            }
            "/health" | "/healthz" => {
                return respond(
                    request,
                    200,
                    json!({"ok":true,"status":"healthy","upstream":self.upstream.url()}),
                );
            }
            _ => (),
        }
        let request_id = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let auth = header(&request, "Authorization")
            .strip_prefix("Bearer ")
            .unwrap_or_default();
        if !bool::from(auth.as_bytes().ct_eq(self.token.as_bytes()))
            && !bool::from(
                header(&request, "x-api-key")
                    .as_bytes()
                    .ct_eq(self.token.as_bytes()),
            )
        {
            let path = match path {
                "/v1/models" => "/v1/models",
                "/v1/messages" => "/v1/messages",
                "/v1/messages/count_tokens" => "/v1/messages/count_tokens",
                _ => "<unknown>",
            };
            self.diagnostics.event("request_rejected", json!({"request_id":request_id,"path":path,"reason":"invalid_proxy_token"}));
            record_failure();
            return respond(
                request,
                401,
                error("authentication_error", "invalid proxy token"),
            );
        }
        if request.method() == &Method::Get && path == "/v1/models" {
            return respond(request, 200, self.models.list());
        }
        let count = path == "/v1/messages/count_tokens";
        if request.method() != &Method::Post || (!count && path != "/v1/messages") {
            return respond(
                request,
                404,
                error("not_found_error", "unknown proxy endpoint"),
            );
        }
        let session = header(&request, "x-claude-code-session-id").to_owned();
        let body = read_body(&mut request);
        let body = match body {
            Ok(body) => body,
            Err(message) => {
                record_failure();
                return respond(request, 400, error("invalid_request_error", &message));
            }
        };
        if count {
            return respond(
                request,
                200,
                json!({"input_tokens":request::count_tokens(&body)}),
            );
        }
        let message = self.message(&body, &session, request_id);
        match message {
            Ok(Message::Full(message)) => respond(request, 200, message),
            Ok(Message::Streaming(stream)) => {
                let headers = vec![
                    response_header("Content-Type", "text/event-stream"),
                    response_header("Cache-Control", "no-cache"),
                ];
                let response = Response::new(StatusCode(200), headers, stream, None, None)
                    .with_chunked_threshold(0);
                if request.respond(response).is_err() {
                    record_failure();
                }
            }
            Err(message) => {
                record_failure();
                respond(request, 502, error("api_error", &message));
            }
        }
    }

    fn message(&self, body: &Value, session: &str, request_id: u64) -> Result<Message, String> {
        let payload = self.models.translate(body, session)?;
        self.diagnostics.event("upstream_request", json!({
            "request_id":request_id,
            "requested_model":request::diagnostic_model(request::text(&body["model"])),
            "upstream_model":request::diagnostic_model(request::text(&payload["model"])),
            "service_tier":request::text(&payload["service_tier"]),
            "transport":self.upstream.transport(),
        }));
        let (events, completion) = self.upstream.events(&payload, session, &self.diagnostics, request_id)?;
        let mut events = TracedEvents {
            events, completion, request_id, bytes: 0, diagnostics: self.diagnostics.clone(),
        };
        let id = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let streaming = body["stream"] == true;
        let reply = Reply::new(
            format!("msg_agentpack_{time}_{id}"),
            request::text(&body["model"]).into(),
            streaming,
        );
        if streaming {
            let mut stream = Stream::new(reply, Box::new(events));
            stream.prime()?;
            Ok(Message::Streaming(stream))
        } else {
            reply.collect(&mut events).map(Message::Full)
        }
    }
}

struct TracedEvents {
    events: Box<dyn Events>,
    completion: &'static str,
    request_id: u64,
    bytes: usize,
    diagnostics: Arc<Diagnostics>,
}

impl Events for TracedEvents {
    fn next_event(&mut self) -> Result<Option<Event>, String> {
        let event = self.events.next_event()?;
        if let Some((_, _, size)) = &event {
            self.bytes += size;
        } else {
            self.diagnostics.event(self.completion, json!({"request_id":self.request_id,"bytes":self.bytes}));
        }
        Ok(event)
    }
}

enum Message {
    Full(Value),
    Streaming(Stream),
}

fn read_body(request: &mut Request) -> Result<Value, String> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(REQUEST_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "read Anthropic request body")?;
    if bytes.len() as u64 > REQUEST_LIMIT {
        return Err("Anthropic request exceeds size limit".into());
    }
    let value =
        serde_json::from_slice::<Value>(&bytes).map_err(|_| "parse Anthropic request JSON")?;
    if value.is_object() {
        Ok(value)
    } else {
        Err("Anthropic request must be a JSON object".into())
    }
}

fn header<'a>(request: &'a Request, name: &str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|header| header.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map_or("", |value| value.value.as_str())
}

pub(super) fn error(kind: &str, message: &str) -> Value {
    json!({"type":"error","error":{"type":kind,"message":message}})
}

fn response_header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static proxy response header")
}

fn respond(request: Request, status: u16, body: Value) {
    let body = crate::pm::go_json_escapes(&body.to_string()) + "\n";
    let response = Response::from_string(body)
        .with_status_code(StatusCode(status))
        .with_header(response_header("Content-Type", "application/json"));
    if request.respond(response).is_err() {
        record_failure();
    }
}

pub(super) fn record_failure() {
    crate::state::obs::command_failure(&["claude".into(), "--proxy".into()]);
}

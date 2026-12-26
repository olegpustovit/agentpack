//! The ACP agent keeps one loopback MCP URL across gateway restarts.
use super::*;
use crate::gateway::worker_conversation::DispatchSlot;
use ring::hmac;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::AtomicUsize;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const ORIGIN: &str = "space.agentpack/crew-delivery";
const DELIVERY: &str = "Agentpack-Crew-Delivery";
const MAXIMUM: u64 = 12 << 20;
const CREW_MAXIMUM: u64 = 1 << 20;

struct State {
    home: PathBuf,
    token: Zeroizing<String>,
    secret: Zeroizing<String>,
    crew: bool,
    attempt: Mutex<String>,
    stop: AtomicBool,
    active: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

pub(super) struct Relay {
    state: Arc<State>,
    listener: Arc<tiny_http::Server>,
    marker: PathBuf,
    thread: Option<thread::JoinHandle<()>>,
    address: SocketAddr,
}

pub(super) fn attempt(id: &str) -> bool {
    id.strip_prefix("crew-")
        .is_some_and(|s| blobs::sha(s).as_deref() == Some(s))
}

impl Relay {
    pub(super) fn running(&self) -> bool {
        self.state.calls.load(Ordering::Acquire) != 0
    }

    pub(super) fn open(home: &Path, endpoint: &Endpoint, crew: bool) -> Result<Self> {
        load_node(&home.join("network"))?;
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0")?);
        let address = server
            .server_addr()
            .to_ip()
            .ok_or("invalid MCP relay address")?;
        let token = Zeroizing::new(format!("{}.{}", endpoint.id, token()?));
        let marker = endpoint.dir.join("tools.token");
        publish_private(&marker, token.as_bytes())?;
        let state = Arc::new(State {
            home: home.into(),
            token,
            secret: Zeroizing::new(endpoint.secret.clone()),
            crew,
            attempt: Mutex::default(),
            stop: AtomicBool::new(false),
            active: Arc::default(),
            calls: Arc::default(),
        });
        let mut relay = Self {
            state,
            listener: server,
            marker,
            thread: None,
            address,
        };
        let (listener, state) = (Arc::clone(&relay.listener), Arc::clone(&relay.state));
        relay.thread = Some(
            thread::Builder::new()
                .name("worker.chat_tools_relay".into())
                .spawn(move || {
                    while !state.stop.load(Ordering::Acquire) {
                        let request = match listener.recv_timeout(Duration::from_millis(100)) {
                            Ok(Some(request)) => request,
                            Ok(None) => continue,
                            Err(_) => {
                                failure("worker.chat_tools_relay", 500, "");
                                break;
                            }
                        };
                        let Some(slot) = DispatchSlot::take(
                            &state.active,
                            32,
                        ) else {
                            fail(request, 503, "too many MCP requests");
                            continue;
                        };
                        let state = Arc::clone(&state);
                        if thread::Builder::new()
                            .name("chat-tools-request".into())
                            .spawn(move || {
                                let _slot = slot;
                                state.serve(request);
                            })
                            .is_err()
                        {
                            failure("worker.chat_tools_relay", 500, "");
                        }
                    }
                })?,
        );
        Ok(relay)
    }

    pub(super) fn servers(&self, http: bool) -> Value {
        let url = format!("http://{}/mcp", self.address);
        if http {
            return json!([{"type":"http","name":"agentpack","url":url,"headers":[{"name":"Authorization","value":format!("Bearer {}", &*self.state.token)}]}]);
        }
        match std::env::current_exe() {
            Ok(executable) => {
                json!([{"name":"agentpack","command":executable,"args":["mcp-bridge",format!("chat:{}",self.state.token.split('.').next().unwrap_or_default()),"--url",url],"env":[]}])
            }
            Err(_) => json!([]),
        }
    }

    pub(super) fn begin(&self, id: &str) -> Value {
        if !self.state.crew || !attempt(id) {
            return Value::Null;
        }
        *self.state.attempt.lock().unwrap() = id.to_owned();
        json!({(ORIGIN):self.state.tag("origin",id)})
    }

    pub(super) fn revoke(&self) {
        self.state.attempt.lock().unwrap().clear();
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.revoke();
        self.state.stop.store(true, Ordering::Release);
        self.listener.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if fs::remove_file(&self.marker).is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
            failure("worker.chat_tools_relay", 500, "");
        }
    }
}

impl State {
    fn tag(&self, purpose: &str, attempt: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.secret.as_bytes());
        let message = format!("agentpack.crew.{purpose}.v1\0{}\0{attempt}", &*self.token);
        hmac::sign(&key, message.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn serve(&self, mut req: Request) {
        let forwarded = [
            "Origin",
            "Forwarded",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Proto",
        ];
        let expected = Zeroizing::new(format!("Bearer {}", &*self.token));
        let mut auth = req
            .headers()
            .iter()
            .filter(|h| h.field.equiv("Authorization"));
        if req.url().split('?').next() != Some("/mcp") {
            return fail(req, 404, "404 page not found");
        }
        if self.crew && req.url() != "/mcp"
            || req.remote_addr().is_none_or(|a| !a.ip().is_loopback())
            || req.headers().iter().any(|h| {
                forwarded.iter().any(|s| h.field.equiv(s))
                    || h.field.equiv("Connection")
                        && h.value
                            .as_str()
                            .split(',')
                            .any(|v| v.trim().eq_ignore_ascii_case("authorization"))
            })
            || auth
                .next()
                .is_none_or(|h| !bool::from(h.value.as_bytes().ct_eq(expected.as_bytes())))
            || auth.next().is_some()
        {
            return if self.crew {
                fail(req, 403, "crew tool call denied")
            } else {
                respond(
                    req,
                    401,
                    "application/json",
                    "{\"error\":\"invalid_token\"}\n".into(),
                )
            };
        }
        let method = req.method().as_str();
        if self.crew && method != "POST" {
            let response = Response::from_string("method not allowed\n")
                .with_status_code(405)
                .with_header(tiny_http::Header::from_bytes("Allow", "POST").unwrap());
            let _ = req.respond(response);
            return;
        }
        let method = method.to_owned();
        if self.crew
            && req
                .headers()
                .iter()
                .any(|h| h.field.equiv("Content-Encoding"))
        {
            return fail(req, 415, "crew tool call denied");
        }
        let limit = if self.crew { CREW_MAXIMUM } else { MAXIMUM };
        let mut data = Vec::new();
        if req
            .as_reader()
            .take(limit + 1)
            .read_to_end(&mut data)
            .is_err()
        {
            return fail(req, 400, "invalid request");
        }
        if data.len() as u64 > limit {
            return fail(req, 413, "request too large");
        }
        let proof = if self.crew {
            match self.verify_origin(&data) {
                Ok((body, proof)) => {
                    data = body;
                    proof
                }
                Err((status, id)) => {
                    failure(
                        "worker.authorize_crew_tool_call",
                        status.into(),
                        header(&req, "traceparent"),
                    );
                    if id.is_null() {
                        return fail(req, status, "crew tool call denied");
                    }
                    return respond(req,status,"application/json",json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"crew tool call denied"}}).to_string());
                }
            }
        } else {
            String::new()
        };
        // A gateway restart must reach the agent as a JSON-RPC error it can retry; plain text
        // makes MCP clients drop the agentpack tools for the rest of the chat.
        let rpc = serde_json::from_slice::<Value>(&data).unwrap_or_default();
        let rpc_id = rpc["id"].clone();
        // An idle Claude reconnects every few minutes and holds a subscription open: only a tool call is work.
        let _call = (rpc["method"] == "tools/call").then(|| DispatchSlot::take(&self.calls, usize::MAX));
        let unavailable = |req: Request, id: &Value| {
            let body = if id.is_null() {
                json!({"error":"agentpack gateway is restarting; retry"})
            } else {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"agentpack gateway is restarting; retry the call"}})
            };
            respond(req, if id.is_null() { 503 } else { 200 }, "application/json", body.to_string())
        };
        let Some(address) = self.gateway() else {
            failure("worker.chat_tools_relay", 502, header(&req, "traceparent"));
            return unavailable(req, &rpc_id);
        };
        let endpoint = format!("http://{address}/mcp");
        let client = crate::gateway::lifecycle::local_client(Duration::from_secs(120));
        let mut request = ureq::http::Request::builder()
            .method(method.as_str())
            .uri(&endpoint)
            .header("Authorization", expected.as_str());
        for header in req.headers() {
            let name = header.field.as_str().as_str();
            if [
                "Accept",
                "Content-Type",
                "Mcp-Protocol-Version",
                "Mcp-Session-Id",
                "Mcp-Method",
                "Mcp-Name",
                "Last-Event-ID",
                "traceparent",
            ]
            .iter()
            .any(|candidate| name.eq_ignore_ascii_case(candidate))
                || name.to_ascii_lowercase().starts_with("mcp-param-")
            {
                request = request.header(name, header.value.as_str());
            }
        }
        if !proof.is_empty() {
            request = request.header(DELIVERY, &proof);
        }
        let Ok(request) = request.body(data) else {
            return fail(req, 400, "invalid request");
        };
        let result = client.run(request);
        let Ok(response) = result else {
            failure("worker.chat_tools_relay", 502, header(&req, "traceparent"));
            return unavailable(req, &rpc_id);
        };
        let (parts, body) = response.into_parts();
        let headers = parts
            .headers
            .iter()
            .filter(|(name, _)| {
                matches!(
                    name.as_str(),
                    "content-type"
                        | "mcp-session-id"
                        | "mcp-protocol-version"
                        | "allow"
                        | "cache-control"
                        | "www-authenticate"
                        | "x-agentpack-trace"
                )
            })
            .filter_map(|(name, value)| {
                tiny_http::Header::from_bytes(name.as_str(), value.as_bytes()).ok()
            })
            .collect();
        let sse = parts
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        if sse {
            let trace = header(&req, "traceparent").to_owned();
            if stream_response(req, parts.status.as_u16(), headers, body.into_reader()).is_err() {
                failure("worker.chat_tools_relay", 502, &trace);
            }
            return;
        }
        let size = body.content_length().and_then(|n| usize::try_from(n).ok());
        let trace = header(&req, "traceparent").to_owned();
        if req
            .respond(Response::new(
                tiny_http::StatusCode(parts.status.as_u16()),
                headers,
                body.into_reader(),
                size,
                None,
            ))
            .is_err()
        {
            failure("worker.chat_tools_relay", 502, &trace);
        }
    }

    fn gateway(&self) -> Option<SocketAddr> {
        let end = Instant::now() + Duration::from_secs(90);
        while !self.stop.load(Ordering::Acquire) && Instant::now() < end {
            if let Ok((_, addr)) = load_node(&self.home.join("network")) {
                if addr.ip().is_loopback()
                    && TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
                {
                    return Some(addr);
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn verify_origin(&self, raw: &[u8]) -> std::result::Result<(Vec<u8>, String), (u16, Value)> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Rpc<'a> {
            jsonrpc: &'a str,
            method: &'a str,
            id: Option<Value>,
            #[serde(borrow)]
            params: Option<&'a serde_json::value::RawValue>,
        }
        #[derive(serde::Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Params {
            name: String,
            arguments: Option<Value>,
            #[serde(rename = "_meta")]
            meta: Option<Meta>,
        }
        #[derive(serde::Serialize, Deserialize)]
        struct Meta {
            #[serde(rename = "space.agentpack/crew-delivery", skip_serializing, default)]
            capability: Option<String>,
            #[serde(flatten)]
            fields: BTreeMap<String, Value>,
        }
        let bad = || (400, Value::Null);
        let rpc: Rpc = serde_json::from_slice(raw).map_err(|_| bad())?;
        if rpc.jsonrpc != "2.0" {
            return Err(bad());
        }
        let id = rpc.id.filter(|v| v.is_number() || v.is_string());
        if rpc.method == "tools/call" {
            let id = id.ok_or_else(bad)?;
            let params: Params =
                serde_json::from_str(rpc.params.ok_or_else(bad)?.get()).map_err(|_| bad())?;
            if params.name.is_empty() {
                return Err(bad());
            }
            let attempt = self.attempt.lock().unwrap();
            let capability = params
                .meta
                .as_ref()
                .and_then(|meta| meta.capability.as_ref());
            // Standard MCP clients can omit ACP extension metadata. The authenticated
            // relay still binds delivery to the Crew prompt it is currently serving.
            if attempt.is_empty()
                || capability.is_some_and(|capability| {
                    !bool::from(
                        self.tag("origin", &attempt)
                            .as_bytes()
                            .ct_eq(capability.as_bytes()),
                    )
                })
            {
                return Err((403, id));
            }
            let proof = format!("{attempt}.{}", self.tag("delivery", &attempt));
            return Ok((
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params})
                    .to_string()
                    .into_bytes(),
                proof,
            ));
        }
        if !matches!(
            rpc.method,
            "initialize" | "notifications/initialized" | "tools/list" | "ping"
        ) || (rpc.method != "notifications/initialized") != id.is_some()
        {
            return Err(bad());
        }
        if let Some(params) = rpc.params {
            let params: Value = serde_json::from_str(params.get()).map_err(|_| bad())?;
            if !params.is_object() || params["_meta"].get(ORIGIN).is_some() {
                return Err(bad());
            }
        }
        Ok((raw.to_vec(), String::new()))
    }
}

fn stream_response(
    req: Request,
    status: u16,
    headers: Vec<tiny_http::Header>,
    mut body: impl Read,
) -> io::Result<()> {
    let version = req.http_version().clone();
    let mut out = req.into_writer();
    let head = Response::new(
        tiny_http::StatusCode(status),
        headers,
        io::empty(),
        Some(0),
        None,
    )
    .with_chunked_threshold(0);
    head.raw_print(&mut out, version, &[], true, None)?;
    out.flush()?;
    let mut buffer = [0; 16 << 10];
    let mut chunks = chunked_transfer::Encoder::new(&mut out);
    loop {
        let count = body.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        chunks.write_all(&buffer[..count])?;
        chunks.flush()?;
        chunks.get_mut().flush()?;
    }
    drop(chunks);
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_tool_call_is_running_work() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("network");
        fs::create_dir(&dir).unwrap();
        // Accepts every request and never answers.
        let gateway = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let node = json!({"address":gateway.local_addr().unwrap().to_string(),"secret":"0".repeat(64)});
        fs::write(dir.join("node.json"), node.to_string()).unwrap();
        let endpoint = Endpoint {
            _claim: None,
            dir,
            secret: "secret".into(),
            server: Server::http("127.0.0.1:0").unwrap(),
            id: "chat".into(),
            stop: Arc::default(),
        };
        let relay = Relay::open(home.path(), &endpoint, false).unwrap();
        let call = |method: &str| {
            let body = json!({"jsonrpc":"2.0","id":1,"method":method}).to_string();
            let mut stream = TcpStream::connect(relay.address).unwrap();
            write!(
                stream,
                "POST /mcp HTTP/1.1\r\nHost: relay\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
                &*relay.state.token,
                body.len()
            )
            .unwrap();
            // The relay first probes the port, then forwards the request.
            let mut forwarded = Vec::new();
            for _ in 0..2 {
                forwarded.push(gateway.accept().unwrap().0);
            }
            (stream, forwarded)
        };
        let _connected = ["server/discover", "tools/list", "subscriptions/listen"].map(call);
        assert!(!relay.running());
        let _working = call("tools/call");
        assert!(relay.running());
    }

    #[test]
    fn crew_origin_is_bound_to_attempt_and_stripped() {
        let state = State {
            home: PathBuf::new(),
            token: Zeroizing::new("chat.token".into()),
            secret: Zeroizing::new("worker-secret".into()),
            crew: true,
            attempt: Mutex::new("crew-first".into()),
            stop: AtomicBool::new(false),
            active: Arc::default(),
            calls: Arc::default(),
        };
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"crew_update", "arguments":{"status":"done"},
            "_meta":{(ORIGIN):state.tag("origin","crew-first"),"progressToken":"progress"}
        }})
        .to_string();
        let (body, proof) = state.verify_origin(request.as_bytes()).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["params"]["_meta"], json!({"progressToken":"progress"}));
        assert_eq!(
            proof,
            format!("crew-first.{}", state.tag("delivery", "crew-first"))
        );
        let standard = br#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"execute","arguments":{"code":"text(1)"}}}"#;
        assert_eq!(state.verify_origin(standard).unwrap().1, proof);
        let duplicate = request.replace(
            r#""progressToken":"#,
            r#""space.agentpack/crew-delivery":"spoofed","progressToken":"#,
        );
        assert_eq!(
            state.verify_origin(duplicate.as_bytes()).unwrap_err().0,
            400
        );
        *state.attempt.lock().unwrap() = "crew-second".into();
        assert_eq!(
            state.verify_origin(request.as_bytes()).unwrap_err(),
            (403, json!(1))
        );
        state.attempt.lock().unwrap().clear();
        assert_eq!(state.verify_origin(standard).unwrap_err(), (403, json!(2)));
    }
}

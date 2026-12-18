//! The ACP agent keeps one loopback MCP URL across gateway restarts.
use super::*;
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
                        let Some(slot) = crate::gateway::worker_conversation::DispatchSlot::take(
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
        if req.url() != "/mcp"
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
            return fail(req, 403, "crew tool call denied");
        }
        let method = req.method().as_str();
        if self.crew && method != "POST" || !matches!(method, "POST" | "GET" | "DELETE") {
            let response = Response::from_string("method not allowed\n")
                .with_status_code(405)
                .with_header(
                    tiny_http::Header::from_bytes(
                        "Allow",
                        if self.crew {
                            "POST"
                        } else {
                            "GET, POST, DELETE"
                        },
                    )
                    .unwrap(),
                );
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
        let Some(address) = self.gateway() else {
            failure("worker.chat_tools_relay", 502, header(&req, "traceparent"));
            return fail(req, 502, "gateway unavailable");
        };
        let endpoint = format!("http://{address}/mcp");
        let client = crate::gateway::lifecycle::local_client(Duration::from_secs(120));
        let headers = req
            .headers()
            .iter()
            .filter(|h| {
                [
                    "Accept",
                    "Content-Type",
                    "Mcp-Protocol-Version",
                    "Mcp-Session-Id",
                    "traceparent",
                ]
                .iter()
                .any(|s| h.field.equiv(s))
            })
            .map(|h| {
                (
                    h.field.as_str().as_str().to_owned(),
                    h.value.as_str().to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let result = if method == "POST" {
            let mut upstream = client
                .post(&endpoint)
                .header("Authorization", expected.as_str());
            for (key, value) in &headers {
                upstream = upstream.header(key, value);
            }
            if !proof.is_empty() {
                upstream = upstream.header(DELIVERY, &proof);
            }
            upstream.send(data)
        } else {
            let mut upstream = if method == "GET" {
                client.get(&endpoint)
            } else {
                client.delete(&endpoint)
            }
            .header("Authorization", expected.as_str());
            for (key, value) in &headers {
                upstream = upstream.header(key, value);
            }
            upstream.call()
        };
        let Ok(mut response) = result else {
            failure("worker.chat_tools_relay", 502, header(&req, "traceparent"));
            return fail(req, 502, "gateway unavailable");
        };
        let status = response.status().as_u16();
        let returned_headers = response
            .headers()
            .iter()
            .filter(|(k, _)| {
                matches!(
                    k.as_str(),
                    "content-type"
                        | "mcp-session-id"
                        | "mcp-protocol-version"
                        | "allow"
                        | "cache-control"
                        | "x-agentpack-trace"
                )
            })
            .filter_map(|(k, v)| tiny_http::Header::from_bytes(k.as_str(), v.as_bytes()).ok())
            .collect::<Vec<_>>();
        let Ok(body) = response
            .body_mut()
            .with_config()
            .limit(2 << 20)
            .read_to_vec()
        else {
            return fail(req, 502, "gateway response unavailable");
        };
        let size = body.len();
        let _ = req.respond(Response::new(
            tiny_http::StatusCode(status),
            returned_headers,
            io::Cursor::new(body),
            Some(size),
            None,
        ));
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
            capability: String,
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
            let Some(meta) = &params.meta else {
                return Err((403, id));
            };
            if attempt.is_empty()
                || !bool::from(
                    self.tag("origin", &attempt)
                        .as_bytes()
                        .ct_eq(meta.capability.as_bytes()),
                )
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

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}

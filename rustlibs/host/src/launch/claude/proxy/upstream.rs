use super::{Diagnostics, reply::{EVENT_LIMIT, Event, Events, http_events}};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufReader, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest, protocol::WebSocketConfig};
use url::Url;

const CODEX_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
const OPENAI_URL: &str = "https://api.openai.com/v1/responses";
const WS_BETA: &str = "responses_websockets=2026-02-06";

enum Transport {
    Http,
    WebSocket,
    Auto,
}

#[derive(Clone)]
struct Auth {
    token: String,
    account: String,
    path: Option<PathBuf>,
}

impl Drop for Auth {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.token.zeroize();
    }
}

pub(super) struct Upstream {
    auth: Mutex<Auth>,
    endpoint: Url,
    transport: Transport,
    http: OnceLock<ureq::Agent>,
    connect: Duration,
    request: Duration,
    idle: Duration,
}

impl Upstream {
    pub(super) fn load() -> Result<Self, String> {
        let (auth, default_url) = load_auth()?;
        let endpoint = env::var("AGENTPACK_PROXY_UPSTREAM_URL").unwrap_or_default();
        let endpoint = Url::parse(if endpoint.trim().is_empty() {
            default_url
        } else {
            endpoint.trim()
        })
        .map_err(|_| "invalid Claude proxy upstream URL")?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
        {
            return Err("invalid Claude proxy upstream URL".into());
        }
        let transport = match env::var("AGENTPACK_PROXY_TRANSPORT")
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Ok("http") => Transport::Http,
            Ok("auto") => Transport::Auto,
            Err(_) if default_url == OPENAI_URL => Transport::Http,
            _ => Transport::WebSocket,
        };
        Ok(Self {
            auth: Mutex::new(auth),
            endpoint,
            transport,
            http: OnceLock::new(),
            connect: timeout("AGENTPACK_PROXY_WS_CONNECT_TIMEOUT_SECS", 15),
            request: timeout("AGENTPACK_PROXY_REQUEST_TIMEOUT_SECS", 300),
            idle: timeout("AGENTPACK_PROXY_WS_IDLE_TIMEOUT_SECS", 300),
        })
    }

    pub(super) fn url(&self) -> &str {
        self.endpoint.as_str()
    }

    pub(super) fn transport(&self) -> &'static str {
        match self.transport {
            Transport::Http => "http",
            Transport::WebSocket => "websocket",
            Transport::Auto => "auto",
        }
    }

    pub(super) fn start_fields(&self, address: SocketAddr) -> Value {
        json!({
            "bind_addr":address.to_string(), "transport":self.transport(),
            "request_timeout_ms":self.request.as_millis() as u64,
            "connect_timeout_ms":self.connect.as_millis() as u64,
            "websocket_idle_timeout_ms":self.idle.as_millis() as u64,
        })
    }

    pub(super) fn events(
        &self,
        payload: &Value,
        session: &str,
        diagnostics: &Diagnostics,
        request_id: u64,
    ) -> Result<(Box<dyn Events>, &'static str), String> {
        let auth = self
            .auth
            .lock()
            .map_err(|_| "Claude proxy auth is unavailable")?
            .clone();
        if !matches!(self.transport, Transport::Http) {
            match self.web_socket(&auth, payload, session) {
                Ok(events) => return Ok((events, "websocket_complete")),
                Err(error) if matches!(self.transport, Transport::WebSocket) => return Err(error),
                Err(error) => {
                    diagnostics.event("transport_fallback", json!({"request_id":request_id,"from":"websocket","to":"http","error":error}));
                    super::record_failure();
                }
            }
        }
        let mut response = self.send_http(&auth, payload, session)?;
        if response.status().as_u16() == 401 {
            if let Some(auth) = self.renewed(&auth)? {
                drop(response);
                response = self.send_http(&auth, payload, session)?;
            }
        }
        if !response.status().is_success() {
            return Err(format!(
                "upstream Codex request failed: HTTP {}",
                response.status().as_u16()
            ));
        }
        Ok((http_events(BufReader::new(response.into_body().into_reader())), "http_complete"))
    }

    fn send_http(
        &self,
        auth: &Auth,
        payload: &Value,
        session: &str,
    ) -> Result<ureq::http::Response<ureq::Body>, String> {
        let agent = self
            .http
            .get_or_init(|| crate::launch::http_agent(Some(self.request)));
        let mut request = agent.post(self.endpoint.as_str());
        for (key, value) in auth.headers(session, false) {
            request = request.header(key, value);
        }
        let data = crate::pm::go_json_escapes(&payload.to_string());
        request
            .send(data.as_bytes())
            .map_err(|_| "upstream Codex HTTP request failed".into())
    }

    fn renewed(&self, original: &Auth) -> Result<Option<Auth>, String> {
        let Some(path) = &original.path else {
            return Ok(None);
        };
        let mut current = self
            .auth
            .lock()
            .map_err(|_| "Claude proxy auth is unavailable")?;
        if current.token != original.token {
            return Ok(Some(current.clone()));
        }
        let next_path = resolve_auth_file(false).unwrap_or_else(|_| path.clone());
        let (next, _) = file_auth(&next_path)?;
        if next.path.is_some() && next.token != original.token {
            *current = next.clone();
            Ok(Some(next))
        } else {
            Err("Codex credentials were rejected and the local gateway has no Codex refresh endpoint; sign in again with agentpack codex login".into())
        }
    }

    fn web_socket(
        &self,
        auth: &Auth,
        payload: &Value,
        session: &str,
    ) -> Result<Box<dyn Events>, String> {
        let result = self.connect_ws(auth, payload, session);
        let result = match result {
            Err((401 | 403, message)) => {
                if let Some(auth) = self.renewed(auth)? {
                    self.connect_ws(&auth, payload, session)
                } else {
                    return Err(message);
                }
            }
            result => result,
        };
        result
            .map(|events| Box::new(events) as Box<dyn Events>)
            .map_err(|(_, message)| message)
    }

    fn connect_ws(
        &self,
        auth: &Auth,
        payload: &Value,
        session: &str,
    ) -> Result<WsEvents, (u16, String)> {
        let fail = |message: &str| (0, message.to_owned());
        let mut endpoint = self.endpoint.clone();
        let scheme = if endpoint.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        endpoint
            .set_scheme(scheme)
            .map_err(|_| fail("invalid Codex WebSocket URL"))?;
        let mut request = endpoint
            .as_str()
            .into_client_request()
            .map_err(|_| fail("invalid Codex WebSocket request"))?;
        for (key, value) in auth.headers(session, true) {
            request.headers_mut().insert(
                key,
                value
                    .parse()
                    .map_err(|_| fail("invalid Codex WebSocket header"))?,
            );
        }
        let host = endpoint.host_str().unwrap();
        let port = endpoint.port_or_known_default().unwrap();
        let addresses = (host.trim_matches(['[', ']']), port)
            .to_socket_addrs()
            .map_err(|_| fail("resolve Codex WebSocket endpoint"))?;
        let mut sockets =
            addresses.map(|address| TcpStream::connect_timeout(&address, self.connect));
        let stream = sockets
            .find_map(Result::ok)
            .ok_or_else(|| fail("connect Codex WebSocket"))?;
        stream
            .set_read_timeout(Some(self.connect))
            .and_then(|()| stream.set_write_timeout(Some(self.connect)))
            .map_err(|_| fail("configure Codex WebSocket timeout"))?;
        let stream = if scheme == "wss" {
            let name =
                rustls::pki_types::ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
                    .map_err(|_| fail("invalid Codex TLS name"))?;
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            let setup = rustls::ClientConfig::builder_with_provider(
                rustls::crypto::ring::default_provider().into(),
            )
            .with_safe_default_protocol_versions()
            .map_err(|_| fail("configure Codex WebSocket TLS"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
            let session = rustls::ClientConnection::new(Arc::new(setup), name)
                .map_err(|_| fail("configure Codex WebSocket TLS"))?;
            Connection::Tls(Box::new(rustls::StreamOwned::new(session, stream)))
        } else {
            Connection::Tcp(stream)
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(EVENT_LIMIT))
            .max_frame_size(Some(EVENT_LIMIT));
        let (mut socket, _) = tungstenite::client::client_with_config(
            request,
            stream,
            Some(config),
        )
        .map_err(|error| {
            if let tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)) = error
            {
                let code = response.status().as_u16();
                (
                    code,
                    format!("Codex WebSocket handshake failed: HTTP {code}"),
                )
            } else {
                fail("connect Codex WebSocket")
            }
        })?;
        socket
            .get_ref()
            .tcp()
            .set_read_timeout(Some(self.idle))
            .map_err(|_| fail("configure Codex WebSocket idle timeout"))?;
        let mut payload = payload.clone();
        payload.as_object_mut().unwrap().remove("stream");
        payload["type"] = "response.create".into();
        socket
            .send(Message::Text(
                crate::pm::go_json_escapes(&payload.to_string()).into(),
            ))
            .map_err(|_| fail("send Codex WebSocket response.create"))?;
        let mut events = WsEvents {
            socket,
            first: None,
            terminal: false,
        };
        events.first = events.read().map_err(|error| fail(&error))?;
        let first = events
            .first
            .as_ref()
            .ok_or_else(|| fail("Codex WebSocket closed before terminal event"))?;
        let (_, first, _) = first;
        let status = first["status"]
            .as_u64()
            .or_else(|| first["status_code"].as_u64())
            .unwrap_or_default();
        let code = first["error"]["code"].as_str().unwrap_or_default();
        if matches!(status, 401 | 403 | 429) || code == "previous_response_not_found" {
            // Errors inside an accepted WebSocket are setup failures, without a second auth retry.
            return Err(fail("Codex WebSocket setup error"));
        }
        Ok(events)
    }
}

impl Auth {
    fn headers(&self, session: &str, web_socket: bool) -> BTreeHeaders {
        let mut headers = vec![
            ("content-type", "application/json".into()),
            ("accept", "text/event-stream".into()),
            ("authorization", format!("Bearer {}", self.token)),
            ("originator", "claude-code-proxy".into()),
            (
                "openai-beta",
                if web_socket {
                    WS_BETA
                } else {
                    "responses=experimental"
                }
                .into(),
            ),
            ("user-agent", "agentpack-claude-proxy".into()),
        ];
        if !self.account.is_empty() {
            headers.push(("chatgpt-account-id", self.account.clone()));
        }
        if !session.is_empty() {
            headers.extend([
                ("session_id", session.into()),
                ("x-client-request-id", session.into()),
                ("x-codex-window-id", format!("{session}:0")),
            ]);
        }
        headers
    }
}

type BTreeHeaders = Vec<(&'static str, String)>;

fn timeout(key: &str, default: u64) -> Duration {
    Duration::from_secs(
        env::var(key)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .filter(|value| *value != 0)
            .unwrap_or(default),
    )
}

fn load_auth() -> Result<(Auth, &'static str), String> {
    let key = env::var("OPENAI_API_KEY").unwrap_or_default();
    if !key.trim().is_empty() {
        return Ok((
            Auth {
                token: key.trim().into(),
                account: String::new(),
                path: None,
            },
            OPENAI_URL,
        ));
    }
    let path = resolve_auth_file(true)?;
    file_auth(&path)
}

fn resolve_auth_file(import_legacy: bool) -> Result<PathBuf, String> {
    use crate::launch::codex::legacy_auth;

    const MISSING: &str = "OPENAI_API_KEY is unset and no Codex auth.json is available for proxy auth";
    if let Some(path) = env::var_os("AGENTPACK_PROXY_AUTH_JSON")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Ok(path);
    }
    let native = crate::launch::user_home()?.join(".codex");
    let shared = crate::libraries::agentpack_home()
        .ok_or(MISSING)?
        .join("shared/codex/auth.json");
    if let Some(path) = legacy_auth::existing(&native, &shared) {
        return Ok(path);
    }
    // Only the foreground launch may ask the platform credential store for approval.
    if import_legacy {
        return legacy_auth::import(&native, &shared)?.ok_or_else(|| MISSING.into());
    }
    Err(MISSING.into())
}

fn file_auth(path: &Path) -> Result<(Auth, &'static str), String> {
    let bytes = zeroize::Zeroizing::new(
        crate::launch::files::read_regular(path)?.ok_or("cannot read Codex proxy credentials")?,
    );
    let value =
        serde_json::from_slice::<Value>(&bytes).map_err(|_| "invalid Codex proxy credentials")?;
    for (field, account) in [
        (&value["personal_access_token"], ""),
        (
            &value["tokens"]["access_token"],
            value["tokens"]["account_id"].as_str().unwrap_or_default(),
        ),
    ] {
        if let Some(token) = field.as_str().filter(|token| !token.trim().is_empty()) {
            return Ok((
                Auth {
                    token: token.into(),
                    account: account.into(),
                    path: Some(path.into()),
                },
                CODEX_URL,
            ));
        }
    }
    if let Some(token) = value["OPENAI_API_KEY"]
        .as_str()
        .filter(|token| !token.trim().is_empty())
    {
        return Ok((
            Auth {
                token: token.into(),
                account: String::new(),
                path: None,
            },
            OPENAI_URL,
        ));
    }
    Err("codex auth file did not contain an API key, ChatGPT access token, or personal access token".into())
}

enum Connection {
    Tcp(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Connection {
    fn tcp(&self) -> &TcpStream {
        match self {
            Self::Tcp(stream) => stream,
            Self::Tls(stream) => stream.get_ref(),
        }
    }
}

impl Read for Connection {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.read(data),
            Self::Tls(stream) => stream.read(data),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Tcp(stream) => stream.write(data),
            Self::Tls(stream) => stream.write(data),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Tcp(stream) => stream.flush(),
            Self::Tls(stream) => stream.flush(),
        }
    }
}

struct WsEvents {
    socket: WebSocket<Connection>,
    first: Option<Event>,
    terminal: bool,
}

impl WsEvents {
    fn read(&mut self) -> Result<Option<Event>, String> {
        if self.terminal {
            return Ok(None);
        }
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        self.terminal = matches!(
                            value["type"].as_str(),
                            Some(
                                "response.completed"
                                    | "response.failed"
                                    | "response.incomplete"
                                    | "response.done"
                                    | "error"
                            )
                        );
                        return Ok(Some((String::new(), value, text.len())));
                    }
                }
                Ok(Message::Binary(_)) => {
                    return Err("unexpected binary Codex WebSocket frame".into());
                }
                Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) => {
                    return Ok(None);
                }
                Ok(Message::Ping(_)) => self
                    .socket
                    .flush()
                    .map_err(|_| "respond to Codex WebSocket ping")?,
                Ok(_) => (),
                Err(_) => return Err("read Codex WebSocket response".into()),
            }
        }
    }
}

impl Events for WsEvents {
    fn next_event(&mut self) -> Result<Option<Event>, String> {
        match self.first.take() {
            Some(first) => Ok(Some(first)),
            None => self.read(),
        }
    }
}

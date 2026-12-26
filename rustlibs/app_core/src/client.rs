use crate::auth::{Auth, TokenStorage};
use crate::gateway::Gateway;
use std::io::{self, Read};
use std::time::{Duration, Instant};
use ureq::http::{Method, Response, StatusCode};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

#[derive(Clone, Copy, Default)]
pub enum Timeout {
    #[default]
    Default,
    Minute,
    Long,
}

impl Timeout {
    pub(crate) fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::Default => 2,
            Self::Minute => 60,
            Self::Long => 120,
        })
    }
}

#[derive(Default)]
pub(crate) struct Options<'a> {
    pub(crate) node: Option<&'a str>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) stream: bool,
    pub(crate) allow_conflict: bool,
    /// Hand back a refused write, whose text says why.
    pub(crate) keep_refusal: bool,
    pub(crate) idempotency_key: Option<&'a str>,
    pub(crate) mime: Option<&'a str>,
}

pub(crate) const MAX_RESPONSE: u64 = 64 * 1024 * 1024;

pub(crate) struct Body<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) trace: Option<Box<str>>,
}

pub struct Client {
    pub(crate) gateway: Gateway,
    pub(crate) agent: ureq::Agent,
    buffer: Vec<u8>,
    used_connection: bool,
    next_request_key: Option<Box<str>>,
    deadline: Option<Instant>,
    pub(crate) token: Option<crate::auth::Token>,
    pub(crate) storage: TokenStorage,
    pub(crate) snapshot: Option<crate::snapshot::Cache>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    SignedOut,
    NeedsUpdate,
    InvalidResponse,
    Unreachable,
    Storage,
    /// This computer could not keep what was to be sent.
    Outbox(io::ErrorKind),
    Status(u16),
    StopBeforeClose,
    GitMergeConflict,
    WorktreeStillPresent,
    ReviewRequired,
    OutcomeUnconfirmed,
}

impl ErrorKind {
    /// Why nothing could be kept for sending, in place of the action's own "Couldn't …".
    pub fn outbox_reason(&self) -> Option<&'static str> {
        use io::ErrorKind as Io;
        let Self::Outbox(kind) = self else { return None };
        Some(match kind {
            Io::PermissionDenied => "Couldn't save on this computer: permission denied",
            Io::StorageFull | Io::QuotaExceeded => "Couldn't save on this computer: the disk is full",
            Io::ReadOnlyFilesystem => "Couldn't save on this computer: the disk is read-only",
            Io::Unsupported => "Couldn't save on this computer: this disk can't lock files",
            Io::IsADirectory | Io::NotADirectory => "Couldn't save on this computer: a file of the app is in the way",
            _ => "Couldn't save on this computer",
        })
    }

    pub fn unavailable_label(&self) -> Option<&'static str> {
        match self {
            Self::NeedsUpdate => Some("Needs update"),
            Self::Unreachable => Some("Offline"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub kind: ErrorKind,
    pub trace: Option<Box<str>>,
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self { kind, trace: None }
    }
}

impl Client {
    pub fn new(gateway: Gateway, storage: TokenStorage) -> io::Result<Self> {
        let token = storage.token(gateway.origin())?;
        let mut config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(5)))
            .http_status_as_error(false);
        if !gateway.origin().starts_with("http://") {
            let roots: RootCerts = rustls_native_certs::load_native_certs()
                .certs
                .into_iter()
                .map(|certificate| Certificate::from_der(certificate.as_ref()).to_owned())
                .collect::<Vec<_>>()
                .into();
            #[allow(deprecated)]
            let tls = TlsConfig::builder()
                .root_certs(roots)
                .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
                .build();
            config = config.tls_config(tls);
        }
        let agent = config.build().new_agent();
        let snapshot = crate::snapshot::Cache::system(gateway.origin()).ok();
        let client = Self {
            gateway,
            agent,
            buffer: Vec::new(),
            used_connection: false,
            next_request_key: None,
            deadline: None,
            token,
            storage,
            snapshot: None,
        };
        Ok(match snapshot {
            Some(snapshot) => client.with_snapshot(snapshot),
            None => client,
        })
    }

    pub fn with_snapshot(mut self, mut snapshot: crate::snapshot::Cache) -> Self {
        if let Some(token) = &self.token {
            snapshot.bind_to(token);
        }
        self.snapshot = Some(snapshot);
        self
    }

    pub fn uses_sign_in(&self, token: &crate::auth::Token) -> bool {
        self.token.as_ref() == Some(token)
    }

    /// Release completed request connections and oversized response scratch at the end of a worker batch.
    pub fn close_idle_connections(&mut self) {
        if std::mem::take(&mut self.used_connection) {
            self.agent = self.agent.config().clone().new_agent();
        }
        self.release_large_response();
    }

    pub fn for_worker(&self) -> Self {
        Self {
            gateway: self.gateway.clone(),
            // A worker can close its pool without interrupting other workers.
            agent: ureq::Agent::new_with_config(self.agent.config().clone()),
            buffer: Vec::new(),
            used_connection: false,
            next_request_key: None,
            deadline: None,
            token: self.token.clone(),
            storage: self.storage,
            snapshot: self.snapshot.clone(),
        }
    }

    pub fn write_snapshot(
        &mut self,
        now: std::time::Instant,
        sessions: &[crate::store::SessionRow],
        chats: &[crate::snapshot::CachedChat],
        views: &crate::snapshot::Views,
    ) -> io::Result<Option<std::time::Instant>> {
        if self.auth() == Auth::SignedIn {
            if let Some(snapshot) = self.snapshot.as_mut() {
                return snapshot.write(now, sessions, chats, views);
            }
        }
        Ok(None)
    }

    pub fn read_snapshot(&self) -> io::Result<crate::snapshot::Snapshot> {
        match (&self.token, &self.snapshot) {
            (Some(_), Some(snapshot)) => snapshot.load(),
            _ => Ok(crate::snapshot::Snapshot::default()),
        }
    }

    pub fn auth(&self) -> Auth {
        if self.token.as_ref().is_some_and(|token| !token.retired()) {
            Auth::SignedIn
        } else {
            Auth::SignedOut
        }
    }

    pub fn get(&mut self, path: &str) -> Result<&[u8], Error> {
        self.read(path, None, Timeout::Default)
            .map(|body| body.bytes)
    }

    pub(crate) fn release_large_response(&mut self) {
        if self.buffer.capacity() > 256 * 1024 {
            self.buffer = Vec::new();
        }
    }

    pub(crate) fn read(
        &mut self,
        path: &str,
        node: Option<&str>,
        timeout: Timeout,
    ) -> Result<Body<'_>, Error> {
        if self.token.is_none() && path != "/api/status" {
            return Err(ErrorKind::SignedOut.into());
        }
        self.request(
            Method::GET,
            path,
            None,
            Options {
                node,
                timeout: Some(timeout.duration()),
                ..Options::default()
            },
        )
    }

    pub(crate) fn request(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
        options: Options<'_>,
    ) -> Result<Body<'_>, Error> {
        let mut response = self.open(method, path, body, options)?;
        let trace = trace(&response);
        self.buffer.clear();
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut self.buffer)
            .map_err(|_| Error {
                kind: ErrorKind::Unreachable,
                trace: trace.clone(),
            })?;
        if self.buffer.len() as u64 > MAX_RESPONSE {
            return Err(Error {
                kind: ErrorKind::InvalidResponse,
                trace,
            });
        }
        Ok(Body {
            bytes: &self.buffer,
            trace,
        })
    }

    pub(crate) fn with_request_key<T>(&mut self, key: &str, write: impl FnOnce(&mut Self) -> T) -> T {
        self.next_request_key = Some(key.into());
        let result = write(self);
        self.next_request_key = None;
        result
    }

    pub fn within<T>(&mut self, deadline: Instant, request: impl FnOnce(&mut Self) -> T) -> T {
        let previous = self.deadline.replace(deadline);
        let result = request(self);
        self.deadline = previous;
        result
    }

    pub(crate) fn open(
        &mut self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
        options: Options<'_>,
    ) -> Result<Response<ureq::Body>, Error> {
        let url = route(self.gateway.origin(), path, options.node)?;
        let anonymous = matches!(path, "/api/claim" | "/api/login")
            || method == Method::GET && path == "/api/logout-all";
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        if !anonymous {
            if let Some(token) = self.token.as_ref() {
                builder = builder.header("Authorization", token.authorization());
            }
        }
        let next_key = self.next_request_key.take();
        if let Some(key) = options.idempotency_key.or(next_key.as_deref()) {
            builder = builder.header("Idempotency-Key", key);
        }
        if options.stream {
            builder = builder.header("Accept", "text/event-stream");
        }
        if path == "/api/claim" {
            builder = builder.header("Origin", self.gateway.origin());
        }
        if body.is_some() {
            builder = builder.header("Content-Type", options.mime.unwrap_or("application/json"));
        }
        let request = builder
            .body(body.unwrap_or_default())
            .map_err(|_| ErrorKind::InvalidResponse)?;
        let config = self
            .agent
            .configure_request(request)
            .timeout_recv_response(options.timeout)
            .timeout_recv_body(if options.stream {
                None
            } else {
                options.timeout
            });
        let request = if let Some(deadline) = self.deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ErrorKind::Unreachable.into());
            }
            config.timeout_global(Some(remaining)).build()
        } else {
            config.build()
        };
        if !anonymous && self.token.as_ref().is_some_and(|token| token.retired()) {
            return Err(ErrorKind::SignedOut.into());
        }
        self.used_connection = true;
        let response = self
            .agent
            .run(request)
            .map_err(|_| ErrorKind::Unreachable)?;
        let status = response.status();
        let trace = trace(&response);
        if status == StatusCode::UNAUTHORIZED && !anonymous {
            self.invalidate_token().map_err(|kind| Error {
                kind,
                trace: trace.clone(),
            })?;
            return Err(Error {
                kind: ErrorKind::SignedOut,
                trace,
            });
        }
        if !status.is_success()
            && !(options.allow_conflict && status == StatusCode::CONFLICT)
            && !(options.keep_refusal && matches!(status.as_u16(), 400 | 409 | 502))
        {
            let kind = if status == StatusCode::NOT_FOUND {
                ErrorKind::NeedsUpdate
            } else {
                ErrorKind::Status(status.as_u16())
            };
            return Err(Error { kind, trace });
        }
        Ok(response)
    }
}

fn route(origin: &str, path: &str, node: Option<&str>) -> Result<String, ErrorKind> {
    if !path.starts_with("/api/")
        || path.contains(['#', '\\'])
        || path.split_once('?').is_some_and(|(_, query)| {
            query.split('&').any(|pair| {
                let key = pair.split('=').next().unwrap_or_default();
                // No encoded keys can alias the peer-routing parameter.
                key == "node" || key.contains('%')
            })
        })
    {
        return Err(ErrorKind::InvalidResponse);
    }
    let mut url = format!("{origin}{path}");
    if let Some(node) = node.filter(|node| !matches!(*node, "" | "local")) {
        if !node
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
        {
            return Err(ErrorKind::InvalidResponse);
        }
        url.push(if path.contains('?') { '&' } else { '?' });
        url.push_str("node=");
        url.push_str(node);
    }
    Ok(url)
}

pub(crate) fn trace(response: &Response<ureq::Body>) -> Option<Box<str>> {
    let value = response.headers().get("X-Agentpack-Trace")?.to_str().ok()?;
    (value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| value.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn closing_idle_connections_releases_the_completed_reader() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(&format!("http://{}", server.local_addr().unwrap()), "", "test").unwrap();
        let mut client = Client::new(gateway, TokenStorage {
            save: |_, _| Ok(()), load: |_| Ok(None),
        }).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&wire);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            wire.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
            assert_eq!(wire.read(&mut [0]).unwrap(), 0);
        });
        assert_eq!(client.read("/api/status", None, Timeout::Default).unwrap().bytes, b"{}");
        client.close_idle_connections();
        // Keep the client alive while the server checks that the socket closed.
        worker.join().unwrap();
        drop(client);
    }

    #[test]
    fn oversized_response_scratch_is_released() {
        let gateway = Gateway::new("http://127.0.0.1:1", "", "fixture").unwrap();
        let mut client = Client::new(
            gateway,
            TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(None),
            },
        )
        .unwrap();
        client.buffer = vec![0; 256 * 1024];
        client.close_idle_connections();
        assert_eq!(client.buffer.capacity(), 256 * 1024);
        client.buffer = vec![0; 512 * 1024];
        client.close_idle_connections();
        assert_eq!(client.buffer.capacity(), 0);
    }

    #[test]
    fn client_readers_report_needs_update_and_preserve_trace() {
        const TRACE: &str = "0123456789abcdef0123456789abcdef";
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = Gateway::new(
            &format!("http://{}", server.local_addr().unwrap()),
            "",
            "fixture",
        )
        .unwrap();
        let thread = std::thread::spawn(move || {
            let (mut wire, _) = server.accept().unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = BufReader::new(&mut wire);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, "GET /api/projects?view=summary&node=peer-1 HTTP/1.1\r\n");
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(wire, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nX-Agentpack-Trace: {TRACE}\r\nConnection: close\r\n\r\n").unwrap();
        });
        let mut client = Client::new(
            gateway,
            TokenStorage {
                save: |_, _| Ok(()),
                load: |_| Ok(Some(format!("app-{}", "a".repeat(64)))),
            },
        )
        .unwrap();
        let error = client.projects(Some("peer-1")).err().unwrap();
        assert_eq!(
            error,
            Error {
                kind: ErrorKind::NeedsUpdate,
                trace: Some(TRACE.into())
            }
        );
        thread.join().unwrap();
        assert_eq!(
            route("http://localhost", "/api/sessions?node=peer", None),
            Err(ErrorKind::InvalidResponse)
        );
        assert_eq!(
            route("http://localhost", "/api/sessions", Some("peer&node=other")),
            Err(ErrorKind::InvalidResponse)
        );
        assert_eq!(
            route("http://localhost", "/api/sessions?history=1", Some("local")).unwrap(),
            "http://localhost/api/sessions?history=1"
        );
    }
}

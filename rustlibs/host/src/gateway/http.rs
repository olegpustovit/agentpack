use super::*;
use percent_encoding::{percent_decode_str, utf8_percent_encode, CONTROLS};
use routes::{Handler, PeerAccess, Policy, Route, Router};
use std::borrow::Cow;
use std::io::Write;
use std::time::{Duration, Instant};

// Capture the request's trace context in the callback. A worker can finish it
// after the receiver has begun handling another request.
pub(super) type Finish = Box<dyn FnOnce(u16, Duration, u64) + Send>;

pub(super) struct Observation {
    pub headers: Vec<Header>,
    pub finish: Finish,
}

pub(super) trait Diagnostics {
    fn start(
        &self,
        request: &tiny_http::Request,
        method: &str,
        pattern: &'static str,
    ) -> Observation;
}

pub(super) struct Trace {
    started: Instant,
    status: u16,
    observation: Option<Observation>,
    pub response_bytes: u64,
    close_stream: bool,
}

impl Drop for Trace {
    fn drop(&mut self) {
        if let Some(observation) = self.observation.take() {
            (observation.finish)(self.status, self.started.elapsed(), self.response_bytes);
        }
    }
}

struct Body<'a, R> {
    reader: R,
    bytes: &'a mut u64,
}

impl<R: Read> Read for Body<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        *self.bytes += n as u64;
        Ok(n)
    }
}

impl Trace {
    pub(super) fn prepare<'a, R: Read + 'a>(
        &'a mut self,
        reply: Response<R>,
    ) -> Response<impl Read + 'a> {
        let status = reply.status_code();
        self.status = status.0;
        let len = reply.data_length();
        let threshold = reply.chunked_threshold();
        let mut headers = reply.headers().to_vec();
        if let Some(obs) = self.observation.as_mut() {
            // A proxied response may already carry the downstream observer's headers.
            headers.retain(|h| !obs.headers.iter().any(|own| own.field == h.field));
            headers.append(&mut obs.headers);
        }
        let body = Body {
            reader: reply.into_reader(),
            bytes: &mut self.response_bytes,
        };
        let response =
            Response::new(status, headers, body, len, None).with_chunked_threshold(threshold);
        if self.close_stream {
            response.with_connection_close()
        } else {
            response
        }
    }
}

pub(super) struct Request {
    raw: tiny_http::Request,
    trace: Trace,
    pub secure: bool,
    pub client: Option<std::net::IpAddr>,
}

impl Request {
    pub(super) fn start(
        raw: tiny_http::Request,
        pattern: &'static str,
        diagnostics: Option<&dyn Diagnostics>,
    ) -> Self {
        let trace = Trace {
            started: Instant::now(),
            // tiny_http sends 500 when a handler drops an unanswered request.
            status: 500,
            response_bytes: 0,
            close_stream: false,
            observation: diagnostics.map(|d| d.start(&raw, raw.method().as_str(), pattern)),
        };
        Self {
            raw,
            trace,
            secure: false,
            client: None,
        }
    }

    pub(super) fn respond<R: Read>(mut self, reply: Response<R>) -> std::io::Result<()> {
        self.raw.respond(self.trace.prepare(reply))
    }

    pub(super) fn into_upgrade(self) -> (Trace, tiny_http::Request) {
        (self.trace, self.raw)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn into_stream(self) -> (Trace, Box<dyn Write + Send>) {
        (self.trace, self.raw.into_writer())
    }
}

// The stream owns its read half until the response ends. Peek observes peer EOF without
// consuming bytes that belong to a subsequent HTTP request.
pub(super) struct Disconnect(std::net::TcpStream);

impl Drop for Disconnect {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

pub(super) fn watch_disconnect(
    request: &mut Request,
    logs: &crate::state::obs::runtime::Runtime,
    close: impl FnOnce() + Send + 'static,
) -> Option<Disconnect> {
    let watch = || -> std::io::Result<_> {
        let socket = match request.upgrade_socket() {
            Ok(socket) => socket,
            Err(err) if err.kind() == std::io::ErrorKind::NotConnected => return Ok(None),
            Err(err) => return Err(err),
        };
        let peer = socket.try_clone()?;
        std::thread::Builder::new()
            .name("stream-disconnect".into())
            .spawn(move || {
                loop {
                    match peer.peek(&mut [0u8]) {
                        Ok(0) => break,
                        Ok(_) => return,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                close();
            })?;
        Ok(Some(Disconnect(socket)))
    };
    match watch() {
        Ok(watch) => {
            request.trace.close_stream = watch.is_some();
            watch
        }
        Err(err) => {
            let mut event = crate::state::obs::Event::new(
                &logs.node,
                "gateway",
                "background",
                "gateway.stream_disconnect",
                "",
            );
            event.fail(&err.to_string());
            logs.record(event);
            None
        }
    }
}

impl std::ops::Deref for Request {
    type Target = tiny_http::Request;
    fn deref(&self) -> &Self::Target {
        &self.raw
    }
}

impl std::ops::DerefMut for Request {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.raw
    }
}

// Only the private entry point of a verified mesh or MCP dispatcher may supply
// those callers. A loopback HTTP header can never assert either identity.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Caller {
    Browser,
    Cli,
    Peer { forwarded: bool, account: bool },
    Mcp,
    ChatBearer,
}

impl Caller {
    fn loopback(request: &Request, lifecycle: Option<&lifecycle::Lifecycle>) -> Self {
        if unique_header(request, "Authorization")
            .ok()
            .flatten()
            .is_some_and(|s| s.starts_with("Bearer session-"))
        {
            return Self::ChatBearer;
        }
        if !request.secure
            && !lifecycle::forwarded(request)
            && unique_header(request, "Origin").is_ok_and(|origin| origin.is_none_or(str::is_empty))
            && lifecycle.is_some_and(|gateway| gateway.trusted_bearer(request))
        {
            return Self::Cli;
        }
        Self::Browser
    }

    pub(super) fn access(self, row: &Route, method: &Method, node: bool) -> Result<(), Failure> {
        if let Self::Peer { account, .. } = self {
            if !row.accepts_peer(method) {
                return Err((403, "peer access denied"));
            }
            if row.peer == PeerAccess::Write && !account {
                return Err((403, "forwarded account required"));
            }
        }
        if row.mesh_only && (node || !matches!(self, Self::Peer { .. })) {
            return Err((403, "mesh access only"));
        }
        match row.policy {
            Policy::Cli if self != Self::Cli => Err((403, "local access only")),
            Policy::Machine
                if self != Self::Cli
                    && (node
                        || !matches!(
                            self,
                            Self::Peer {
                                forwarded: false,
                                ..
                            }
                        )) =>
            {
                Err((403, "machine access only"))
            }
            _ => Ok(()),
        }
    }
}

pub(super) struct Call<'a> {
    pub route: &'static Route,
    pub params: matchit::Params<'a, 'a>,
    pub query: Vec<(String, String)>,
    pub caller: Caller,
    pub peer: Option<mesh::Identity>,
    pub hash: Option<[u8; 33]>,
    // The verified account of an in-process MCP tool call.
    pub actor: Option<mcp::Actor>,
}

type ReadJob = Box<dyn FnOnce(Result<&mut Handle, Failure>) + Send>;

pub(super) struct StateReaders(std::sync::mpsc::SyncSender<ReadJob>);

impl StateReaders {
    pub(super) fn start(
        open: impl Fn() -> Result<Handle, String> + Clone + Send + 'static,
    ) -> std::io::Result<Self> {
        let (send, receive) = std::sync::mpsc::sync_channel::<ReadJob>(16);
        let receive = Arc::new(std::sync::Mutex::new(receive));
        for _ in 0..3 {
            let receive = receive.clone();
            let open = open.clone();
            std::thread::Builder::new().name("gateway.read".into()).spawn(move || {
                let mut db = None;
                loop {
                    let job = receive.lock().unwrap().recv();
                    let Ok(job) = job else { break };
                    if db.is_none() {
                        db = open().ok();
                    }
                    job(db.as_mut().ok_or((500, "read state database")));
                }
            })?;
        }
        Ok(Self(send))
    }
}

impl Call<'_> {
    pub(super) fn arg(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.as_str())
    }

    pub(super) fn param(&self, name: &str) -> Result<String, Failure> {
        let raw = self.params.get(name).ok_or((404, "not found"))?;
        percent_encoding::percent_decode_str(raw)
            .decode_utf8()
            .map(|s| s.into_owned())
            .map_err(|_| (400, "bad request"))
    }

    pub(super) fn finish(&self, request: Request, result: Result<Reply, Failure>) {
        self.responder()(request, result);
    }

    pub(super) fn background(
        &self,
        g: &Gateway,
        request: Request,
        work: impl FnOnce(&std::path::Path, &std::sync::Mutex<crate::state::obs::Event>) -> Result<Reply, Failure>
            + Send
            + 'static,
    ) {
        let Some(slot) = worker_conversation::DispatchSlot::take(&g.background, 32) else {
            return self.finish(request, Err((503, "gateway busy")));
        };
        let home = g.archive.home.to_owned();
        let event = Arc::clone(&g.logs.hook.current.borrow());
        let respond = self.responder();
        if std::thread::Builder::new()
            .name("gateway.request".into())
            .spawn(move || {
                let _slot = slot;
                let reply = work(&home, &event);
                respond(request, reply);
            })
            .is_err()
        {
            g.logs.hook.fail_msg("start gateway request worker failed");
        }
    }

    pub(super) fn read_state(
        &self,
        g: &Gateway,
        request: Request,
        work: impl FnOnce(&mut Handle, &std::path::Path, &Call) -> Result<Reply, Failure>
            + Send + 'static,
    ) {
        self.read_state_then(g, request, work, self.responder());
    }

    pub(super) fn read_state_then<T>(
        &self,
        g: &Gateway,
        request: Request,
        work: impl FnOnce(&mut Handle, &std::path::Path, &Call) -> Result<T, Failure> + Send + 'static,
        respond: impl FnOnce(Request, Result<T, Failure>) + Send + 'static,
    ) {
        let route = self.route;
        let query = self.query.clone();
        let (caller, peer, hash, actor) = (self.caller, self.peer.clone(), self.hash, self.actor.clone());
        let home = g.archive.home.to_owned();
        let job = Box::new(move |db: Result<&mut Handle, Failure>| {
            let result = db.and_then(|db| {
                let path = route_path(request.url()).map_err(|_| (400, "bad request"))?;
                let (_, params) = routes::ROUTER.lookup(request.method().as_str(), &path)
                    .ok_or((400, "bad request"))?;
                work(db, &home, &Call { route, params, query, caller, peer, hash, actor })
            });
            respond(request, result);
        });
        if let Err(failure) = g.readers.0.try_send(job) {
            let job = match failure {
                std::sync::mpsc::TrySendError::Full(job) | std::sync::mpsc::TrySendError::Disconnected(job) => job,
            };
            job(Err((503, "gateway busy")));
        }
    }

    pub(super) fn responder(&self) -> impl FnOnce(Request, Result<Reply, Failure>) + use<> {
        let etag = self.route.etag() && self.arg("stream") != Some("1");
        move |request, result| {
            let mut reply = result.unwrap_or_else(|(status, msg)| error(status, msg));
            if etag
                && matches!(request.method(), Method::Get | Method::Head)
                && !header(&request, "Accept").contains("text/event-stream")
                && reply.data_length().is_some_and(|n| n <= 8 << 20)
            {
                reply = conditional(&request, reply);
            }
            respond(request, reply);
        }
    }
}

fn header<'a>(request: &'a Request, name: &'static str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map_or("", |h| h.value.as_str())
}

pub(super) fn conditional(request: &Request, reply: Reply) -> Reply {
    let status = reply.status_code();
    let mut headers = reply.headers().to_vec();
    let mut body = reply.into_reader().into_inner();
    if status.0 == 200 {
        let tag = match headers.iter().find(|h| h.field.equiv("ETag")) {
            Some(h) => h.value.as_str(),
            None => {
                let hash = Sha256::digest(&body);
                let tag = format!(
                    "\"{:016x}\"",
                    u64::from_be_bytes(hash[..8].try_into().unwrap())
                );
                headers.push(Header::from_bytes("ETag", tag).unwrap());
                headers.last().unwrap().value.as_str()
            }
        };
        let matched = header(request, "If-None-Match")
            .split(',')
            .map(str::trim)
            .any(|s| s.strip_prefix("W/").unwrap_or(s) == tag);
        headers.retain(|h| !h.field.equiv("Cache-Control"));
        headers.push(Header::from_bytes("Cache-Control", "no-cache, private").unwrap());
        if matched {
            headers
                .retain(|h| !h.field.equiv("Content-Type") && !h.field.equiv("Content-Encoding"));
            return Response::new(
                StatusCode(304),
                headers,
                Cursor::new(Vec::new()),
                Some(0),
                None,
            );
        }
    }
    headers.push(Header::from_bytes("Vary", "Accept-Encoding").unwrap());
    if body.len() >= 1024
        && header(request, "Accept-Encoding").contains("gzip")
        && !headers.iter().any(|h| h.field.equiv("Content-Encoding"))
    {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        match gzip.write_all(&body).and_then(|_| gzip.finish()) {
            Ok(encoded) => {
                body = encoded;
                headers.push(Header::from_bytes("Content-Encoding", "gzip").unwrap());
            }
            Err(_) => return error(UNAVAILABLE.0, UNAVAILABLE.1),
        }
    }
    let len = body.len();
    Response::new(status, headers, Cursor::new(body), Some(len), None)
}

// Decode literal segments too, preserving escaped slashes as part of one parameter.
pub(super) fn route_path(target: &str) -> Result<Cow<'_, str>, Failure> {
    let path = target.split('?').next().unwrap_or_default();
    if !path.contains('%') {
        return Ok(Cow::Borrowed(path));
    }
    let mut result = String::new();
    for (index, part) in path.split('/').enumerate() {
        if index != 0 {
            result.push('/');
        }
        let part = percent_decode_str(part)
            .decode_utf8()
            .map_err(|_| (400, "bad request"))?;
        const ESCAPE: &percent_encoding::AsciiSet = &CONTROLS.add(b'/').add(b'%');
        result.extend(utf8_percent_encode(&part, ESCAPE));
    }
    Ok(Cow::Owned(result))
}

fn mcp(path: &str) -> bool {
    path == "/mcp" || path.starts_with("/oauth/") || path.starts_with("/.well-known/oauth-")
}

pub(super) fn respond(request: Request, reply: Reply) {
    let api = route_path(request.url()).is_ok_and(|path| path.starts_with("/api/") || mcp(&path));
    if let Err(err) = request.respond(secure_headers(reply, api)) {
        eprintln!("ap-host: send gateway response: {err}");
    }
}

impl Gateway<'_> {
    pub(super) fn dispatch(
        &mut self,
        router: &Router,
        raw: tiny_http::Request,
        listener: Option<(&mesh::Peer, SocketAddr, Result<mesh::Peer, Failure>)>,
    ) {
        let path = route_path(raw.url()).map(Cow::into_owned);
        let matched = path
            .as_deref()
            .ok()
            .and_then(|path| router.lookup(raw.method().as_str(), path));
        let pattern = if listener.is_some() && path.as_deref() == Ok("/peer") {
            "GET /peer"
        } else {
            matched.as_ref().map_or("", |(row, _)| row.pattern)
        };
        let _step = diagnostics::Step::new(&self.logs.hook, pattern);
        let mut request = Request::start(raw, pattern, self.diagnostics.as_deref());
        let (Ok(path), Some((route, params))) = (&path, matched) else {
            return respond(request, error(400, "bad request"));
        };
        let peer = if let Some((me, address, peer)) = listener {
            match mesh::admit(self, &request, route, path, me, address, peer) {
                Ok(_) if path == "/peer" => {
                    let reply = mesh::hello(self.db, me, request.method())
                        .unwrap_or_else(|(s, m)| error(s, m));
                    return respond(request, reply);
                }
                Ok(actor) => Some(actor),
                Err((s, m)) => return respond(request, error(s, m)),
            }
        } else {
            if let Some(reply) = self
                .mesh
                .public
                .resolve(&mut request, self.host, path, self.db)
            {
                return respond(request, reply);
            }
            None
        };
        let caller = if let Some(actor) = &peer {
            Caller::Peer {
                account: !actor.email.is_empty(),
                forwarded: actor.browser || !actor.agent.is_empty(),
            }
        } else {
            Caller::loopback(&request, self.lifecycle)
        };
        if caller == Caller::ChatBearer && path == "/mcp" {
            return mcp::serve_chat(self, request);
        }
        if caller == Caller::ChatBearer {
            // Chat credentials never enter the cookie or CLI path, even on non-MCP URLs.
            let reply =
                json_response("{\"error\":\"invalid_token\"}\n".into()).with_status_code(401);
            let _ = request.respond(private_headers(reply, true));
            return;
        }
        let call = match self.authorize(route, params, &request, path, caller, peer) {
            Ok(call) => call,
            Err((status, msg)) => {
                if caller == Caller::Browser && browser_auth::is_app(&request) {
                    self.logs.hook.fail_msg(msg);
                }
                return respond(request, error(status, msg));
            }
        };
        self.run(request, &call, path);
    }

    // run serves an authorized call: its owner on the mesh, or the route's handler. In-process
    // MCP tool calls enter here too.
    pub(super) fn run(&mut self, mut request: Request, call: &Call, path: &str) {
        match mesh::route(self, call, &request, path) {
            Err((s, m)) => return respond(request, error(s, m)),
            Ok(Some(id)) => return mesh::forward(self, request, call, &id),
            Ok(None) => (),
        }
        match call.route.handler {
            Handler::Serve(handler) => {
                let result = handler(self, &mut request, call);
                call.finish(request, result);
            }
            Handler::Stream(handler) => handler(self, request, call),
            Handler::ReadState(handler) => call.read_state(self, request, handler),
        }
    }

    pub(super) fn authorize<'a>(
        &mut self,
        route: &'static Route,
        params: matchit::Params<'a, 'a>,
        request: &Request,
        path: &'a str,
        caller: Caller,
        peer: Option<mesh::Identity>,
    ) -> Result<Call<'a>, Failure> {
        let read = matches!(request.method(), Method::Get | Method::Head);
        let api = path.starts_with("/api/");
        // The MCP and OAuth handlers check Origin themselves, as Go serves them before the mux.
        let app = caller == Caller::Browser && browser_auth::is_app(request);
        if app {
            if !api || !read && route.policy == Policy::Public {
                return Err(LOGIN);
            }
        } else if caller == Caller::Browser && mcp(path) {
            if !browser_auth::claimed(self.db)? {
                return Err((403, "unclaimed"));
            }
        } else if caller == Caller::Browser {
            let open = read && (path == "/api/status" || !api && !mcp(path))
                || *request.method() == Method::Post && path == "/api/claim";
            if !open && !browser_auth::claimed(self.db)? {
                return Err((403, "unclaimed"));
            }
            match unique_header(request, "Origin") {
                Ok(None | Some("")) if !read && path != "/api/login" => {
                    return Err((403, "origin required"))
                }
                Ok(None | Some("")) => (),
                Ok(Some(origin))
                    if origin
                        == (if request.secure {
                            self.mesh.public.origin.as_str()
                        } else {
                            self.origin
                        }) =>
                {
                    ()
                }
                _ => return Err((403, "cross-origin access refused")),
            }
        }
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let query = query
            .split('&')
            .filter(|pair| {
                !pair.contains(';')
                    && pair.split('%').skip(1).all(|escape| {
                        escape
                            .as_bytes()
                            .get(..2)
                            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
                    })
            })
            .flat_map(|pair| url::form_urlencoded::parse(pair.as_bytes()).into_owned())
            .collect();
        let mut call = Call {
            route,
            params,
            query,
            caller,
            hash: None,
            peer,
            actor: None,
        };
        let owner = if caller == Caller::Browser {
            if app || route.policy != Policy::Public {
                let hash = browser_auth::session_hash(request)?;
                call.hash = Some(hash);
                browser_auth::browser_session(self.db, &hash)?
                    .ok_or(LOGIN)?
                    .owner
            } else {
                false
            }
        } else if let Some(actor) = &call.peer {
            actor.account(self.db)?.owner
        } else if caller == Caller::Cli {
            lifecycle::local_account(self.db)?.is_none_or(|account| account.owner)
        } else {
            // Peer and MCP transports must supply their own verified actor.
            return Err(LOGIN);
        };
        let node = call.arg("node");
        caller.access(route, request.method(), node.is_some())?;
        if route.policy == Policy::Owner && !owner {
            return Err(OWNER);
        }
        Ok(call)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_follows_the_response() {
        struct Log(std::sync::mpsc::Sender<(u16, u64)>);
        impl Diagnostics for Log {
            fn start(
                &self,
                _: &tiny_http::Request,
                method: &str,
                pattern: &'static str,
            ) -> Observation {
                assert_eq!((method, pattern), ("GET", "GET /api/sessions/{id}"));
                let sender = self.0.clone();
                Observation {
                    headers: vec![Header::from_bytes("X-Request-ID", "local").unwrap()],
                    finish: Box::new(move |status, _, bytes| sender.send((status, bytes)).unwrap()),
                }
            }
        }
        let (sender, received) = std::sync::mpsc::channel();
        let log = Log(sender);
        let start = || {
            Request::start(
                tiny_http::TestRequest::new().into(),
                "GET /api/sessions/{id}",
                Some(&log),
            )
        };
        let request = start();
        std::thread::spawn(move || request.respond(Response::from_string("abc")))
            .join()
            .unwrap()
            .unwrap();
        start()
            .respond(Response::from_string("hidden").with_status_code(304))
            .unwrap();
        let mut request = start();
        let reply = request.trace.prepare(
            Response::empty(204).with_header(Header::from_bytes("X-Request-ID", "remote").unwrap()),
        );
        assert_eq!(reply.headers().len(), 1);
        assert_eq!(reply.headers()[0].value.as_str(), "local");
        request.raw.respond(reply).unwrap();
        drop(request.trace);
        drop(start());
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [(200, 3), (304, 0), (204, 0), (500, 0)]
        );
    }
}

#[cfg(test)]
fn test_state_readers() -> Option<(tempfile::TempDir, StateReaders)> {
    use std::path::Path;

    let lib = std::env::var_os("AGENTPACK_RUST_DB")?;
    let library = libraries::open_test_lib(Path::new(&lib), "libap_db").unwrap();
    let home = tempfile::tempdir().unwrap();
    let _db = state::bootstrap::open(home.path(), &library).unwrap();
    let path = home.path().join("state.db");
    let readers = StateReaders::start(move || {
        let library = libraries::open_test_lib(Path::new(&lib), "libap_db")?;
        state::open_plain_read_only(&library, &path)
    }).unwrap();
    Some((home, readers))
}

#[cfg(test)]
#[test]
fn a_delayed_state_read_leaves_another_reader_available() {
    use std::sync::mpsc;

    let Some((_home, readers)) = test_state_readers() else { return };
    let (started, waiting) = mpsc::channel();
    let (release, gated) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let timeout = Duration::from_secs(1);
    readers.0.try_send(Box::new(move |db| {
        let db = db.unwrap();
        started.send(()).unwrap();
        if gated.recv().is_err() { return; }
        done.send(integer_query(db, b"SELECT count(*) FROM sessions", &[]).unwrap()).unwrap();
    })).ok().unwrap();
    waiting.recv_timeout(timeout).unwrap();
    let (reply, other) = mpsc::channel();
    readers.0.try_send(Box::new(move |db| {
        reply.send(integer_query(db.unwrap(), b"SELECT count(*) FROM crew_threads", &[]).unwrap()).unwrap();
    })).ok().unwrap();
    let result = other.recv_timeout(timeout);
    release.send(()).unwrap();
    assert_eq!(finished.recv_timeout(timeout).unwrap(), Some(0));
    assert_eq!(result.unwrap(), Some(0));
}

#[cfg(test)]
#[test]
fn terminal_probes_leave_state_readers_available() {
    use std::sync::{atomic::AtomicUsize, mpsc, Mutex};

    let Some((_home, readers)) = test_state_readers() else { return };
    let active = Arc::new(AtomicUsize::new(0));
    let (release, gate) = mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(gate));
    let (started, starts) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let timeout = Duration::from_secs(1);
    let list = || {
        let (active, gate, started, done) = (active.clone(), gate.clone(), started.clone(), done.clone());
        readers.0.try_send(Box::new(move |db| {
            db.unwrap();
            saved_sessions::probe_list(&active, &Mutex::default(), move |probe| {
                if probe {
                    let _ = started.send(());
                    let _ = gate.lock().unwrap().recv();
                }
                let _ = done.send(probe);
            });
        })).ok().unwrap();
    };
    for _ in 0..3 {
        list();
    }
    for _ in 0..3 {
        starts.recv_timeout(timeout).unwrap();
    }
    let (reply, other) = mpsc::channel();
    readers.0.try_send(Box::new(move |db| {
        let _ = reply.send(integer_query(db.unwrap(), b"SELECT count(*) FROM crew_threads", &[]).unwrap());
    })).ok().unwrap();
    assert_eq!(other.recv_timeout(timeout).expect("state read while all three terminal probes are gated"), Some(0));

    list();
    starts.recv_timeout(timeout).unwrap();
    list();
    assert!(!finished.recv_timeout(timeout).expect("unprobed reply while all four terminal slots are busy"));
    drop(release);
    for _ in 0..4 {
        assert!(finished.recv_timeout(timeout).unwrap());
    }
}

use super::*;
use routes::{Route, Timeout};

pub(super) fn allowed(route: &Route, method: &Method, path: &str) -> bool {
    if !route.accepts_peer(method) || !path.starts_with("/api/") {
        return false;
    }
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8();
    let Ok(decoded) = decoded else { return false };
    if decoded
        .split('/')
        .skip(1)
        .any(|s| matches!(s, "" | "." | "..") || s.contains(['\\', '\0']))
        || decoded.matches('/').count() != path.matches('/').count()
    {
        return false;
    }
    let last = path.rsplit('/').next().unwrap_or_default();
    match route.pattern {
        "GET /api/logs/trace/{trace}" => {
            last.len() == 32
                && last.bytes().all(|c| c.is_ascii_hexdigit())
                && last.trim_matches('0') != ""
        }
        "GET /api/sessions/{id}/blobs/{sha}"
        | "GET /api/sessions/{id}/blobs/{sha}/held"
        | "GET /api/sessions/{id}/outputs/{sha}" => {
            let hash = path
                .trim_end_matches("/held")
                .rsplit('/')
                .next()
                .unwrap_or_default();
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }
        _ => true,
    }
}

pub(in crate::gateway) fn route(
    g: &mut Gateway,
    call: &Call,
    request: &Request,
    path: &str,
) -> Result<Option<String>, Failure> {
    if !path.starts_with("/api/") {
        return Ok(None);
    }
    if path.starts_with("/api/crew/") {
        // Writes to a thread another gateway owns run on that gateway, as Go's ForwardCrew.
        return Ok(crate::gateway::crew_threads::owner(g, call, request)
            .filter(|_| allowed(call.route, request.method(), path)));
    }
    let explicit = call.arg("node").filter(|s| !s.is_empty());
    let detail = call.route.pattern == "GET /api/sessions/{id}";
    let mut target = explicit.map(str::to_owned);
    if call.route.session || detail {
        let id = call.param("id")?;
        if let Some(row) = saved_sessions::lookup(g.db, &id, true, "")? {
            if !row.readable(&account(g.db, call)?) {
                return Err((404, "session not found"));
            }
            if row.archived_at.is_some() && !matches!(request.method(), Method::Get | Method::Head)
            {
                return Err((409, "archived"));
            }
            if explicit.is_some_and(|id| id != row.node_id) {
                return Err((400, "session belongs to another node"));
            }
            let stream = call.arg("stream") == Some("1")
                || request.headers().iter().any(|h| {
                    h.field.equiv("Accept") && h.value.as_str().contains("text/event-stream")
                });
            if detail
                || call.route.pattern == "PATCH /api/sessions/{id}"
                || path.contains("/blobs/")
                || path.contains("/outputs/")
                || (path.ends_with("/conversation") && (!stream || row.archived_at.is_some()))
                || row.node_id == node_id(g.db)?
            {
                return Ok(None);
            }
            target = Some(row.node_id);
        } else if detail && explicit == Some(node_id(g.db)?.as_str()) {
            return Ok(None);
        }
    }
    let Some(node) = target else { return Ok(None) };
    // A gateway is never its own peer: a client naming it by ID means this gateway.
    if call.peer.is_none() && node == node_id(g.db)? {
        return Ok(None);
    }
    if matches!(
        path,
        "/api/sessions" | "/api/recent" | "/api/limits" | "/api/agent-sessions"
    ) && *request.method() == Method::Get
        && ((path == "/api/sessions" && call.arg("history") == Some("1")) || enrolled(g.db, &node)?)
    {
        return Ok(None);
    }
    if call.peer.is_some() {
        return Err((503, "session owner is unavailable"));
    }
    if !allowed(call.route, request.method(), path) {
        return Err((400, "route unavailable on remote nodes"));
    }
    Ok(Some(node))
}

pub(in crate::gateway) fn target(g: &mut Gateway, id: &str) -> Result<SocketAddr, Failure> {
    let config = Sharing::read(g.db)?;
    if config.enabled {
        if let Some(status) = g.mesh.snapshot() {
            if let Some(address) = status.target(&config, id) {
                return Ok(address);
            }
        }
    }
    Err((
        if enrolled(g.db, id)? { 503 } else { 502 },
        "The machine is unavailable. Try again when it reconnects.",
    ))
}

// Go's crewForwardResponse: an owner that cannot answer is an offline thread, with no proxy detail.
fn thread_offline() -> Reply {
    add(
        json_response("{\"error\":\"thread_offline\"}\n".into()).with_status_code(503),
        "Cache-Control",
        "no-store",
    )
}

fn proxy_failure(e: &ureq::Error, read: bool) -> Failure {
    if matches!(e, ureq::Error::Io(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NetworkUnreachable | std::io::ErrorKind::HostUnreachable))
    {
        return (
            503,
            "The machine is offline or restarting. Try again when it reconnects.",
        );
    }
    (
        502,
        if read {
            "The machine stopped responding. Try again in a moment."
        } else {
            "The machine stopped responding. The request may have gone through."
        },
    )
}

pub(in crate::gateway) fn forward(g: &mut Gateway, mut request: Request, call: &Call, id: &str) {
    let crew = call.route.pattern.contains(" /api/crew/");
    let saved = call.route.pattern == "GET /api/sessions/{id}/conversation"
        && enrolled(g.db, id) == Ok(true);
    let terminal = call.route.pattern == "GET /api/sessions/{id}/terminal";
    let app_list = call.route.pattern == "GET /api/projects/apps"
        && request.method() == &Method::Get
        && enrolled(g.db, id) == Ok(true)
        && call.caller != Caller::Mcp;
    if terminal
        && call.caller == Caller::Browser
        && !browser_auth::is_app(&request)
        && unique_header(&request, "Origin")
            .ok()
            .flatten()
            .is_none_or(str::is_empty)
    {
        return call.finish(request, Err((403, "origin required")));
    }
    let mut prepare = || -> Result<_, Failure> {
        let actor = account(g.db, call)?;
        let slot = g.mesh.slot()?;
        let address = target(g, id)?;
        let path = request.url().split('?').next().unwrap_or_default();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(
                call.query
                    .iter()
                    .filter(|(k, _)| k != "node")
                    .map(|(k, v)| (k, v)),
            )
            .finish();
        let mut uri = format!("http://{address}{path}");
        if !query.is_empty() {
            uri.push('?');
            uri.push_str(&query)
        }
        let mut builder = ureq::http::Request::builder()
            .method(request.method().as_str())
            .uri(uri);
        let connection = unique_header(&request, "Connection")
            .map_err(|_| (400, "bad request"))?
            .unwrap_or_default();
        for h in request.headers() {
            let key = h.field.as_str().as_str().to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "cookie"
                    | "authorization"
                    | "traceparent"
                    | "host"
                    | "origin"
                    | "forwarded"
                    | "connection"
                    | "proxy-authorization"
                    | "proxy-connection"
                    | "upgrade"
                    | "keep-alive"
                    | "te"
                    | "trailer"
                    | "transfer-encoding"
                    | "expect"
                    | "accept-encoding"
                    | "content-length"
            ) || key.starts_with("x-forwarded-")
                || key.starts_with("x-agentpack-")
                || connection
                    .split(',')
                    .any(|k| k.trim().eq_ignore_ascii_case(&key))
            {
                continue;
            }
            builder = builder.header(key, h.value.as_str());
        }
        let event = g.logs.hook.current.borrow();
        let event = event.lock().unwrap();
        builder = builder.header(
            "traceparent",
            format!("00-{}-{}-01", event.trace_id, event.span_id),
        );
        builder = builder.header("Accept-Encoding", "identity");
        if let Some(size) = request.body_length() {
            builder = builder.header("Content-Length", size)
        }
        if !actor.email.is_empty() {
            builder = builder
                .header("X-Agentpack-User", actor.email)
                .header("X-Agentpack-Incarnation", actor.incarnation);
            if call.caller == Caller::Browser {
                builder = builder.header("X-Agentpack-Browser", "1")
            }
        }
        let parts = builder
            .body(())
            .map_err(|_| (400, "bad request"))?
            .into_parts()
            .0;
        Ok((slot, address, parts))
    };
    let (slot, address, parts) = match prepare() {
        Ok(v) => v,
        Err(e) => {
            if saved {
                return conversation_page(g, request, call);
            }
            if app_list {
                if let Some(reply) = projects::offline_apps(g, &request, call, id) {
                    return call.finish(request, Ok(reply));
                }
            }
            if crew && matches!(e.0, 502..=504) {
                return call.finish(request, Ok(thread_offline()));
            }
            return call.finish(request, Err(e));
        }
    };
    if terminal {
        use tungstenite::client::IntoClientRequest;
        let uri = format!("ws://{address}{}", parts.uri.path_and_query().unwrap());
        let Ok(mut handshake) = uri.into_client_request() else {
            return call.finish(request, Err((400, "bad request")));
        };
        for (name, value) in &parts.headers {
            if name.as_str().starts_with("x-agentpack-") || name == "traceparent" {
                handshake.headers_mut().insert(name.clone(), value.clone());
            }
        }
        let hash = call.hash;
        let sender = g.mesh.sender.clone();
        std::thread::spawn(move || {
            let _slot = slot;
            let Ok(socket) = worker::socket::dial(address, handshake) else {
                return http::respond(request, error(502, "session unavailable"));
            };
            if worker::socket::relay(request, socket, hash, None).is_err() {
                sender.failure("gateway.peer_listener", "relay terminal socket");
            }
        });
        return;
    }
    let sender = g.mesh.sender.clone();
    let caller = call.caller;
    let logs = g.logs.hook.logs();
    let stream = call.route.stream_socket;
    let read = request.method() == &Method::Get;
    let project_listing = matches!(
        call.route.pattern,
        "GET /api/projects" | "GET /api/folders/found"
    );
    let node = app_list.then(|| id.to_owned());
    let seconds = match call.route.timeout {
        Timeout::Probe => 60,
        Timeout::Slow => 300,
        _ if !read => 300,
        _ => 5,
    };
    std::thread::spawn(move || {
        let _slot = slot;
        let client = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_recv_response(Some(Duration::from_secs(seconds)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .new_agent();
        let disconnect = stream
            .then(|| {
                let cancel = client.clone();
                http::watch_disconnect(&mut request, &logs, move || cancel.shutdown())
            })
            .flatten();
        let result = if request.body_length() == Some(0)
            || (request.body_length().is_none()
                && !request
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("Transfer-Encoding")))
        {
            client.run(ureq::http::Request::from_parts(parts, ()))
        } else {
            client.run(ureq::http::Request::from_parts(
                parts,
                ureq::SendBody::from_reader(request.as_reader()),
            ))
        };
        if saved
            && result
                .as_ref()
                .map_or(true, |r| r.status().is_server_error())
        {
            // Recheck the viewer after the network wait before serving replicated history.
            sender.post(Box::new(move |g, router| {
                let _disconnect = disconnect;
                let path = http::route_path(request.url()).unwrap().into_owned();
                let (route, params) = router.lookup("GET", &path).unwrap();
                match g.authorize(route, params, &request, &path, caller, None) {
                    Ok(call) => conversation_page(g, request, &call),
                    Err((status, msg)) => http::respond(request, error(status, msg)),
                }
            }));
            return;
        }
        if let (Some(node), Err(failure)) = (node, &result) {
            let failure = proxy_failure(failure, read);
            // Revalidate the account before reading its replicated app copies.
            sender.post(Box::new(move |g, router| {
                let path = http::route_path(request.url()).unwrap().into_owned();
                let (route, params) = router.lookup("GET", &path).unwrap();
                match g.authorize(route, params, &request, &path, caller, None) {
                    Ok(call) => match projects::offline_apps(g, &request, &call, &node) {
                        Some(reply) => call.finish(request, Ok(reply)),
                        None => call.finish(request, Err(failure)),
                    },
                    Err((status, msg)) => http::respond(request, error(status, msg)),
                }
            }));
            return;
        }
        let response = match result {
            Ok(v) if crew && matches!(v.status().as_u16(), 502..=504) => {
                return http::respond(request, thread_offline())
            }
            Ok(v) => v,
            Err(_) if crew => return http::respond(request, thread_offline()),
            Err(ureq::Error::Timeout(ureq::Timeout::RecvResponse)) if project_listing => {
                return http::respond(
                    request,
                    error(504, "The machine took too long to list projects. Try again in a moment."),
                );
            }
            Err(e) => {
                let (status, message) = proxy_failure(&e, read);
                return http::respond(request, error(status, message));
            }
        };
        let (parts, body) = response.into_parts();
        let mut headers = secure_headers(Response::from_data(vec![]), false)
            .headers()
            .to_vec();
        for (key, value) in &parts.headers {
            if matches!(
                key.as_str(),
                "set-cookie"
                    | "x-agentpack-trace"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "upgrade"
                    | "keep-alive"
                    | "trailer"
                    | "content-security-policy"
                    | "referrer-policy"
                    | "x-content-type-options"
            ) {
                continue;
            }
            if let Ok(header) = Header::from_bytes(key.as_str(), value.as_bytes()) {
                headers.push(header)
            }
        }
        if !parts.headers.contains_key("cache-control") {
            headers.push(Header::from_bytes("Cache-Control", "no-store").unwrap())
        }
        let size = body.content_length().and_then(|n| usize::try_from(n).ok());
        if request
            .respond(Response::new(
                StatusCode(parts.status.as_u16()),
                headers,
                body.into_reader(),
                size,
                None,
            ))
            .is_err()
        {
            sender.failure("gateway.peer_listener", "send peer proxy response")
        }
    });
}

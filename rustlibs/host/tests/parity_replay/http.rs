use super::{
    db::*, fixture, fs, libraries, recording, Command, Deserialize, Duration, Observation, Path,
    Replay, Sha256, Stdio, Write,
};
use sha2::Digest;

#[derive(Deserialize)]
pub(super) struct HttpObservation {
    pub(super) method: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) request: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub(super) input: String,
    pub(super) status: u16,
    pub(super) headers: Vec<String>,
    pub(super) body: Option<Vec<String>>,
}

pub(super) struct Server {
    child: std::process::Child,
    drain: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(thread) = self.drain.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn serve(mut command: Command) -> (Server, std::net::SocketAddr) {
    use std::io::{BufRead, BufReader};
    let mut server = Server {
        child: command.stdout(Stdio::piped()).spawn().unwrap(),
        drain: None,
    };
    let stdout = server.child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    server.drain = Some(std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = send.send(result);
        // Drain output until the server is reaped.
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    }));
    let url = receive
        .recv_timeout(Duration::from_secs(1))
        .unwrap()
        .unwrap();
    let address: std::net::SocketAddr =
        url.trim().strip_prefix("http://").unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    (server, address)
}

pub(super) struct HttpReply {
    pub(super) status: u16,
    pub(super) headers: std::collections::BTreeMap<String, String>,
    pub(super) body: Vec<u8>,
}

impl HttpReply {
    pub(super) fn header(&self, name: &str) -> &str {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map_or("", String::as_str)
    }
}

impl HttpObservation {
    pub(super) fn request(&self, address: std::net::SocketAddr) -> HttpReply {
        use std::io::Read;
        let timeout = Duration::from_secs(1);
        let mut stream = std::net::TcpStream::connect_timeout(&address, timeout).unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
        write!(
            stream,
            "{} {} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n",
            self.method, self.path
        )
        .unwrap();
        for (name, value) in &self.request {
            let value = value.replace("$ORIGIN", &format!("http://{address}"));
            write!(stream, "{name}: {value}\r\n").unwrap();
        }
        if !self.input.is_empty() {
            write!(stream, "Content-Length: {}\r\n", self.input.len()).unwrap();
        }
        stream.write_all(b"\r\n").unwrap();
        stream.write_all(self.input.as_bytes()).unwrap();
        let mut wire = Vec::new();
        stream.read_to_end(&mut wire).unwrap();
        let mut raw = [httparse::EMPTY_HEADER; 32];
        let mut reply = httparse::Response::new(&mut raw);
        let header_end = reply.parse(&wire).unwrap().unwrap();
        let unframed = &wire[header_end..];
        let mut bytes = Vec::new();
        if !unframed.is_empty()
            && header_value(reply.headers, "Transfer-Encoding").eq_ignore_ascii_case("chunked")
        {
            chunked_transfer::Decoder::new(unframed)
                .read_to_end(&mut bytes)
                .unwrap();
        } else {
            bytes.extend_from_slice(unframed);
        }
        let mut headers = std::collections::BTreeMap::new();
        for field in reply.headers.iter() {
            headers
                .entry(field.name.to_ascii_lowercase())
                .or_insert_with(|| std::str::from_utf8(field.value).unwrap().to_owned());
        }
        HttpReply {
            status: reply.code.unwrap(),
            headers,
            body: bytes,
        }
    }

    fn check_static(&self, address: std::net::SocketAddr) {
        let reply = self.request(address);
        let label = format!("{} {} {:?}", self.method, self.path, self.request);
        assert_eq!(reply.status, self.status, "{label}");
        let fields = [
            "Accept-Ranges",
            "Content-Range",
            "Content-Encoding",
            "Cache-Control",
            "Vary",
            "ETag",
            "Last-Modified",
        ];
        let mut observed = fields.map(|name| reply.header(name).to_owned()).to_vec();
        let text = std::str::from_utf8(&reply.body).unwrap();
        let content_type = reply.header("Content-Type");
        let body =
            if let Some(boundary) = content_type.strip_prefix("multipart/byteranges; boundary=") {
                observed.push("multipart/byteranges".to_owned());
                // Fixed text fixtures have no boundary-like lines in part payloads.
                let delimiter = format!("--{boundary}");
                let closing = format!("{delimiter}--\r\n");
                let mut pieces = text.strip_suffix(&closing).unwrap().split(&delimiter);
                assert!(matches!(pieces.next(), Some("" | "\r\n")), "{label}");
                let mut parts = Vec::new();
                for piece in pieces {
                    let piece = piece
                        .strip_prefix("\r\n")
                        .unwrap()
                        .strip_suffix("\r\n")
                        .unwrap();
                    let mut raw = [httparse::EMPTY_HEADER; 8];
                    let (offset, headers) = httparse::parse_headers(piece.as_bytes(), &mut raw)
                        .unwrap()
                        .unwrap();
                    parts.push(header_value(headers, "Content-Range").to_owned());
                    parts.push(header_value(headers, "Content-Type").to_ascii_lowercase());
                    parts.push(piece[offset..].to_owned());
                }
                parts
            } else {
                observed.push(content_type.to_ascii_lowercase());
                vec![text.to_owned()]
            };
        assert_eq!(observed, self.headers, "{label}");
        assert_eq!(Some(body), self.body, "{label}");
    }
}

fn header_value<'a>(headers: &[httparse::Header<'a>], name: &str) -> &'a str {
    headers
        .iter()
        .find(|field| field.name.eq_ignore_ascii_case(name))
        .map_or("", |field| std::str::from_utf8(field.value).unwrap())
}

#[test]
fn recorded_static() {
    let name = "TestRustStaticGoParity";
    let replay = Replay::new();
    let build = replay.root().join("ui");
    fs::create_dir_all(build.join("assets")).unwrap();
    for (name, body) in [
        ("index.html", "<html>app</html>"),
        ("assets/asset.js", "console.log(1)"),
        ("assets/asset.js.gz", "gzip fixture"),
        ("assets/empty.js", ""),
    ] {
        fs::write(build.join(name), body).unwrap();
    }
    let mut command = replay.command();
    command
        .env("AGENTPACK_UI", build)
        .args(["serve-ui", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    for observation in recording::<HttpObservation>(name, "http.json") {
        observation.check_static(address);
    }
    drop(server);
    replay.check_budget(name);
}

#[test]
fn recorded_gateway_headers() {
    let name = "TestRustGatewayHeadersGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    drop(gateway_state(&replay, &library, "headers-node"));
    let mut command = replay.command();
    command.args(["serve-browser", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let fields = [
        "Content-Security-Policy",
        "X-Content-Type-Options",
        "Referrer-Policy",
        "Cache-Control",
        "Content-Type",
        "Vary",
        "ETag",
        "Allow",
    ];
    for observation in recording::<HttpObservation>(name, "http.json") {
        let reply = observation.request(address);
        let label = format!(
            "{} {} {:?}",
            observation.method, observation.path, observation.request
        );
        assert_eq!(reply.status, observation.status, "{label}");
        assert_eq!(
            fields.map(|name| reply.header(name)).as_slice(),
            observation.headers,
            "{label}"
        );
        if let Some(expected) = &observation.body {
            assert_eq!(
                vec![String::from_utf8(reply.body).unwrap()],
                *expected,
                "{label}"
            );
        }
    }
    drop(server);
    replay.check_budget(name);
}

fn gateway_state(replay: &Replay, library: &Path, node: &str) -> libraries::Handle {
    let mut writer = init_db(replay, library);
    sql(&mut writer, &format!("INSERT INTO local_node(id,node_id) VALUES(1,'{node}') ON CONFLICT(id) DO UPDATE SET node_id='{node}'; INSERT INTO mesh_settings(key,value) VALUES('main_node','{node}')"));
    for token in ["owner", "member"] {
        let hash: String = Sha256::digest(token)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        sql(&mut writer, &format!("INSERT INTO users(email,role,incarnation) VALUES('{token}@example.com','{token}','{token}-fixture'); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'{hash}','{token}@example.com',1,9000000000000)"));
    }
    writer
}

#[test]
fn recorded_gateway_accounts() {
    let name = "TestRustGatewayAccountsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = gateway_state(&replay, &library, "accounts-node");
    sql(&mut db, "INSERT INTO mesh_settings(key,value) VALUES ('account_epoch','8999999999999'); UPDATE auth_sessions SET session_epoch=9000000000000; INSERT INTO oauth_tokens(secret_hash) VALUES ('fixture'); INSERT INTO users(email,role,disabled) VALUES ('disabled@example.com','member',1)");
    let network = replay.home.join("network");
    fs::create_dir_all(&network).unwrap();
    for file in ["root-password", "setup-token"] {
        fs::write(network.join(file), "fixture").unwrap();
    }
    let state: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(fixture(name).join("state.json")).unwrap()).unwrap();
    for observation in recording::<Observation>(name, "commands.json") {
        if observation.state == "check-binding" {
            assert_eq!(
                db_value(
                    &mut db,
                    "SELECT json_quote(account_email) FROM local_node WHERE id=1"
                ),
                state[0]
            );
        }
        let mut command = replay.command();
        command.args(&observation.args);
        observation.check(name, command);
    }
    let reset = db_value(&mut db, "SELECT json_array((SELECT count(*) FROM users)+(SELECT count(*) FROM auth_sessions)+(SELECT count(*) FROM oauth_tokens), CAST((SELECT value FROM mesh_settings WHERE key='account_epoch') AS INTEGER), account_email||join_peer) FROM local_node WHERE id=1");
    assert_eq!(reset.as_array().unwrap().as_slice(), &state[1..]);
    for file in ["root-password", "setup-token"] {
        assert!(!network.join(file).exists(), "reset retained {file}");
    }
    replay.check_budget(name);
}

#[cfg(unix)]
fn replay_crew(name: &str) {
    #[derive(Deserialize)]
    struct CrewSeed {
        node: String,
        sql: Vec<String>,
        #[serde(default)]
        normalize: Vec<String>,
    }
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let seed: CrewSeed =
        serde_json::from_slice(&fs::read(fixture(name).join("crew.json")).unwrap()).unwrap();
    assert!(seed
        .node
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let mut writer = gateway_state(&replay, &library, &seed.node);
    for query in &seed.sql {
        sql(&mut writer, query);
    }
    drop(writer);
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let node: serde_json::Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    let random_id = regex::Regex::new(r"\b[A-Z2-7]{26}\b").unwrap();
    let clock = regex::Regex::new(
        r#""(at|created_at|retired_at|expires_at|last_slot|started_at|ended_at)":("[^"]*"|\d+)"#,
    )
    .unwrap();
    let run_status = regex::Regex::new(r#""status":"(queued|running|failed)""#).unwrap();
    let run_times = regex::Regex::new(r#","(started_at|ended_at)":"AT""#).unwrap();
    let mut ids = std::collections::BTreeMap::<String, String>::new();
    for mut observation in recording::<HttpObservation>(name, "http.json") {
        // Rewrite aliases as whole path segments so id-1 never replaces part of id-10.
        observation.path = observation
            .path
            .split('/')
            .map(|segment| {
                ids.iter()
                    .find(|(_, alias)| alias.as_str() == segment)
                    .map_or(segment, |(id, _)| id.as_str())
            })
            .collect::<Vec<_>>()
            .join("/");
        for header in observation.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", token);
        }
        let reply = observation.request(address);
        let label = format!("{} {}", observation.method, observation.path);
        assert_eq!(reply.status, observation.status, "{label}");
        assert_eq!(
            [reply.header("Content-Type")].as_slice(),
            observation.headers,
            "{label}"
        );
        let body = String::from_utf8(reply.body)
            .unwrap()
            .replace(replay.home.to_str().unwrap(), "HOME");
        let body = random_id.replace_all(&body, |matches: &regex::Captures<'_>| {
            let next = ids.len() + 1;
            ids.entry(matches[0].to_owned())
                .or_insert_with(|| format!("id-{next}"))
                .clone()
        });
        let mut body = clock.replace_all(&body, r#""$1":"AT""#).into_owned();
        for normalization in &seed.normalize {
            match normalization.as_str() {
                "run-status" => {
                    let statuses = run_status.replace_all(&body, r#""status":"RUN""#);
                    body = run_times.replace_all(&statuses, "").into_owned();
                }
                name => panic!("unknown response normalization {name}"),
            }
        }
        assert_eq!(Some(vec![body]), observation.body, "{label}");
    }
    drop(server);
    replay.check_budget(name);
}

#[cfg(unix)]
#[test]
fn recorded_crew_agents() {
    replay_crew("TestRustCrewAgentsGoParity");
}

#[cfg(unix)]
#[test]
fn recorded_crew_answer() {
    replay_crew("TestRustCrewAnswerGoParity");
}

#[test]
fn recorded_logs_usage() {
    #[derive(Deserialize)]
    struct Usage {
        args: Vec<String>,
        value: serde_json::Value,
        requests: Vec<String>,
    }
    let name = "TestRustLogsUsageGoParity";
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    let fixture: Usage =
        serde_json::from_slice(&fs::read(fixture(name).join("usage.json")).unwrap()).unwrap();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let directory = replay.home.join("network");
    fs::create_dir_all(&directory).unwrap();
    let lock = fs::File::create(directory.join("gateway.lock")).unwrap();
    lock.lock().unwrap();
    let token = "a".repeat(64);
    fs::write(
        directory.join("node.json"),
        super::json!({"address": server.server_addr().to_string(), "secret": token}).to_string(),
    )
    .unwrap();
    let count = fixture.requests.len();
    let fake = std::thread::spawn(move || {
        let mut observed = Vec::new();
        for _ in 0..count {
            let request = server
                .recv_timeout(Duration::from_millis(750))
                .unwrap()
                .expect("usage request");
            assert_eq!(request.method(), &tiny_http::Method::Get);
            let authorization = format!("Bearer {token}");
            assert!(request
                .headers()
                .iter()
                .any(|header| header.field.equiv("Authorization")
                    && header.value.as_str() == authorization));
            let url = url::Url::parse(&format!("http://localhost{}", request.url())).unwrap();
            let body = match url.path() {
                "/api/nodes" => {
                    super::json!([{"id":"other","online":true},{"id":"offline","online":false}])
                }
                "/api/ui-usage" => {
                    let query: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
                    assert_eq!(query.get("days").map(AsRef::as_ref), Some("10"));
                    let view = match query.get("node").map(AsRef::as_ref) {
                        None => "view.home",
                        Some("other") => "view.peer",
                        node => panic!("unexpected node {node:?}"),
                    };
                    super::json!({"days":10,"rows":[{"id":"save","uses":2,"days":1}],"viewed":[view]})
                }
                path => panic!("unexpected path {path}"),
            };
            observed.push(request.url().to_owned());
            request
                .respond(tiny_http::Response::from_string(body.to_string()))
                .unwrap();
        }
        observed.sort();
        observed
    });
    let result = replay.command().args(fixture.args).output();
    assert_eq!(fake.join().unwrap(), fixture.requests);
    let output = result.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        fixture.value
    );
    replay.check_budget(name);
}

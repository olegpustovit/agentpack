use crate::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    json, Deserialize, Duration, Replay,
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
};

#[derive(Deserialize)]
struct Frame {
    topic: String,
    #[serde(default)]
    node: String,
    #[serde(default)]
    tables: Vec<String>,
}

impl Frame {
    fn matches(&self, frame: &Frame) -> bool {
        self.topic == frame.topic
            && self.node == frame.node
            && self.tables.iter().all(|table| frame.tables.contains(table))
    }
}

#[derive(Deserialize)]
struct Events {
    node: String,
    sql: Vec<String>,
    headers: [String; 2],
    baseline: Vec<Frame>,
    observed: Vec<Frame>,
    changes: Vec<HttpObservation>,
    follows: Vec<Follow>,
}

#[derive(Deserialize)]
struct Follow {
    path: String,
    worker: bool,
    frames: Vec<String>,
}

type Stream = BufReader<ureq::BodyReader<'static>>;

fn stream(
    address: SocketAddr,
    path: &str,
    user: &str,
    close: bool,
    cache_control: &str,
) -> (Stream, ureq::Agent) {
    let client: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .proxy(None)
        .build()
        .into();
    let origin = format!("http://{address}");
    let mut request = client
        .get(format!("{origin}{path}"))
        .header("Origin", &origin)
        .header("Cookie", format!("agentpack_session={user}"));
    if close {
        request = request.header("Connection", "close");
    }
    let response = request.call().unwrap();
    assert_eq!(response.status(), 200, "{path}");
    assert_eq!(
        response.headers()["Content-Type"],
        "text/event-stream",
        "{path}"
    );
    if !cache_control.is_empty() {
        assert_eq!(response.headers()["Cache-Control"], cache_control);
    }
    (BufReader::new(response.into_body().into_reader()), client)
}

fn frame(stream: &mut impl BufRead) -> (String, String, String) {
    let mut id = String::new();
    loop {
        let mut line = String::new();
        let mut kind = String::new();
        let mut data = String::new();
        loop {
            assert!(
                stream.read_line(&mut line).unwrap() > 0,
                "event stream closed"
            );
            let content = line.trim_end_matches(['\r', '\n']);
            if content.is_empty() {
                break;
            }
            if let Some((key, content)) = content.split_once(':') {
                let content = content.strip_prefix(' ').unwrap_or(content);
                match key {
                    "id" => id = content.to_owned(),
                    "event" => kind = content.to_owned(),
                    "data" => data.push_str(content),
                    _ => (),
                }
            }
            line.clear();
        }
        if !data.is_empty() {
            return (kind, id, data);
        }
    }
}

fn read_topic(stream: &mut Stream) -> Frame {
    serde_json::from_str(&frame(stream).2).unwrap()
}

fn replay_events(case: &str) {
    let name = "TestRustEventsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let events: Events =
        serde_json::from_slice(&fs::read(fixture(name).join("events.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, &events.node);
    for query in &events.sql {
        sql(&mut db, query);
    }
    drop(db);
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("AGENTPACK_TEST_STATE_POLL", "10ms");
    let (gateway, address) = serve(command);
    let worker = case.starts_with("/api/").then(|| {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let secret = "c".repeat(64);
        let directory = replay.home.join("network/sessions/session-follow-live");
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&directory).unwrap();
        let path = directory.join("worker.json");
        fs::write(&path, json!({"id":"session-follow-live","address":server.local_addr().unwrap(),"secret":secret}).to_string()).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        (server, secret)
    });
    if case == "topics" {
        let [denied, rename, logout, defaults] = events.changes.as_slice() else {
            panic!("expected four event actions");
        };
        let check = |step: &HttpObservation| {
            assert_eq!(step.request(address).status, step.status, "{}", step.path)
        };
        check(denied);
        assert_eq!(events.headers[0], "text/event-stream");
        let (mut owner, _owner_client) =
            stream(address, "/api/events", "owner", false, &events.headers[1]);
        let (mut member, _member_client) =
            stream(address, "/api/events", "member", false, &events.headers[1]);
        let mut baseline: Vec<_> = events.baseline.iter().collect();
        while !baseline.is_empty() {
            let got = read_topic(&mut owner);
            if got.tables.is_empty() {
                baseline.retain(|want| !want.matches(&got));
            }
        }
        check(rename);
        for want in &events.observed[..2] {
            while !want.matches(&read_topic(&mut owner)) {}
        }
        check(logout);
        let mut buffer = String::new();
        loop {
            match member.read_line(&mut buffer) {
                Ok(0) => break,
                Ok(_) => buffer.clear(),
                Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(error) => panic!("signed-out member stream stayed open: {error}"),
            }
        }
        check(defaults);
        while !events.observed[2].matches(&read_topic(&mut owner)) {}
    } else if let Some((worker, secret)) = worker {
        let expected = events
            .follows
            .iter()
            .find(|step| step.path == case && step.worker)
            .unwrap();
        let [expected_frame] = expected.frames.as_slice() else {
            panic!("expected one live worker frame");
        };
        let wire: Vec<_> = expected_frame.splitn(3, ' ').collect();
        let (stopped, shutdown) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let peer = scope.spawn(move || {
                loop {
                    let (mut socket, _) = loop {
                        if !matches!(shutdown.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                            panic!("no worker request");
                        }
                        match worker.accept() {
                            Ok(connection) => break connection,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                            Err(error) => panic!("worker accept: {error}"),
                        }
                    };
                    socket.set_nonblocking(false).unwrap();
                    socket.set_read_timeout(Some(Duration::from_millis(900))).unwrap();
                    let mut reader = BufReader::new(&mut socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let target = line.split_whitespace().nth(1).unwrap().to_owned();
                    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                    assert!(line.starts_with("GET "), "unexpected worker request {target}");
                    let mut auth = String::new();
                    loop {
                        line.clear();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        if line == "\r\n" { break; }
                        let (key, value) = line.split_once(':').unwrap();
                        assert!(!key.eq_ignore_ascii_case("Cookie"), "worker received a browser cookie");
                        if key.eq_ignore_ascii_case("Authorization") { auth = value.trim().to_owned(); }
                    }
                    assert_eq!(auth, format!("Bearer {secret}"));
                    if path == "/state" {
                        let state = r#"{"running":true}"#;
                        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{state}",state.len()).unwrap();
                        continue;
                    }
                    assert!(path == "/conversation" && query.split('&').any(|kv| kv == "stream=1"), "unexpected worker request {target}");
                    let id = wire[1].rsplit(':').next().unwrap();
                    let event = format!("event: {}\nid: {id}\ndata: {}\n\n",wire[0],wire[2]);
                    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{event}\r\n",event.len()).unwrap();
                    let mut byte = [0];
                    assert_eq!(socket.read(&mut byte).unwrap(),0,"gateway retained the disconnected worker stream");
                    break;
                }
            });
            let stopped = stopped;
            check_live_follow(address, expected);
            stopped.send(()).ok();
            peer.join().unwrap();
        });
    } else {
        for follow in events.follows.iter().filter(|step| !step.worker) {
            check_follow(address, follow);
        }
    }
    drop(gateway);
    replay.check_budget(name);
}

fn check_follow(address: SocketAddr, follow: &Follow) {
    let (mut response, client) = stream(
        address,
        &follow.path,
        "owner",
        follow.path.starts_with("/api/sessions/"),
        "",
    );
    check_frames(&mut response, follow);
    client.shutdown();
}

fn check_live_follow(address: SocketAddr, follow: &Follow) {
    let mut socket = TcpStream::connect_timeout(&address, Duration::from_millis(400)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(1100)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let close = if follow.path.starts_with("/api/sessions/") {
        "Connection: close\r\n"
    } else {
        ""
    };
    write!(socket, "GET {} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nCookie: agentpack_session=owner\r\n{close}\r\n", follow.path).unwrap();
    let mut reader = BufReader::new(&socket);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(reader.read_until(b'\n', &mut head).unwrap() > 0);
        assert!(head.len() < 32 << 10);
    }
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    assert!(response.parse(&head).unwrap().is_complete());
    assert_eq!(response.code, Some(200));
    assert_eq!(
        super::header_value(response.headers, "Content-Type"),
        "text/event-stream"
    );
    let mut body = BufReader::new(chunked_transfer::Decoder::new(reader));
    check_frames(&mut body, follow);
    socket.shutdown(Shutdown::Both).unwrap();
}

fn check_frames(response: &mut impl BufRead, follow: &Follow) {
    for expected in &follow.frames {
        let (kind, id, data) = loop {
            let value = frame(response);
            if !value.0.is_empty() {
                break value;
            }
        };
        assert_eq!(&format!("{kind} {id} {data}"), expected, "{}", follow.path);
    }
}

#[test]
fn recorded_gateway_event_topics() {
    replay_events("topics");
}

#[test]
fn recorded_gateway_event_history() {
    replay_events("history");
}

#[test]
fn recorded_gateway_event_worker_follow() {
    replay_events("/api/events?session=session-follow-live");
}

#[test]
fn recorded_gateway_event_worker_stream() {
    replay_events("/api/sessions/session-follow-live/conversation?stream=1");
}

#[test]
fn recorded_gateway_library_events() {
    #[derive(Deserialize)]
    struct Library {
        baseline: Frame,
        changed: Frame,
        sql: Vec<String>,
    }

    let name = "TestRustLibraryEventsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let test: Library =
        serde_json::from_slice(&fs::read(fixture(name).join("library-events.json")).unwrap())
            .unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-library-events");
    sql(
        &mut db,
        r#"INSERT INTO node_settings(node_id,key,value) VALUES ('fixture-library-events','sharing','{"enabled":false}')"#,
    );
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("AGENTPACK_TEST_STATE_POLL", "10ms");
    let (gateway, address) = serve(command);
    let (mut owner, client) = stream(address, "/api/events", "owner", false, "no-store");
    let mut await_topic = |want: &Frame| loop {
        let got = read_topic(&mut owner);
        if want.matches(&got) && got.tables.is_empty() {
            break;
        }
    };
    await_topic(&test.baseline);
    for query in &test.sql {
        sql(&mut db, query);
    }
    await_topic(&test.changed);
    client.shutdown();
    drop(gateway);
    replay.check_budget(name);
}

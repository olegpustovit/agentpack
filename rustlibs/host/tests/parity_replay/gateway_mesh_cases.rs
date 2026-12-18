use super::super::{fs, recording, Deserialize, Duration, Replay};
use super::pin_home;
use super::{await_state, gateway_db, mesh, peer_http, seed_mesh_owner, serve, sql};
use serde_json::{json, Value};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Request, Response};
use tungstenite::{client::IntoClientRequest, protocol::Role, Message, WebSocket};

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    status: u16,
    want: String,
    #[serde(default)]
    incarnation: String,
}

fn text(reply: super::super::http::HttpReply, step: &Step) {
    let body = String::from_utf8(reply.body).unwrap();
    assert_eq!(reply.status, step.status, "{}: {body}", step.path);
    assert!(body.contains(&step.want), "{}: {body}", step.path);
}

fn header<'a>(request: &'a Request, name: &str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map_or("", |h| h.value.as_str())
}

fn echo(request: Request, frame: &Value) {
    use tungstenite::handshake::derive_accept_key;
    assert_eq!(frame[0], 2);
    let socket = request.upgrade_socket().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let accept = derive_accept_key(header(&request, "Sec-WebSocket-Key").as_bytes());
    let response = Response::empty(101)
        .with_header(Header::from_bytes("Sec-WebSocket-Accept", accept).unwrap());
    let mut websocket =
        WebSocket::from_raw_socket(request.upgrade("websocket", response), Role::Server, None);
    assert_eq!(
        websocket.read().unwrap(),
        Message::binary(frame[1].as_str().unwrap().as_bytes().to_vec())
    );
    websocket
        .send(Message::binary(
            frame[2].as_str().unwrap().as_bytes().to_vec(),
        ))
        .unwrap();
}

fn terminal(address: SocketAddr, path: &str, headers: Value, frame: &Value) {
    let stream = TcpStream::connect_timeout(&address, Duration::from_secs(1)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut request = format!("ws://{address}{path}")
        .into_client_request()
        .unwrap();
    for (name, value) in headers.as_object().unwrap() {
        let name = tungstenite::http::HeaderName::from_bytes(name.as_bytes()).unwrap();
        let value = value
            .as_str()
            .unwrap()
            .replace("$ORIGIN", &format!("http://{address}"));
        request.headers_mut().insert(name, value.parse().unwrap());
    }
    let (mut client, _) = tungstenite::client(request, stream).unwrap();
    client
        .send(Message::binary(
            frame[1].as_str().unwrap().as_bytes().to_vec(),
        ))
        .unwrap();
    assert_eq!(
        client.read().unwrap(),
        Message::binary(frame[2].as_str().unwrap().as_bytes().to_vec())
    );
}

#[test]
fn recorded_gateway_mesh() {
    let name = "TestRustMeshGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        r#"INSERT INTO sessions(id,node_id,transport,started_by,last_seq) VALUES
        ('session-rust','rust-node','acp','{"kind":"browser","user":"owner@example.com","incarnation":"mesh-owner"}',0),
        ('saved','go-node','acp','{"kind":"browser","user":"owner@example.com","incarnation":"mesh-owner"}',1);
        INSERT INTO conversation_events(session_id,seq,body) VALUES('saved',1,'{"seq":1,"kind":"prompt"}')"#,
    );
    let frames = recording::<Value>(name, "terminal.json").pop().unwrap();
    let rust_frame = frames["rust"].clone();
    let secret = "a".repeat(64);
    let authorization = format!("Bearer {secret}");
    let (worker, address) = mesh::FakeServer::tcp(move |mut request| match request.url() {
        "/state" => {
            let _ = request.respond(Response::from_string(r#"{"running":true,"exit_code":-1}"#));
        }
        "/conversation/cancel" => {
            assert_eq!(header(&request, "Authorization"), authorization);
            let mut input = String::new();
            request.as_reader().read_to_string(&mut input).unwrap();
            assert_eq!(input, "{}");
            let _ = request.respond(Response::from_string(r#"{"worker":"rust"}"#));
        }
        "/attach?since=7" => {
            assert_eq!(header(&request, "Authorization"), authorization);
            echo(request, &rust_frame);
        }
        url => panic!("unexpected worker request {url}"),
    });
    let dir = replay.home.join("network/sessions/session-rust");
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .unwrap();
    }
    let worker_path = dir.join("worker.json");
    fs::write(
        &worker_path,
        json!({"id":"session-rust","address":address.to_string(),"secret":secret}).to_string(),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(worker_path, fs::Permissions::from_mode(0o600)).unwrap();
    let pending = Arc::new(Mutex::new(std::collections::VecDeque::from(recording::<
        mesh::Exchange,
    >(
        name,
        "peer.json",
    ))));
    let peer_pending = pending.clone();
    let go_frame = frames["go"].clone();
    let (peer, address) = mesh::FakeServer::tcp(move |request| {
        if request
            .url()
            .starts_with("/api/sessions/session-go/terminal")
        {
            assert_eq!(request.url(), "/api/sessions/session-go/terminal?since=7");
            assert_eq!(header(&request, "X-Agentpack-Incarnation"), "mesh-owner");
            assert_eq!(header(&request, "Cookie"), "");
            assert_eq!(header(&request, "Origin"), "");
            echo(request, &go_frame);
        } else if [
            "/api/sessions/saved/conversation",
            "/api/agents/defaults",
            "/api/sessions/session-go/conversation/cancel",
        ]
        .iter()
        .any(|path| request.url().split('?').next() == Some(*path))
        {
            peer_pending
                .lock()
                .unwrap()
                .pop_front()
                .unwrap()
                .respond(request);
        } else {
            mesh::discovery(request);
        }
    });
    let mesh = mesh::Mesh::new(address);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command
        .env("AGENTPACK_PUBLIC_URL", "https://gateway.test")
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let enrolled = "SELECT json(count(*)) FROM registry_peers WHERE node_id='go-node' AND mesh=1 AND removed=0";
    await_state(&mut db, enrolled, &json!(1));
    let browser = json!({"Origin":"$ORIGIN","Cookie":"agentpack_session=viewer", "X-Agentpack-User":"spoof@example.com"});
    for step in recording::<Step>(name, "browser.json") {
        let input = if step.method == "POST" { "{}" } else { "" };
        let reply = peer_http(&step.method, &step.path, browser.clone(), input).request(address);
        text(reply, &step);
    }
    assert!(pending.lock().unwrap().is_empty());
    mesh.ready();
    let mut steps = recording::<Step>(name, "inbound.json").into_iter();
    for step in steps.by_ref().take(3) {
        let actor = json!({"X-Agentpack-User":"owner@example.com","X-Agentpack-Incarnation":step.incarnation,"X-Agentpack-Browser":"1"});
        let input = if step.method == "POST" { "{}" } else { "" };
        text(
            peer_http(&step.method, &step.path, actor, input).request(mesh.inbound),
            &step,
        );
    }
    terminal(
        address,
        "/api/sessions/session-go/terminal?since=7&node=go-node",
        browser,
        &frames["go"],
    );
    terminal(
        mesh.inbound,
        "/api/sessions/session-rust/terminal?since=7",
        json!({"X-Agentpack-User":"owner@example.com","X-Agentpack-Incarnation":"mesh-owner","X-Agentpack-Browser":"1"}),
        &frames["rust"],
    );
    for step in steps {
        if step.want == "peer is not enrolled" {
            sql(
                &mut db,
                "UPDATE registry_peers SET mesh=0,removed=1 WHERE node_id='go-node'",
            );
        }
        let actor = json!({"X-Agentpack-User":"owner@example.com","X-Agentpack-Incarnation":step.incarnation,"X-Agentpack-Browser":"1"});
        let input = if step.method == "POST" { "{}" } else { "" };
        text(
            peer_http(&step.method, &step.path, actor, input).request(mesh.inbound),
            &step,
        );
    }
    drop((server, mesh, peer, worker));
    replay.check_budget(name);
}

use super::StopWorkers;

#[path = "terminal_start.rs"]
mod start;
use crate::{
    db::sql,
    fixture, fs,
    http::{announce, gateway_state, serve, HttpObservation},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpStream},
};
use tungstenite::{client::IntoClientRequest, Message, WebSocket};

#[derive(Deserialize)]
struct Terminal {
    program: String,
    arguments: Vec<String>,
    sql: Vec<String>,
    auth: Vec<HttpObservation>,
    http: Vec<HttpObservation>,
    states: BTreeMap<String, Value>,
    output_markers: [String; 3],
}

#[derive(Clone, Copy)]
enum Case {
    Access,
    Input,
    Restart,
}

type TerminalSocket = WebSocket<TcpStream>;

fn dial(gateway: SocketAddr, session: &str, since: u64) -> TerminalSocket {
    let mut request = format!("ws://{gateway}/api/sessions/{session}/terminal?since={since}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Origin", format!("http://{gateway}").parse().unwrap());
    request
        .headers_mut()
        .insert("Cookie", "agentpack_session=owner".parse().unwrap());
    let socket = TcpStream::connect_timeout(&gateway, Duration::from_millis(500)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(750)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    tungstenite::client(request, socket).unwrap().0
}

fn notice(socket: &mut TerminalSocket, kind: &str, output: &mut Vec<u8>) -> Value {
    loop {
        match socket.read().unwrap() {
            Message::Text(body) => {
                let value: Value = serde_json::from_str(&body).unwrap();
                assert!(
                    value["error"].as_str().unwrap_or_default().is_empty(),
                    "{value}"
                );
                if value["type"] == kind {
                    return value;
                }
            }
            Message::Binary(body) => output.extend_from_slice(&body),
            Message::Close(_) => panic!("terminal closed before {kind}"),
            _ => (),
        }
    }
}

fn wait_marker(socket: &mut TerminalSocket, marker: &str, output: &mut Vec<u8>) {
    let marker = marker.as_bytes();
    while !output.windows(marker.len()).any(|bytes| bytes == marker) {
        match socket.read().unwrap() {
            Message::Binary(body) => output.extend_from_slice(&body),
            Message::Close(_) => panic!("terminal closed before recorded output"),
            _ => (),
        }
    }
}

fn dimensions(got: &Value, want: &Value) {
    for key in ["rows", "columns"] {
        assert_eq!(got[key], want[key]);
    }
}

fn resize(socket: &mut TerminalSocket, expected: &Value, output: &mut Vec<u8>) {
    socket
        .send(Message::Text(
            json!({"action":"resize","rows": expected["rows"],"columns": expected["columns"]})
                .to_string()
                .into(),
        ))
        .unwrap();
    loop {
        let state = notice(socket, "state", output);
        if state["state"]["rows"] == expected["rows"] {
            dimensions(&state["state"], expected);
            break;
        }
    }
}

fn replay_terminal(case: Case) {
    let name = "TestRustWorkerTerminalGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: Terminal =
        serde_json::from_slice(&fs::read(fixture(name).join("terminal.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    drop(db);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, address) = serve(command);
    let initial = &recorded.states["initial"];
    let workspace = replay.root().canonicalize().unwrap();
    let launch = json!({
        "program":recorded.program,"arguments":recorded.arguments,"directory":workspace,"transport":"shell","rows":initial["rows"],"columns":initial["columns"],
        "session":{"harness":"shell","transport":"shell","parent_id":"session-cancel-fixture","directory":workspace,
            "started_by":{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true}}
    });
    let mut command = replay.command();
    command.arg("session-worker").env("PATH", "/usr/bin:/bin");
    let (mut child, announced) = announce(command, Some(launch.to_string().as_bytes()));
    let workers = StopWorkers(&replay.home);
    let id = announced.trim();
    assert!(
        id.starts_with("session-")
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
        "{id}"
    );
    let record: Value = serde_json::from_slice(
        &fs::read(
            replay
                .home
                .join("network/sessions")
                .join(id)
                .join("worker.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let worker = record["address"]
        .as_str()
        .unwrap()
        .parse::<SocketAddr>()
        .unwrap();
    assert!(worker.ip().is_loopback());
    let auth = format!("Bearer {}", record["secret"].as_str().unwrap());

    let private = |method: &str, path: &str, operation: &str, input: &str, status: u16| {
        let mut step = HttpObservation {
            method: method.into(),
            path: path.into(),
            input: input.into(),
            request: [("Authorization".into(), auth.clone())].into(),
            ..Default::default()
        };
        if !operation.is_empty() {
            step.request
                .insert("Idempotency-Key".into(), operation.into());
        }
        let reply = step.request(worker);
        assert_eq!(reply.status, status, "{method} {path}");
        reply.body
    };
    let state = || serde_json::from_slice::<Value>(&private("GET", "/state", "", "", 200)).unwrap();
    for step in &mut recorded.http {
        step.path = step.path.replace("$SESSION", id);
    }
    let call = |index: usize| {
        let step = &recorded.http[index];
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        if let Some(expected) = &step.body {
            assert_eq!(
                std::str::from_utf8(&reply.body).unwrap(),
                expected[0],
                "{} {}",
                step.method,
                step.path
            );
        }
        reply.body
    };
    let contains_child = |body: &[u8]| std::str::from_utf8(body).unwrap().contains(id);
    assert_eq!(recorded.http.len(), 8);
    if matches!(case, Case::Access) {
        for step in &mut recorded.auth {
            for value in step.request.values_mut() {
                *value = value
                    .replace("Bearer $WORKER_TOKEN", &auth)
                    .replace("$GATEWAY_ORIGIN", &format!("http://{address}"));
            }
            assert_eq!(step.request(worker).status, step.status);
        }
        let state = state();
        for key in ["interactive", "exit_code", "running", "rows", "columns"] {
            assert_eq!(state[key], initial[key]);
        }
        assert!(contains_child(&call(0)));
        call(1);
        call(2);
    } else {
        let mut socket = dial(address, id, 0);
        let mut output = Vec::new();
        notice(&mut socket, "attached", &mut output);
        notice(&mut socket, "replay_complete", &mut output);
        wait_marker(&mut socket, &recorded.output_markers[0], &mut output);
        resize(&mut socket, &recorded.states["resized"], &mut output);
        if matches!(case, Case::Input) {
            socket
                .send(Message::Binary(
                    format!("{}\n", recorded.output_markers[1])
                        .into_bytes()
                        .into(),
                ))
                .unwrap();
            wait_marker(&mut socket, &recorded.output_markers[1], &mut output);
            call(3);
            wait_marker(&mut socket, &recorded.output_markers[2], &mut output);
            let tail: Value = serde_json::from_slice(&call(4)).unwrap();
            assert!(tail["output"]
                .as_str()
                .unwrap()
                .contains(&recorded.output_markers[2]));
            assert_eq!(
                tail["state"]["columns"],
                recorded.states["resized"]["columns"]
            );
            call(5);
            socket.close(None).unwrap();
            let next = tail["next_offset"].as_u64().unwrap();
            let mut attached = dial(address, id, next);
            assert_eq!(
                notice(&mut attached, "attached", &mut output)["offset"],
                next
            );
            notice(&mut attached, "replay_complete", &mut output);
        } else {
            private("POST", "/agent-state", "", r#"{"state":"working"}"#, 204);
            let deferred: Value = serde_json::from_slice(&private(
                "POST",
                "/restart?when=idle",
                "restart-when-idle-terminal",
                "",
                200,
            ))
            .unwrap();
            assert_eq!(deferred["deferred"], true);
            private("POST", "/agent-state", "", r#"{"state":"idle"}"#, 204);
            assert_eq!(
                notice(&mut socket, "ended", &mut output)["state"]["restarting"],
                recorded.states["restarting"]["restarting"]
            );
            socket.close(None).ok();
            loop {
                let current = state();
                if current["running"] == true && current["restarting"] == false {
                    dimensions(&current, &recorded.states["restarted"]);
                    break;
                }
                assert!(
                    replay.started.elapsed() < Duration::from_millis(1600),
                    "idle restart did not complete"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            private("POST", "/restart", "restart-terminal-123", "", 200);
            let mut socket = dial(address, id, 0);
            notice(&mut socket, "attached", &mut output);
            notice(&mut socket, "replay_complete", &mut output);
            private("POST", "/restart", "restart-terminal-123", "", 200);
            call(6);
            assert!(!contains_child(&call(7)));
            private("POST", "/stop", "", "", 200);
            let ended = notice(&mut socket, "ended", &mut output);
            for key in ["running", "restarting"] {
                assert_eq!(ended["state"][key], recorded.states["ended"][key]);
            }
            child.wait_for_exit(Duration::from_millis(400));
        }
    }
    drop(workers);
    drop(child);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_terminal_access() {
    replay_terminal(Case::Access);
}

#[test]
fn recorded_worker_terminal_input() {
    replay_terminal(Case::Input);
}

#[test]
fn recorded_worker_terminal_restart() {
    replay_terminal(Case::Restart);
}

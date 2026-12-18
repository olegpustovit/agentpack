use super::super::{fs, http::announce, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::Node;
use super::integration_staging::unpack;
use super::mesh::FakeServer;
use super::{gateway_db, peer_http, pin_home, seed_mesh_owner, sql};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use tiny_http::{Header, Response};

const NAME: &str = "TestRustMCPWorkerExecGoParity";
const PING: &str = r#"{"jsonrpc":"2.0","method":"ping","id":1}"#;

#[derive(Deserialize)]
struct RecordedWorker {
    adapter: String,
    pings: Vec<RecordedResponse>,
    commands: Vec<RecordedCommand>,
    history: Vec<String>,
}

#[derive(Deserialize)]
struct RecordedResponse {
    status: u16,
    body: Value,
}

#[derive(Deserialize)]
struct RecordedCommand {
    path: String,
    input: String,
    decision: String,
    #[serde(flatten)]
    response: RecordedResponse,
}

fn upstream(home: &Path, ping: &Value) -> FakeServer {
    let ping = ping.to_owned();
    let (server, address) = FakeServer::tcp(move |request| {
        let body = match request.url() {
            path if path.contains("/agent-env?git=1") => {
                json!({"env":{"WP08_GRANTED":"synthetic-value"},"masked":["WP08_GRANTED"]})
            }
            path if path.contains("/agent-env") => {
                json!({"env":{"WP08_AGENT_ONLY":"synthetic-agent-value"},"masked":["WP08_AGENT_ONLY"]})
            }
            "/mcp" => {
                assert_eq!(request.method(), &tiny_http::Method::Post);
                assert!(request
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Authorization")
                        && header.value.as_str().starts_with("Bearer session-")));
                assert!(!request
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Agentpack-Crew-Delivery")));
                ping.clone()
            }
            _ => json!({}),
        };
        let mut response = Response::from_string(body.to_string())
            .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
        if request.url().contains("/agent-env?git=1") {
            response.add_header(Header::from_bytes("X-Agentpack-Agent-Env", "git").unwrap());
        }
        request.respond(response).unwrap();
    });
    let network = home.join("network");
    fs::create_dir_all(&network).unwrap();
    let file = network.join("node.json");
    fs::write(
        &file,
        json!({"address":address,"secret":"a".repeat(64)}).to_string(),
    )
    .unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    server
}

fn request_ids(value: &Value, out: &mut Vec<String>) {
    if let Some(id) = value.get("requestId").and_then(Value::as_str) {
        out.push(id.to_owned());
    }
    match value {
        Value::Array(values) => values.iter().for_each(|item| request_ids(item, out)),
        Value::Object(fields) => fields.values().for_each(|item| request_ids(item, out)),
        _ => {}
    }
}

#[test]
fn recorded_integration_mcp_worker_script() {
    replay_worker(Some((0..4, &[0, 1, 2, 3])));
}

#[test]
fn recorded_integration_mcp_worker_exec() {
    replay_worker(Some((4..7, &[0])));
}

#[test]
fn recorded_integration_mcp_worker_files() {
    replay_worker(Some((7..9, &[0, 4, 5])));
}

#[test]
fn recorded_integration_mcp_worker_relay() {
    replay_worker(None);
}

fn replay_worker(steps: Option<(std::ops::Range<usize>, &[usize])>) {
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(db) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_claude") else {
        return;
    };
    let mut db = gateway_db(&replay, &db);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "UPDATE local_node SET node_id='fixture-cancel-node' WHERE id=1",
    );
    drop(db);
    let test = recording::<RecordedWorker>(NAME, "go/worker.json")
        .pop()
        .unwrap();
    unpack(&root, &recording(NAME, "go/adapters.json"));
    let fake = root.join("node");
    fs::write(&fake, &test.adapter).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    symlink("/usr/bin/sed", root.join("sed")).unwrap();
    let workspace = root.join("work");
    fs::create_dir(&workspace).unwrap();
    let first = upstream(&replay.home, &test.pings[0].body);
    let launch = json!({"program":fake,"directory":workspace,"transport":"acp","stage_in_worker":true,
        "session":{"harness":"claude","transport":"acp","directory":workspace,"tools":true,
            "started_by":{"kind":"browser","node":"fixture-cancel-node","user":"owner@example.com","incarnation":"owner-fixture"}}});
    let mut command = replay.command();
    command
        .arg("session-worker")
        .env("PATH", &root)
        .env("CLAUDE_CODE_PATH", &fake);
    let (worker, id) = announce(command, Some(launch.to_string().as_bytes()));
    let record = replay
        .home
        .join("network/sessions")
        .join(id.trim())
        .join("worker.json");
    let node: Node = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert!(node.address.ip().is_loopback());
    let call = |method: &str, path: &str, input: &str| {
        peer_http(method, path, json!({"Authorization":format!("Bearer {}",node.secret),"Content-Type":"application/json"}), input).request(node.address)
    };
    let active = match steps {
        None => replay_relay(&workspace, &replay.home, &test.pings, first),
        Some((commands, history)) => {
            replay_exec(
                &test.commands[commands],
                history.iter().map(|&index| test.history[index].as_str()),
                call,
            );
            first
        }
    };
    assert_eq!(call("POST", "/stop", "").status, 200);
    let deadline = Instant::now() + Duration::from_millis(300);
    while record.exists() {
        assert!(Instant::now() < deadline, "worker record survived stop");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop((worker, active));
    replay.check_budget(NAME);
}

fn replay_relay(
    workspace: &Path,
    home: &Path,
    pings: &[RecordedResponse],
    first: FakeServer,
) -> FakeServer {
    let deadline = Instant::now() + Duration::from_millis(400);
    let captured: Value = loop {
        if let Ok(bytes) = fs::read(workspace.join(".relay-fixture.json")) {
            if let Ok(captured) = serde_json::from_slice(&bytes) {
                break captured;
            }
        }
        assert!(
            Instant::now() < deadline,
            "Claude fixture never received session/new"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let relay = captured["params"]["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|server| server["name"] == "agentpack")
        .unwrap();
    let relay_url: ureq::http::Uri = relay["url"].as_str().unwrap().parse().unwrap();
    let address: std::net::SocketAddr = relay_url.authority().unwrap().as_str().parse().unwrap();
    assert!(address.ip().is_loopback());
    let mut headers =
        json!({"Agentpack-Crew-Delivery":"fabricated","Content-Type":"application/json"});
    for header in relay["headers"].as_array().unwrap() {
        headers[header["name"].as_str().unwrap()] = header["value"].clone();
    }
    let ping = |want: &RecordedResponse| {
        let reply = peer_http("POST", relay_url.path(), headers.clone(), PING).request(address);
        assert_eq!(reply.status, want.status);
        assert_eq!(
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
            want.body
        );
    };
    ping(&pings[0]);
    drop(first);
    let second = upstream(home, &pings[1].body);
    ping(&pings[1]);
    second
}

fn replay_exec(
    commands: &[RecordedCommand],
    history_text: impl Iterator<Item = impl AsRef<str>>,
    call: impl Fn(&str, &str, &str) -> super::super::http::HttpReply + Copy + Sync,
) {
    let mut previous_call = String::new();
    let mut answered = HashSet::new();
    for step in commands {
        let input = step.input.replace("$CALL", &previous_call);
        let reply = if step.decision.is_empty() {
            call("POST", &step.path, &input)
        } else {
            std::thread::scope(|scope| {
                let result = scope.spawn(|| call("POST", &step.path, &input));
                let deadline = Instant::now() + Duration::from_millis(500);
                let id = loop {
                    let history = call("GET", "/conversation", "");
                    let mut ids = Vec::new();
                    for line in std::str::from_utf8(&history.body).unwrap().lines() {
                        request_ids(&serde_json::from_str(line).unwrap(), &mut ids);
                    }
                    if let Some(id) = ids.into_iter().rev().find(|id| !answered.contains(id)) {
                        break id;
                    }
                    assert!(
                        !result.is_finished(),
                        "worker command returned before approval"
                    );
                    assert!(Instant::now() < deadline, "worker never asked for approval");
                    std::thread::sleep(Duration::from_millis(5));
                };
                let response = call(
                    "POST",
                    "/conversation/permission",
                    &json!({"request_id":id,"option_id":step.decision}).to_string(),
                );
                assert_eq!(response.status, 200);
                answered.insert(id);
                result.join().unwrap()
            })
        };
        assert_eq!(
            reply.status,
            step.response.status,
            "{}: {}",
            step.path,
            String::from_utf8_lossy(&reply.body)
        );
        let mut actual: Value = serde_json::from_slice(&reply.body).unwrap();
        if step.response.body["call"] == "$CALL" {
            previous_call = actual["call"].as_str().unwrap().to_owned();
            assert!(!previous_call.is_empty());
            actual["call"] = json!("$CALL");
        }
        let mut expected = step.response.body.clone();
        // The combined pipe tail can interleave stdout and stderr independently.
        if expected["exit_code"] == 7 {
            actual.as_object_mut().unwrap().remove("output");
            expected.as_object_mut().unwrap().remove("output");
        }
        assert_eq!(actual, expected, "{}", step.path);
    }
    let history = call("GET", "/conversation", "");
    let history = std::str::from_utf8(&history.body).unwrap();
    for text in history_text {
        let text = text.as_ref();
        assert!(history.contains(text), "transcript lacks {text}");
    }
}

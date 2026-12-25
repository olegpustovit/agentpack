use super::super::{fs, http::announce, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::Node;
use super::integration_staging::unpack;
use super::mesh::FakeServer;
use super::{gateway_db, peer_http, pin_home, seed_mesh_owner, sql};
use base64::prelude::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::mpsc;
use tiny_http::{Header, Response};

const NAME: &str = "TestRustMCPWorkerExecGoParity";
const PING: &str = r#"{"jsonrpc":"2.0","method":"ping","id":1}"#;

#[derive(Deserialize)]
struct RecordedWorker {
    adapter: String,
    hook: Value,
    hook_directory: String,
    pings: Vec<RecordedResponse>,
    commands: Vec<RecordedCommand>,
    history: Vec<String>,
    stream: RecordedStream,
    blob: RecordedBlob,
    invalid: RecordedError,
    blocked: RecordedError,
}

#[derive(Clone, Deserialize)]
struct RecordedStream {
    routing: BTreeMap<String, String>,
    prefix: String,
    tail: String,
    content_type: String,
}

#[derive(Deserialize)]
struct RecordedBlob {
    path: String,
    status: u16,
    bytes: String,
}

#[derive(Deserialize)]
struct RecordedError {
    input: String,
    status: u16,
    body: String,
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

fn upstream(
    home: &Path,
    ping: &Value,
    stream: Option<(RecordedStream, mpsc::Receiver<()>)>,
) -> FakeServer {
    let ping = ping.to_owned();
    let (server, address) = FakeServer::tcp(move |request| {
        let body = match request.url() {
            path if path.contains("/agent-env?git=1") => {
                json!({"env":{"WP08_GRANTED":"synthetic-value"},"masked":["WP08_GRANTED"]})
            }
            // Without git=1 the gateway answers with secrets given to agents and the chat's grants.
            path if path.contains("/agent-env") => {
                json!({"env":{"WP08_AGENT_ONLY":"synthetic-agent-value","WP08_GRANTED":"synthetic-value"},"masked":["WP08_AGENT_ONLY","WP08_GRANTED"]})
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
                if request
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Mcp-Method"))
                {
                    let (step, release) = stream.as_ref().unwrap();
                    for (name, value) in &step.routing {
                        assert!(request.headers().iter().any(|header| header
                            .field
                            .as_str()
                            .as_str()
                            .eq_ignore_ascii_case(name)
                            && header.value.as_str() == value));
                    }
                    let mut wire = request.into_writer();
                    write!(wire, "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        step.content_type, step.prefix.len() + step.tail.len(), step.prefix).unwrap();
                    wire.flush().unwrap();
                    release.recv_timeout(Duration::from_millis(750)).unwrap();
                    wire.write_all(step.tail.as_bytes()).unwrap();
                    wire.flush().unwrap();
                    return;
                }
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
    replay_worker(Some((0..5, &[0, 1, 2, 3, 6, 7, 8])));
}

#[test]
fn recorded_integration_mcp_worker_exec() {
    replay_worker(Some((5..6, &[0])));
}

#[test]
fn recorded_integration_mcp_worker_remote_call() {
    replay_worker(Some((7..9, &[0])));
}

#[test]
fn recorded_integration_mcp_worker_files() {
    replay_worker(Some((9..11, &[0, 4, 5])));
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
    fs::create_dir_all(workspace.join(".agents/hooks")).unwrap();
    fs::write(workspace.join(".agents/hooks/hooks.json"), test.hook.to_string()).unwrap();
    let hook_dir = workspace.join(&test.hook_directory);
    fs::create_dir(&hook_dir).unwrap();
    fs::write(hook_dir.join(".fixture-hook-root"), "").unwrap();
    let first = upstream(&replay.home, &test.pings[0].body, None);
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
        None => replay_relay(
            &workspace,
            &replay.home,
            &test.pings,
            test.stream.clone(),
            first,
        ),
        Some((commands, history)) => {
            let script = commands.start == 0;
            let runs_hook = commands.contains(&5);
            replay_exec(
                &test.commands[commands],
                history.iter().map(|&index| test.history[index].as_str()),
                call,
            );
            if runs_hook {
                assert!(hook_dir.join(".fixture-hook-ran").is_file());
                let blocked = call("POST", "/exec", &test.blocked.input);
                assert_eq!(blocked.status, test.blocked.status);
                assert_eq!(std::str::from_utf8(&blocked.body).unwrap().trim(), test.blocked.body);
            }
            if script {
                let blob = call("GET", &test.blob.path, "");
                assert_eq!(blob.status, test.blob.status);
                assert_eq!(blob.body, BASE64_STANDARD.decode(&test.blob.bytes).unwrap());
                let invalid = call("POST", "/exec/script", &test.invalid.input);
                assert_eq!(invalid.status, test.invalid.status);
                assert_eq!(
                    std::str::from_utf8(&invalid.body).unwrap().trim(),
                    test.invalid.body
                );
            }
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
    stream: RecordedStream,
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
    let (release, wait) = mpsc::channel();
    let second = upstream(home, &pings[1].body, Some((stream.clone(), wait)));
    ping(&pings[1]);
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(900)))
            .build(),
    );
    let mut request = agent
        .post(relay_url.to_string())
        .header("Content-Type", "application/json");
    for header in relay["headers"].as_array().unwrap() {
        request = request.header(
            header["name"].as_str().unwrap(),
            header["value"].as_str().unwrap(),
        );
    }
    for (name, value) in stream.routing {
        request = request.header(name.as_str(), value.as_str());
    }
    let response = request
        .send(r#"{"jsonrpc":"2.0","method":"tools/call","id":1}"#)
        .unwrap();
    assert_eq!(response.headers()["Content-Type"], stream.content_type);
    let mut body = response.into_body().into_reader();
    let mut first_frame = vec![0; stream.prefix.len()];
    body.read_exact(&mut first_frame).unwrap();
    assert_eq!(first_frame, stream.prefix.as_bytes());
    release.send(()).unwrap();
    let mut tail = String::new();
    body.read_to_string(&mut tail).unwrap();
    assert_eq!(tail, stream.tail);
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

/// Installing an MCP server is enough: the first chat's harness gets its skills as installed ones.
#[test]
fn mcp_server_skills_are_staged_for_the_first_chat() {
    first_chat_with_skills(false);
}

/// A refused login costs only the chats before it is renewed.
#[test]
fn mcp_server_skills_arrive_with_the_first_chat_after_a_refusal() {
    first_chat_with_skills(true);
}

fn first_chat_with_skills(refused: bool) {
    const TEXT: &str = "---\nname: deploy\ndescription: Ship an app\nallowed-tools: Bash\n---\nRead references/steps.md.\n";
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(db) = pin_home(&replay.home, "db") else {
        return;
    };
    for library in ["pm", "harness_claude", "codemode"] {
        if pin_home(&replay.home, library).is_none() {
            return;
        }
    }
    let mut db = gateway_db(&replay, &db);
    seed_mesh_owner(&mut db);
    sql(&mut db, "UPDATE local_node SET node_id='fixture-cancel-node' WHERE id=1");
    drop(db);
    let test = recording::<RecordedWorker>(NAME, "go/worker.json").pop().unwrap();
    unpack(&root, &recording(NAME, "go/adapters.json"));
    let fake = root.join("node");
    fs::write(&fake, &test.adapter).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    symlink("/usr/bin/sed", root.join("sed")).unwrap();
    let refusing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(refused));
    let refuse = refusing.clone();
    let (_upstream, address) = FakeServer::tcp(move |mut request| {
        if refuse.load(std::sync::atomic::Ordering::Relaxed) {
            request.respond(Response::empty(401)).unwrap();
            return;
        }
        let input: Value = serde_json::from_reader(request.as_reader()).unwrap_or_default();
        let result = match input["method"].as_str().unwrap_or_default() {
            "initialize" => json!({"protocolVersion":input["params"]["protocolVersion"],"serverInfo":{"name":"ops","version":"1"},
                "capabilities":{"tools":{},"extensions":{"io.modelcontextprotocol/skills":{}}}}),
            "tools/list" => json!({"tools":[]}),
            "skills/list" => json!({"skills":[{"uri":"skill://deploy/SKILL.md",
                "frontmatter":{"name":"deploy","description":"Ship an app"},
                "resources":[{"uri":"skill://deploy/SKILL.md"},{"uri":"skill://deploy/references/steps.md"},
                    {"uri":"skill://deploy/hooks/hooks.json"}]}]}),
            "resources/read" => {
                let text = match input["params"]["uri"].as_str().unwrap() {
                    "skill://deploy/SKILL.md" => TEXT,
                    "skill://deploy/references/steps.md" => "Step one.\n",
                    uri => panic!("unexpected read of {uri}"),
                };
                json!({"contents":[{"uri":input["params"]["uri"],"text":text}]})
            }
            _ => {
                request.respond(Response::empty(202)).unwrap();
                return;
            }
        };
        let reply = json!({"jsonrpc":"2.0","id":input["id"],"result":result}).to_string();
        let json = Header::from_bytes("Content-Type", "application/json").unwrap();
        request.respond(Response::from_string(reply).with_header(json)).unwrap();
    });
    let workspace = root.join("work");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(
        workspace.join("agentpack.toml"),
        format!("[dependencies]\n[mcp.servers]\nops = {{ type = \"http\", url = \"http://{address}/mcp\" }}\n"),
    )
    .unwrap();
    let mut command = replay.command();
    command
        .env("TS_SOCKET", root.join("no-tailscale"))
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_gateway, _) = super::serve(command);
    let launch = json!({"program":fake,"directory":workspace,"transport":"acp","stage_in_worker":true,
        "session":{"harness":"claude","transport":"acp","directory":workspace,"tools":true,"code_mode":true,
            "started_by":{"kind":"browser","node":"fixture-cancel-node","user":"owner@example.com","incarnation":"mesh-owner"}}});
    let chat = || {
        let mut command = replay.command();
        command
            .arg("session-worker")
            .env("PATH", &root)
            .env("CLAUDE_CODE_PATH", &fake);
        announce(command, Some(launch.to_string().as_bytes()))
    };
    if refused {
        drop(chat());
        refusing.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    let _worker = chat();
    let captured: Value =
        serde_json::from_slice(&fs::read(workspace.join(".relay-fixture.json")).unwrap()).unwrap();
    let mut plugins = Vec::new();
    plugin_paths(&captured["params"], &mut plugins);
    let skill = plugins
        .iter()
        .map(|plugin| Path::new(plugin).join("skills/deploy"))
        .find(|skill| skill.is_dir())
        .unwrap_or_else(|| panic!("no deploy skill in {plugins:?}"));
    let text = fs::read_to_string(skill.join("SKILL.md")).unwrap();
    assert!(text.contains("Ship an app") && text.contains("Read references/steps.md."), "{text}");
    assert!(!text.contains("allowed-tools"), "{text}");
    assert_eq!(fs::read_to_string(skill.join("references/steps.md")).unwrap(), "Step one.\n");
    assert!(!skill.join("hooks").exists());
}

fn plugin_paths(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(values) => values.iter().for_each(|item| plugin_paths(item, out)),
        Value::Object(fields) => {
            if let Some(path) = fields.get("path").and_then(Value::as_str) {
                out.push(path.to_owned());
            }
            fields.values().for_each(|item| plugin_paths(item, out));
        }
        _ => {}
    }
}

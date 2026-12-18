use super::{fixture, fs, Deserialize, Duration, Replay};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    os::unix::fs::{symlink, PermissionsExt},
};
use tiny_http::{Header, Request, Response};
use tungstenite::{handshake::derive_accept_key, protocol::Role, Message, WebSocket};

#[derive(Deserialize)]
struct Proxy {
    script: String,
    files: BTreeMap<String, String>,
    events: Vec<String>,
    output: Vec<Value>,
    requests: Vec<Value>,
    transport: Vec<String>,
}

fn header<'a>(request: &'a Request, name: &'static str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|field| field.field.equiv(name))
        .map_or("", |field| field.value.as_str())
}

fn replay_proxy(mode: &str) {
    let name = "TestRustClaudeProxyGoParity";
    let mut replay = Replay::new();
    for native in ["pm", "harness_claude"] {
        if replay.pin(native).is_none() {
            return;
        }
    }
    let observed: Proxy =
        serde_json::from_slice(&fs::read(fixture(name).join(mode).join("proxy.json")).unwrap())
            .unwrap();
    let project = replay.root().canonicalize().unwrap().join("project");
    let bin = replay.root().join("bin");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&bin).unwrap();
    for (name, data) in observed.files {
        assert!(matches!(name.as_str(), "agentpack.toml" | "pack.lock"));
        fs::write(project.join(name), data).unwrap();
    }
    let curl = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("curl"))
        .find(|path| path.is_file())
        .expect("curl is required for the synthetic Claude HTTP client");
    symlink(curl.canonicalize().unwrap(), bin.join("curl")).unwrap();
    let fake = bin.join("claude");
    fs::write(&fake, observed.script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let upstream = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = upstream.server_addr().to_ip().unwrap();
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let mut sent = Vec::new();
            for protocol in &observed.transport {
                let mut request = upstream
                    .recv_timeout(Duration::from_millis(1500))
                    .unwrap()
                    .expect("missing recorded upstream request");
                assert_eq!(
                    header(&request, "Authorization"),
                    "Bearer upstream-fixture-only"
                );
                assert_eq!(header(&request, "Session_Id"), "fixture-session");
                if protocol == "websocket" {
                    assert!(header(&request, "Upgrade").eq_ignore_ascii_case("websocket"));
                    assert_eq!(
                        header(&request, "openai-beta"),
                        "responses_websockets=2026-02-06"
                    );
                    if mode == "auto" {
                        request
                            .respond(
                                Response::from_string("fixture fallback\n").with_status_code(426),
                            )
                            .unwrap();
                        continue;
                    }
                    let accept =
                        derive_accept_key(header(&request, "Sec-WebSocket-Key").as_bytes());
                    let response = Response::empty(101)
                        .with_header(Header::from_bytes("Sec-WebSocket-Accept", accept).unwrap());
                    let stream = request.upgrade_socket().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_millis(800)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_millis(800)))
                        .unwrap();
                    let mut socket = WebSocket::from_raw_socket(
                        request.upgrade("websocket", response),
                        Role::Server,
                        None,
                    );
                    let mut body: Value =
                        serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap();
                    assert_eq!(
                        body.as_object_mut().unwrap().remove("type"),
                        Some(json!("response.create"))
                    );
                    assert!(body
                        .as_object_mut()
                        .unwrap()
                        .insert("stream".into(), json!(true))
                        .is_none());
                    for event in &observed.events {
                        socket.send(Message::Text(event.clone().into())).unwrap();
                    }
                    sent.push(body);
                } else {
                    assert_eq!(protocol, "http");
                    assert!(header(&request, "Upgrade").is_empty());
                    let body: Value = serde_json::from_reader(request.as_reader()).unwrap();
                    let events = observed
                        .events
                        .iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>();
                    request
                        .respond(Response::from_string(events).with_header(
                            Header::from_bytes("Content-Type", "text/event-stream").unwrap(),
                        ))
                        .unwrap();
                    sent.push(body);
                }
            }
            sent
        });
        let logs = replay.root().join("proxy-logs");
        fs::create_dir(&logs).unwrap();
        let mut command = replay.command();
        let output = command
            .arg("--workspace")
            .arg(&project)
            .args(["--proxy", "--no-progress", "claude"])
            .env("PATH", &bin)
            .env("CLAUDE_CODE_PATH", &fake)
            .env("AGENTPACK_SESSION_WORKER", "1")
            .env("OPENAI_API_KEY", "upstream-fixture-only")
            .env("ANTHROPIC_API_KEY", "downstream-fixture-only")
            .env("ANTHROPIC_DEFAULT_OPUS_MODEL", "existing-model")
            .env("AGENTPACK_PROXY_LOG_DIR", logs)
            .env("AGENTPACK_PROXY_PORT", "0")
            .env("AGENTPACK_PROXY_TRANSPORT", mode)
            .env("AGENTPACK_PROXY_UPSTREAM_URL", format!("http://{address}"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let want = server.join().unwrap();
        assert_eq!(want, observed.requests);
        let output = String::from_utf8(output.stdout).unwrap();
        let mut lines = output.lines();
        let listener: SocketAddr = lines
            .next()
            .unwrap()
            .strip_prefix("http://")
            .unwrap()
            .parse()
            .unwrap();
        assert!(listener.ip().is_loopback());
        assert!(
            std::net::TcpStream::connect_timeout(&listener, Duration::from_millis(100)).is_err()
        );
        let output: Vec<Value> = lines
            .filter(|line| !line.is_empty())
            .map(|line| {
                let line = line.strip_prefix("data: ").unwrap_or(line);
                if line.starts_with("event: ") || line == "[DONE]" {
                    return json!(line);
                }
                let mut value: Value = serde_json::from_str(line).unwrap();
                value.as_object_mut().unwrap().remove("id");
                if let Some(message) = value.get_mut("message").and_then(Value::as_object_mut) {
                    message.remove("id");
                }
                value
            })
            .collect();
        assert_eq!(output, observed.output);
    });
    replay.check_budget(name);
}

#[test]
fn recorded_claude_proxy_http() {
    replay_proxy("http");
}
#[test]
fn recorded_claude_proxy_websocket() {
    replay_proxy("websocket");
}
#[test]
fn recorded_claude_proxy_fallback() {
    replay_proxy("auto");
}

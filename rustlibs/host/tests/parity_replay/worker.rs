use super::{recording, Observation, Replay};

#[cfg(unix)]
#[path = "worker_cancel.rs"]
mod cancel;

#[cfg(unix)]
#[path = "worker_restart.rs"]
mod restart;

#[cfg(unix)]
#[path = "reaper.rs"]
mod reaper;

#[cfg(unix)]
#[path = "worker_prompt.rs"]
mod prompt;

#[cfg(unix)]
#[path = "shell_start.rs"]
mod shell;

#[cfg(unix)]
#[path = "terminal.rs"]
mod terminal;

#[cfg(unix)]
#[path = "worker_answer.rs"]
mod answer;
#[cfg(unix)]
#[path = "worker_app.rs"]
mod app;

#[cfg(unix)]
pub(super) fn mock_worker_record(
    home: &std::path::Path,
    directory: &str,
    id: &str,
    address: std::net::SocketAddr,
    secret: &str,
) -> std::path::PathBuf {
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt},
    };
    let dir = home.join("network/sessions").join(directory);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)
        .unwrap();
    let path = dir.join("worker.json");
    fs::write(
        &path,
        json!({"id":id,"address":address.to_string(),"secret":secret,"pid":std::process::id()})
            .to_string(),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    path
}

#[cfg(unix)]
fn assert_worker_reply(step: &super::http::HttpObservation, reply: &super::http::HttpReply) {
    assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
    assert_eq!([reply.header("Content-Type")].as_slice(), step.headers);
    assert_eq!(
        std::str::from_utf8(&reply.body).unwrap(),
        step.body.as_ref().unwrap()[0]
    );
}

#[cfg(unix)]
fn send_worker_reply(req: tiny_http::Request, step: &super::http::HttpObservation) {
    use tiny_http::{Header, Response};
    let mut reply = Response::from_data(step.body.as_ref().unwrap()[0].as_bytes().to_vec())
        .with_status_code(step.status);
    let content_type = &step.headers[0];
    if !content_type.is_empty() {
        reply =
            reply.with_header(Header::from_bytes("Content-Type", content_type.as_str()).unwrap());
    }
    req.respond(reply).unwrap();
}

// Gateway exit leaves spawned workers running.
#[cfg(unix)]
pub(super) struct StopWorkers<'a>(pub(super) &'a std::path::Path);

#[cfg(unix)]
impl Drop for StopWorkers<'_> {
    fn drop(&mut self) {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_millis(300)))
            .proxy(None)
            .build()
            .into();
        let Ok(dirs) = std::fs::read_dir(self.0.join("network/sessions")) else {
            return;
        };
        let checking = !std::thread::panicking();
        std::thread::scope(|scope| {
            for entry in dirs.flatten() {
                let record = entry.path().join("worker.json");
                let Ok(bytes) = std::fs::read(&record) else {
                    continue;
                };
                let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    continue;
                };
                let (Some(address), Some(secret)) =
                    (value["address"].as_str(), value["secret"].as_str())
                else {
                    continue;
                };
                if !address
                    .parse::<std::net::SocketAddr>()
                    .is_ok_and(|addr| addr.ip().is_loopback())
                {
                    continue;
                }
                let agent = &agent;
                let address = address.to_owned();
                let secret = secret.to_owned();
                scope.spawn(move || {
                    let result = agent
                        .post(format!("http://{address}/stop"))
                        .header("Authorization", format!("Bearer {secret}"))
                        .send_empty();
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(300);
                    while record.exists() && std::time::Instant::now() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    if checking {
                        assert!(!record.exists(), "fixture worker did not stop: {result:?}");
                    }
                });
            }
        });
    }
}

#[cfg(unix)]
#[test]
fn recorded_hook_session_state() {
    use super::{fs, json, Deserialize, Duration};
    #[derive(Deserialize)]
    struct Report {
        command: Observation,
        report: Option<serde_json::Value>,
    }
    let name = "TestRustHookSessionStateGoParity";
    let replay = Replay::new();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let secret = "a".repeat(64);
    let id = "session-fixture";
    let dir = replay.home.join("network/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("worker.json"),
        json!({"id": id, "address": address.to_string(), "secret": secret}).to_string(),
    )
    .unwrap();
    let (send, reports) = std::sync::mpsc::channel();
    let (stop, closed) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let authorization = format!("Bearer {secret}");
            // Channel disconnect also stops the listener when an assertion unwinds.
            loop {
                match closed.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => (),
                    _ => return,
                }
                let Some(mut req) = server.recv_timeout(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                assert_eq!(req.url(), "/agent-state");
                assert_eq!(req.method(), &tiny_http::Method::Post);
                assert!(req
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Authorization")
                        && header.value.as_str() == authorization));
                let body: serde_json::Value = serde_json::from_reader(req.as_reader()).unwrap();
                send.send(body).unwrap();
                req.respond(tiny_http::Response::empty(204)).unwrap();
            }
        });
        let stop = stop;
        for item in recording::<Report>(name, "worker.json") {
            let mut command = replay.command();
            command.args(&item.command.args);
            let stderr = item.command.check(name, command);
            assert!(stderr.is_empty(), "{stderr}");
            assert_eq!(reports.try_recv().ok(), item.report);
            assert!(
                reports.try_recv().is_err(),
                "duplicate session state report"
            );
        }
        stop.send(()).unwrap();
    });
    replay.check_budget(name);
}

#[test]
fn recorded_worker_signal() {
    let name = "TestRustWorkerSignalGoParity";
    let replay = Replay::new();
    for observation in recording::<Observation>(name, "commands.json") {
        let mut command = replay.command();
        command.args(&observation.args);
        observation.check(name, command);
    }
    replay.check_budget(name);
}

#[cfg(unix)]
#[test]
fn recorded_hook_exec() {
    use super::{fixture, fs, Deserialize, Duration, Stdio, Write};
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[derive(Deserialize)]
    struct File {
        text: String,
        mode: u32,
    }
    #[derive(Deserialize)]
    struct Command {
        args: Vec<String>,
        exit: i32,
        stdout: String,
        stderr: String,
        json: bool,
    }
    #[derive(Deserialize)]
    struct Fixture {
        input: String,
        files: std::collections::BTreeMap<std::path::PathBuf, File>,
        commands: Vec<Command>,
    }
    let name = "TestRustHookExecGoParity";
    let replay = Replay::new();
    let test: Fixture =
        serde_json::from_slice(&fs::read(fixture(name).join("hook.json")).unwrap()).unwrap();
    assert!(!test.commands.is_empty());
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.server_addr());
    let root = replay.root().to_str().unwrap();
    for (name, entry) in test.files {
        assert!(name
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let destination = replay.root().join(name);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(
            &destination,
            entry.text.replace("$ROOT", root).replace("$HOOK_URL", &url),
        )
        .unwrap();
        fs::set_permissions(destination, fs::Permissions::from_mode(entry.mode)).unwrap();
    }
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    symlink("/bin/cat", bin.join("cat")).unwrap();
    std::thread::scope(|scope| {
        let input = &test.input;
        let http = scope.spawn(move || {
            let mut request = server
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .expect("hook HTTP request");
            assert_eq!(request.method(), &tiny_http::Method::Post);
            for (name, value) in [("Content-Type", "application/json"), ("X-Test", "fixture")] {
                let header = tiny_http::HeaderField::from_bytes(name.as_bytes()).unwrap();
                assert!(request
                    .headers()
                    .iter()
                    .any(|h| h.field == header && h.value.as_str() == value));
            }
            let mut body = String::new();
            request.as_reader().read_to_string(&mut body).unwrap();
            assert_eq!(body, *input);
            request
                .respond(
                    tiny_http::Response::from_string(
                        r#"{"permission":"ask","updatedInput":{"ok":true}}"#,
                    )
                    .with_status_code(400),
                )
                .unwrap();
        });
        for item in test.commands {
            let mut child = replay
                .command()
                .env("AGENTPACK_CODE_MODE", "1")
                .env("CODEX_PATH", replay.root().join("fake-codex"))
                .env("PATH", &bin)
                .args(item.args.iter().map(|arg| arg.replace("$ROOT", root)))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            let stderr = String::from_utf8(output.stderr)
                .unwrap()
                .replace(root, "$ROOT");
            assert_eq!(
                output.status.code(),
                Some(item.exit),
                "{:?}: {stderr}",
                item.args
            );
            assert_eq!(stderr, item.stderr, "{:?}", item.args);
            let stdout = String::from_utf8(output.stdout)
                .unwrap()
                .replace(root, "$ROOT");
            if item.json {
                let parse = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
                assert_eq!(parse(&stdout), parse(&item.stdout), "{:?}", item.args);
            } else {
                assert_eq!(stdout, item.stdout, "{:?}", item.args);
            }
        }
        http.join().unwrap();
    });
    replay.check_budget(name);
}

fn start_conversation_worker(
    replay: &Replay,
    events: &std::path::Path,
) -> (super::http::Server, String, std::net::SocketAddr, String) {
    use super::{fs, http::announce, json};
    let launch = json!({
        "program": replay.root().join("fixture"),
        "directory": replay.root(),
        "transport": "acp",
        "session": {
            "harness": "opencode", "transport": "acp", "directory": replay.root(),
            "started_by": {"kind": "browser", "node": "fixture-cancel-node", "user": "owner@example.com", "incarnation": "owner-fixture"}
        }
    });
    let mut command = replay.command();
    command
        .arg("session-worker")
        .env("AGENTPACK_TEST_ACP", "1")
        .env("AGENTPACK_TEST_ACP_FIXTURE", events);
    let (server, id) = announce(command, Some(launch.to_string().as_bytes()));
    let id = id.trim();
    assert!(
        id.starts_with("session-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "{id}"
    );
    let record: serde_json::Value = serde_json::from_slice(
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
    assert_eq!(record["id"], id);
    let address: std::net::SocketAddr = record["address"].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    (
        server,
        id.to_owned(),
        address,
        record["secret"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn recorded_worker_conversation_store() {
    use super::{db::*, fixture, fs, http::HttpObservation, Deserialize};
    #[derive(Deserialize)]
    struct Conversation {
        events: String,
        page: Vec<serde_json::Value>,
        query: String,
        state: serde_json::Value,
    }
    let name = "TestRustWorkerConversationStoreGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let test: Conversation =
        serde_json::from_slice(&fs::read(fixture(name).join("worker.json")).unwrap()).unwrap();
    let mut db = init_db(&replay, &library);
    sql(&mut db, "UPDATE local_node SET node_id='fixture-cancel-node' WHERE id=1; INSERT INTO users(email,role,incarnation) VALUES('owner@example.com','owner','owner-fixture')");
    let events = replay.root().join("acp.jsonl");
    fs::write(&events, test.events).unwrap();
    let (worker, id, address, token) = start_conversation_worker(&replay, &events);
    let reply = HttpObservation {
        method: "GET".into(),
        path: "/conversation".into(),
        request: [("Authorization".into(), format!("Bearer {token}"))].into(),
        ..Default::default()
    }
    .request(address);
    assert_eq!(reply.status, 200);
    let page = conversation_page(reply.body);
    assert_eq!(page, test.page);
    assert_eq!(
        db_value(&mut db, &test.query.replace("id=?", &format!("id='{id}'"))),
        test.state
    );
    drop(worker);
    replay.check_budget(name);
}

fn conversation_page(body: Vec<u8>) -> Vec<serde_json::Value> {
    use sha2::{Digest, Sha256};
    String::from_utf8(body)
        .unwrap()
        .lines()
        .map(|line| {
            let mut event = serde_json::from_str::<serde_json::Value>(line).unwrap();
            if event["kind"] == "agent_configuration" {
                event.as_object_mut().unwrap().remove("ts");
            }
            if let Some(text) = event["payload"]["description"]
                .as_str()
                .filter(|text| text.len() > 64 << 10)
            {
                let digest: String = Sha256::digest(text)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                event["payload"]["description"] = format!("sha256:{digest}").into();
            }
            event
        })
        .collect()
}

fn replay_worker_conversation(file: &str, events: &[u8]) {
    use super::{db::*, fs, http::HttpObservation, Deserialize};
    use base64::prelude::*;

    #[derive(Deserialize)]
    struct Step {
        #[serde(flatten)]
        http: HttpObservation,
        page: Option<Vec<serde_json::Value>>,
    }
    let name = "TestRustWorkerConversationGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = init_db(&replay, &library);
    sql(&mut db, "UPDATE local_node SET node_id='fixture-cancel-node' WHERE id=1; INSERT INTO users(email,role,incarnation) VALUES('owner@example.com','owner','owner-fixture')");
    drop(db);
    let path = replay.root().join("acp.jsonl");
    fs::write(&path, events).unwrap();
    let (worker, _, address, token) = start_conversation_worker(&replay, &path);
    for mut step in recording::<Step>(name, file) {
        step.http
            .request
            .insert("Authorization".into(), format!("Bearer {token}"));
        let reply = step.http.request(address);
        let label = format!("{} {}", step.http.method, step.http.path);
        assert_eq!(reply.status, step.http.status, "{label}");
        if let Some(page) = step.page {
            assert_eq!(conversation_page(reply.body), page, "{label}");
        } else if !step.http.body_b64.is_empty() {
            assert_eq!(
                BASE64_STANDARD.encode(reply.body),
                step.http.body_b64,
                "{label}"
            );
        } else {
            let got = String::from_utf8(reply.body).unwrap();
            let want = step.http.body.unwrap().remove(0);
            let json = |text: &str| serde_json::from_str::<serde_json::Value>(text);
            match (json(&got), json(&want)) {
                (Ok(got), Ok(want)) => assert_eq!(got, want, "{label}"),
                _ => assert_eq!(got, want, "{label}"),
            }
        }
    }
    drop(worker);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_conversation() {
    replay_worker_conversation(
        "conversation.json",
        include_bytes!("../../../../testdata/acp/full.jsonl"),
    );
}

#[test]
fn recorded_worker_conversation_eviction() {
    use super::json;
    let payload = "x".repeat(900 << 10);
    let mut events = String::new();
    for seq in 1..=6 {
        use std::fmt::Write;
        writeln!(
            events,
            "{}",
            json!({"seq": seq,"ts":10,"kind":"notice","payload":{"description":payload}})
        )
        .unwrap();
    }
    replay_worker_conversation("eviction.json", events.as_bytes());
}

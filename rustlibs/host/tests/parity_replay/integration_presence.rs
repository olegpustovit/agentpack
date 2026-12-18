use super::super::{Deserialize, Duration, Instant, Replay, fs, recording};
use super::integration_service::{Process, managed};
use super::mesh::FakeServer;
use super::{await_state, gateway_db, peer_http, pin_home, sql};
use nix::sys::signal::Signal;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const NAME: &str = "TestRustLaunchPresenceGoParity";

#[derive(Deserialize)]
struct Launch {
    script: String,
    manifest: String,
    row: Value,
}

#[derive(Deserialize)]
struct WorkerReply {
    method: String,
    path: String,
    auth: bool,
    origin: bool,
    status: u16,
    body: String,
    content_type: String,
}

#[derive(Deserialize)]
struct Presence {
    id: String,
    address: SocketAddr,
    secret: String,
}

fn await_presence(home: &Path) -> (PathBuf, Presence) {
    let sessions = home.join("network/sessions");
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Ok(entries) = fs::read_dir(&sessions) {
            for entry in entries.flatten() {
                let worker = entry.path().join("worker.json");
                if let Some(presence) = fs::read(&worker)
                    .ok()
                    .and_then(|raw| serde_json::from_slice(&raw).ok())
                {
                    return (worker, presence);
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "launch presence was never registered"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pinned_launch() -> Option<Replay> {
    let mut replay = Replay::new();
    replay.home = replay.root().canonicalize().unwrap().join("state");
    pin_home(&replay.home, "pm")?;
    pin_home(&replay.home, "harness_claude")?;
    Some(replay)
}

fn launch(replay: &Replay, want: &Launch) -> (Process, PathBuf) {
    let root = replay.home.parent().unwrap();
    let workspace = root.join("project");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("agentpack.toml"), &want.manifest).unwrap();
    let fake = root.join("claude");
    fs::write(&fake, &want.script).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = replay.command();
    command
        .env("CLAUDE_CODE_PATH", fake)
        .args(["claude", "--workspace"])
        .arg(&workspace);
    (Process::start(command), workspace)
}

#[test]
fn recorded_integration_launch_presence_signal() {
    let Some(replay) = pinned_launch() else {
        return;
    };
    let network = replay.home.join("network");
    fs::create_dir_all(&network).unwrap();
    let secret = "a".repeat(64);
    let authorization = format!("Bearer {secret}");
    let (events, received) = std::sync::mpsc::channel();
    let (_gateway, address) = FakeServer::tcp(move |request| {
        assert!(request.headers().iter().any(|header| {
            header.field.equiv("Authorization") && header.value.as_str() == authorization.as_str()
        }));
        let event = (
            request.method().as_str().to_owned(),
            request.url().to_owned(),
        );
        request.respond(tiny_http::Response::empty(200)).unwrap();
        events.send(event).unwrap();
    });
    let node = network.join("node.json");
    fs::write(
        &node,
        json!({"address":address.to_string(), "secret":secret}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o600)).unwrap();
    let want = recording::<Launch>(NAME, "launch.json").pop().unwrap();
    let (launcher, workspace) = launch(&replay, &want);
    let (method, path) = received.recv_timeout(Duration::from_millis(1500)).unwrap();
    assert_eq!(method, "POST");
    let id = path
        .strip_prefix("/api/local/sessions/")
        .unwrap()
        .strip_suffix("/presence")
        .unwrap();
    assert!(
        id.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    );
    let record = network.join("sessions").join(id).join("worker.json");
    assert!(record.is_file());
    launcher.signal(Signal::SIGTERM);
    assert_eq!(
        received.recv_timeout(Duration::from_secs(1)).unwrap(),
        ("DELETE".into(), path)
    );
    assert!(!launcher.finish().status.success());
    assert!(!record.exists());
    assert!(!workspace.join("pack.lock").exists());
    replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_presence_stop() {
    let Some(replay) = pinned_launch() else {
        return;
    };
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    sql(
        &mut db,
        "UPDATE local_node SET node_id='presence-node' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','presence-node'); INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','owner-fixture');",
    );
    let (gateway, node) = managed(&replay);
    assert_eq!(
        peer_http("GET", "/healthz", json!({}), "")
            .request(node.address)
            .status,
        200
    );
    let want = recording::<Launch>(NAME, "launch.json").pop().unwrap();
    let (launcher, workspace) = launch(&replay, &want);
    let (record, worker) = await_presence(&replay.home);
    assert!(worker.address.ip().is_loopback());
    assert!(
        worker
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    );
    for want in recording::<WorkerReply>(NAME, "worker.json") {
        // The listener serves requests only after the gateway commits registration.
        if want.method == "POST" && want.path == "/stop" {
            assert_eq!(
                super::db_value(
                    &mut db,
                    &format!(
                        "SELECT json(count(*)) FROM sessions WHERE id='{}' AND ended_at=0",
                        worker.id
                    ),
                ),
                json!(1)
            );
        }
        let mut headers = json!({});
        if want.auth {
            headers["Authorization"] = json!(format!("Bearer {}", worker.secret));
        }
        if want.origin {
            headers["Origin"] = json!("$ORIGIN");
        }
        let reply = peer_http(&want.method, &want.path, headers, "").request(worker.address);
        assert_eq!(reply.status, want.status, "{} {}", want.method, want.path);
        assert_eq!(reply.body, want.body.as_bytes());
        assert_eq!(reply.header("content-type"), want.content_type);
    }
    assert!(!launcher.finish().status.success());
    await_state(
        &mut db,
        &format!(
            "SELECT json(ended_at>0) FROM sessions WHERE id='{}'",
            worker.id
        ),
        &json!(1),
    );
    assert!(!record.exists());
    assert!(!workspace.join("pack.lock").exists());
    let reply = peer_http(
        "GET",
        &format!("/api/sessions/{}", worker.id),
        json!({"Authorization":format!("Bearer {}", node.secret)}),
        "",
    )
    .request(node.address);
    assert_eq!(reply.status, 200);
    let mut row: Value = serde_json::from_slice(&reply.body).unwrap();
    for key in [
        "id",
        "started_at",
        "last_used",
        "ended_at",
        "folder_id",
        "last_event_at",
    ] {
        row.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(
        row["started_by"]["node"],
        json!(hostname::get().unwrap().to_string_lossy())
    );
    row["started_by"]["node"] = json!("$HOSTNAME");
    let actual: Value = serde_json::from_str(
        &row.to_string()
            .replace(workspace.to_str().unwrap(), "$WORKSPACE"),
    )
    .unwrap();
    assert_eq!(actual, want.row);
    drop(gateway);
    replay.check_budget(NAME);
}

use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::{managed, Process};
use super::{await_state, gateway_db, peer_http, pin_home, sql};
use nix::sys::signal::Signal;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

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
                if let Ok(raw) = fs::read(&worker) {
                    return (worker, serde_json::from_slice(&raw).unwrap());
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

#[test]
fn recorded_integration_launch_presence_stop() {
    replay(false);
}

#[test]
fn recorded_integration_launch_presence_signal() {
    replay(true);
}

fn replay(signal: bool) {
    let name = "TestRustLaunchPresenceGoParity";
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("state");
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_claude") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    sql(&mut db, "UPDATE local_node SET node_id='presence-node' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','presence-node'); INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','owner-fixture');");
    let (gateway, node) = managed(&replay);
    let want = recording::<Launch>(name, "launch.json").pop().unwrap();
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
    let launcher = Process::start(command);
    let (record, worker) = await_presence(&replay.home);
    assert!(worker.address.ip().is_loopback());
    assert!(worker
        .id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if signal {
        launcher.signal(Signal::SIGTERM);
    } else {
        // The gateway reads worker.json while registering presence.
        await_state(
            &mut db,
            &format!("SELECT json(count(*)) FROM sessions WHERE id='{}' AND ended_at=0", worker.id),
            &json!(1),
        );
        for want in recording::<WorkerReply>(name, "worker.json") {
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
    if !signal {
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
    }
    drop(gateway);
    replay.check_budget(name);
}

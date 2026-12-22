use super::super::{http::serve_with_startup_timeout, recording, Deserialize, Duration, Replay};
use super::pin_home;
use super::{
    await_state, await_state_until, db_value, gateway_db, mesh, peer_http, seed_mesh_owner, serve,
    sql,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use tiny_http::Response;

#[derive(Deserialize)]
pub(super) struct OriginRecording {
    origin: String,
    pub(super) index: Value,
    pub(super) page: Value,
}

impl OriginRecording {
    pub(super) fn serve(&self, request: tiny_http::Request) {
        if !request.url().starts_with("/api/sync/log?") {
            return mesh::discovery(request);
        }
        let (_, query) = request.url().split_once('?').unwrap();
        let args: std::collections::BTreeMap<_, _> =
            url::form_urlencoded::parse(query.as_bytes()).collect();
        assert_eq!(args["schema"], self.index["schema"].to_string());
        let body = if let Some(origin) = args.get("origin") {
            assert_eq!(origin, &self.origin);
            let after = args["after"].parse::<i64>().unwrap();
            if after == 0 {
                self.page.clone()
            } else {
                assert_eq!(after, self.page["next"]);
                let mut page = self.page.clone();
                page.as_object_mut().unwrap().remove("changes");
                page
            }
        } else {
            self.index.clone()
        };
        let _ = request.respond(Response::from_string(body.to_string()));
    }
}

pub(super) fn browser(
    method: &str,
    path: &str,
    input: &str,
    address: SocketAddr,
    expected: u16,
) -> Vec<u8> {
    let reply = peer_http(
        method,
        path,
        json!({"Origin":"$ORIGIN","Cookie":"agentpack_session=viewer"}),
        input,
    )
    .request(address);
    assert_eq!(
        reply.status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&reply.body)
    );
    reply.body
}

#[test]
fn native_machines_lists_only_removed_peers() {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(&mut db, "INSERT INTO registry_peers(node_id,mesh,removed) VALUES ('removed',0,1),('current',1,0)");
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_server, address) = serve(command);
    let listing = browser("GET", "/api/library/replication/removed-peers", "", address, 200);
    assert_eq!(serde_json::from_slice::<Value>(&listing).unwrap(), json!([{
        "id":"removed", "name":"removed", "online":false,
    }]));
}

#[test]
fn recorded_gateway_replication() {
    let name = "TestRustReplicationGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "INSERT INTO agent_credentials(key,value) VALUES ('fixture',json_object('rev',2));
        INSERT INTO mesh_settings(key,value) VALUES ('from-rust','ok')",
    );
    let log = recording::<OriginRecording>(name, "origin.json")
        .pop()
        .unwrap();
    let schema = log.index["schema"].as_i64().unwrap();
    let (peer, address) = mesh::FakeServer::tcp(move |request| log.serve(request));
    let mesh = mesh::Mesh::new(address);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    browser("GET", "/api/sync/log?schema=0", "", address, 403);
    let sync = r#"{"peer":"go-node"}"#;
    let sync_path = "/api/library/replication/sync";
    let peers = "/api/library/replication/peers";
    let enrolled = "SELECT json(count(*)) FROM registry_peers WHERE node_id='go-node' AND mesh=1 AND removed=0";
    await_state(&mut db, enrolled, &json!(1));
    browser("POST", sync_path, sync, address, 200);
    let state = "SELECT coalesce((SELECT json_array(name,(SELECT value FROM mesh_settings WHERE key='from-rust'),(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='fixture')) FROM sessions WHERE id='replicated'),'null')";
    let want = json!(recording::<Value>(name, "state.json"));
    let mut incoming = want.clone();
    incoming[0] = json!("go");
    await_state(&mut db, state, &incoming);
    sql(
        &mut db,
        "UPDATE sessions SET name='shared' WHERE id='replicated'",
    );
    assert_eq!(db_value(&mut db, state), want);
    mesh.ready();
    let primary = mesh.inbound;
    let origin = db_value(
        &mut db,
        "SELECT json_quote(lower(hex(site))) FROM sync_meta",
    );
    let path = format!(
        "/api/sync/log?schema={schema}&origin={}&after=0&max_bytes=2",
        origin.as_str().unwrap()
    );
    // A read with no acknowledgement must finish even while another connection holds the writer.
    sql(&mut db, "BEGIN IMMEDIATE");
    let started = std::time::Instant::now();
    let envelope = peer_http("GET", &path, json!({}), "").request(primary);
    eprintln!("sync page during writer lock: {:?}", started.elapsed());
    sql(&mut db, "ROLLBACK");
    assert_eq!(envelope.status, 200);
    let envelope: Value = serde_json::from_slice(&envelope.body).unwrap();
    let transfer = &envelope["transfer"];
    let id = transfer["id"].as_str().unwrap();
    let path = format!("/api/sync/log?schema={schema}&transfer={id}&offset=0");
    let part = peer_http("GET", &path, json!({}), "").request(primary);
    assert_eq!(part.status, 200);
    let part: Value = serde_json::from_slice(&part.body).unwrap();
    assert_eq!(part["transfer"], *transfer);
    assert_eq!(part["offset"], transfer["size"]);
    let bytes = STANDARD.decode(part["data"].as_str().unwrap()).unwrap();
    assert_eq!(json!(bytes.len()), transfer["size"]);
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(json!(digest), transfer["sha256"]);
    assert!(!serde_json::from_slice::<Vec<Value>>(&bytes)
        .unwrap()
        .is_empty());
    let reader = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(1)))
            .build(),
    );
    let mut stream = reader
        .get(format!("http://{primary}/api/sync/events"))
        .call()
        .unwrap();
    let expected = recording::<String>(name, "sse.json");
    assert_eq!(stream.headers()["Content-Type"], expected[1]);
    let mut first = String::new();
    BufReader::new(stream.body_mut().as_reader())
        .read_line(&mut first)
        .unwrap();
    assert_eq!(first, expected[0]);
    drop(stream);

    let listing = browser("GET", peers, "", address, 200);
    assert!(String::from_utf8(listing).unwrap().contains("go-node"));
    browser("DELETE", &format!("{peers}/go-node"), "", address, 200);
    browser("POST", sync_path, sync, address, 400);
    browser("POST", peers, sync, address, 200);
    sql(
        &mut db,
        "INSERT INTO mesh_settings(key,value) VALUES ('main_node','rust-node'),('main_epoch','7')",
    );
    for (input, status) in [
        ("{}", 400),
        (r#"{"epoch":6}"#, 409),
        (r#"{"epoch":7}"#, 200),
    ] {
        let reply = peer_http(
            "POST",
            "/api/sync/main/release",
            json!({"Content-Type":"application/json"}),
            input,
        )
        .request(primary);
        assert_eq!(reply.status, status);
    }
    assert_eq!(
        db_value(
            &mut db,
            "SELECT json(count(*)) FROM main_release WHERE epoch=7"
        ),
        json!(1)
    );
    drop((server, mesh, peer));
    replay.check_budget(name);
}

#[test]
fn recorded_gateway_auto_resume_waits_for_main() {
    replay_auto_resume(false);
}

#[test]
fn recorded_gateway_auto_resume_after_main() {
    replay_auto_resume(true);
}

fn replay_auto_resume(main_online: bool) {
    use std::{fs, os::unix::fs::MetadataExt};
    let name = "TestRustAutoResumeFromMainGoParity";
    let mut replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let checkout = replay.root().join("project");
    fs::create_dir(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let fixture = replay.root().join("reply.jsonl");
    fs::write(
        &fixture,
        json!({"seq":1,"ts":1000,"kind":"agent_message_chunk","payload":{"text":{"text":"reply"}}})
            .to_string()
            + "\n",
    )
    .unwrap();
    let id = "session-77777777777777777777777777777777";
    let started: u128 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = fs::metadata(&checkout).unwrap().ino();
    let main = if main_online {
        "go-node"
    } else {
        "offline-main"
    };
    sql(
        &mut db,
        &format!(
            "INSERT INTO registry_peers(node_id,mesh) VALUES ('go-node',1);
             INSERT INTO mesh_settings(key,value) VALUES ('main_node','{main}');"
        ),
    );
    let interrupted = format!(
        r#"INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,agent_session_id,conversation_state,started_by,ended_at,last_seq)
        VALUES ('{id}','rust-node','{}','{folder:x}','codex','default','acp','test-session','working','{{"kind":"browser","incarnation":"mesh-owner","user":"owner@example.com"}}',{started},1);
        INSERT INTO conversation_events(session_id,seq,body) VALUES ('{id}',1,'{{"seq":1,"kind":"prompt","payload":{{"text":{{"text":"Interrupted"}}}}}}')"#,
        checkout.display(),
    );
    if !main_online {
        sql(&mut db, &interrupted);
    }
    let log = recording::<OriginRecording>(name, "origin.json")
        .pop()
        .unwrap();
    let expected = recording::<Value>(name, "resume.json");
    let (peer, remote) = mesh::FakeServer::tcp(move |request| log.serve(request));
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", fixture)
        .env("AGENTPACK_TEST_REAP_INTERVAL", "20ms")
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let setup_timeout = Duration::from_secs(3);
    let setup_deadline = std::time::Instant::now() + setup_timeout;
    let (server, address) = serve_with_startup_timeout(command, setup_timeout);
    let workers = crate::worker::StopWorkers(&replay.home);
    browser(
        "POST",
        "/api/library/replication/sync",
        r#"{"peer":"go-node"}"#,
        address,
        200,
    );
    await_state_until(
        &mut db,
        "SELECT json(count(*)) FROM mesh_settings WHERE key='fixture-auto-resume-pull'",
        &json!(1),
        setup_deadline,
    );
    // Measure the resume behavior after the recorded Main pull is visible.
    replay.started = std::time::Instant::now();
    if main_online {
        sql(&mut db, &interrupted);
        await_state_until(
            &mut db,
            &format!(
                "SELECT json_array(ended_at,conversation_state) FROM sessions WHERE id='{id}'"
            ),
            &json!(&expected[1..]),
            replay.started + Duration::from_millis(1850),
        );
    } else {
        let path = format!("/api/sessions/{id}");
        let row: Value = serde_json::from_slice(&browser("GET", &path, "", address, 200)).unwrap();
        assert_eq!(row["resume_pending"], expected[0]);
    }
    replay.check_budget(name);
    if main_online {
        // The resumed turn can become idle before the worker publishes its stop address.
        let record = replay
            .home
            .join("network/sessions")
            .join(id)
            .join("worker.json");
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while !record.is_file() {
            assert!(
                std::time::Instant::now() < deadline,
                "fixture worker did not publish its stop address"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    drop((workers, server, mesh, peer));
}

pub(super) struct WorkerCleanup(pub(super) std::path::PathBuf);

impl Drop for WorkerCleanup {
    fn drop(&mut self) {
        let Ok(data) = std::fs::read(&self.0) else {
            return;
        };
        let Ok(record) = serde_json::from_slice::<Value>(&data) else {
            return;
        };
        let Some(address) = record["address"]
            .as_str()
            .and_then(|v| v.parse::<SocketAddr>().ok())
            .filter(|a| a.ip().is_loopback())
        else {
            return;
        };
        let Some(secret) = record["secret"].as_str() else {
            return;
        };
        let client = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_millis(200)))
                .build(),
        );
        let stop = client
            .post(format!("http://{address}/stop"))
            .header("Authorization", format!("Bearer {secret}"))
            .send_empty();
        if !std::thread::panicking() {
            stop.unwrap();
        }
    }
}

#[test]
fn recorded_gateway_replication_relay() {
    let name = "TestRustReplicationGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(&mut db,"UPDATE local_node SET node_id='fresh-replica'; INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)");
    let pages = recording::<OriginRecording>(name, "relay.json");
    let (peer, remote) = mesh::FakeServer::tcp(move |request| {
        let origin = request.url().split_once('?').and_then(|(_, query)| {
            url::form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "origin").then(|| value.into_owned()))
        });
        let page = origin.as_deref().map_or(&pages[0], |origin| {
            pages.iter().find(|page| page.origin == origin).unwrap()
        });
        page.serve(request);
    });
    let mesh = mesh::Mesh::with_ids(remote, "fresh-replica", "go-node");
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let sync = r#"{"peer":"go-node"}"#;
    let path = "/api/library/replication/sync";
    browser("POST", path, sync, address, 200);
    let query = "SELECT coalesce((SELECT json_array(name,(SELECT value FROM mesh_settings WHERE key='from-rust'),(SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='fixture')) FROM sessions WHERE id='replicated'),'null')";
    let expected = json!(recording::<Value>(name, "state.json"));
    await_state(&mut db, query, &expected);
    let cursors = "SELECT json(count(*)) FROM peer_positions WHERE lower(hex(origin)) IN ('42424242424242424242424242424242','51515151515151515151515151515151')";
    assert_eq!(db_value(&mut db, cursors), json!(2));
    browser("POST", path, sync, address, 200);
    assert_eq!(db_value(&mut db, query), expected);
    assert_eq!(db_value(&mut db, cursors), json!(2));
    drop((server, mesh, peer));
    replay.check_budget("replication relay");
}

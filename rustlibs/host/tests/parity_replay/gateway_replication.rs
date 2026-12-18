use super::super::{recording, Deserialize, Duration, Replay};
use super::pin_home;
use super::{await_state, db_value, gateway_db, mesh, peer_http, seed_mesh_owner, serve, sql};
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
    page: Value,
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
    let envelope = peer_http("GET", &path, json!({}), "").request(primary);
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

    // Pull both origins through the Rust relay, into two independent replica databases.
    let replicate = |id: &str| {
        let replica = Replay::new();
        let library = pin_home(&replica.home, "db").unwrap();
        let mut receiver = gateway_db(&replica, &library);
        seed_mesh_owner(&mut receiver);
        sql(&mut receiver, &format!("UPDATE local_node SET node_id='{id}'; INSERT INTO registry_peers(node_id,mesh) VALUES('rust-node',1)"));
        let (relay, address) = mesh::FakeServer::tcp(move |request| {
            if request.url().starts_with("/api/sync/log?") {
                let result = peer_http("GET", request.url(), json!({}), "").request(primary);
                let _ = request
                    .respond(Response::from_data(result.body).with_status_code(result.status));
            } else if request.url() == "/peer" {
                let _ = request.respond(Response::from_string(
                    r#"{"id":"rust-node","claimed":true}"#,
                ));
            } else {
                let _ = request.respond(Response::empty(404));
            }
        });
        let topology = mesh::Mesh::with_ids(address, id, "rust-node");
        let mut command = replica.command();
        topology.configure(&mut command);
        command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        let (replica_host, address) = serve(command);
        browser("POST", sync_path, r#"{"peer":"rust-node"}"#, address, 200);
        await_state(&mut receiver, state, &want);
        browser("POST", sync_path, r#"{"peer":"rust-node"}"#, address, 200);
        assert_eq!(db_value(&mut receiver, state), want);
        drop((replica_host, topology, relay));
    };
    std::thread::scope(|scope| {
        scope.spawn(|| replicate("replica-one"));
        scope.spawn(|| replicate("replica-two"));
    });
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
fn recorded_gateway_auto_resume() {
    use std::{fs, os::unix::fs::MetadataExt};
    let name = "TestRustAutoResumeFromMainGoParity";
    let replay = Replay::new();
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
            + "
",
    )
    .unwrap();
    let id = "session-77777777777777777777777777777777";
    let started: u128 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let folder = fs::metadata(&checkout).unwrap().ino();
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO registry_peers(node_id,mesh) VALUES ('go-node',1);
        INSERT INTO mesh_settings(key,value) VALUES ('main_node','offline-main');
        INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,agent_session_id,conversation_state,started_by,ended_at,last_seq)
        VALUES ('{id}','rust-node','{}','{folder:x}','codex','default','acp','test-session','working','{{"kind":"browser","incarnation":"mesh-owner","user":"owner@example.com"}}',{started},1);
        INSERT INTO conversation_events(session_id,seq,body) VALUES ('{id}',1,'{{"seq":1,"kind":"prompt","payload":{{"text":{{"text":"Interrupted"}}}}}}')"#,
            checkout.display()
        ),
    );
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
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let worker = WorkerCleanup(
        replay
            .home
            .join("network/sessions")
            .join(id)
            .join("worker.json"),
    );
    let (server, address) = serve(command);
    browser(
        "POST",
        "/api/library/replication/sync",
        r#"{"peer":"go-node"}"#,
        address,
        200,
    );
    await_state(
        &mut db,
        "SELECT json(count(*)) FROM mesh_settings WHERE key='fixture-auto-resume-pull'",
        &json!(1),
    );
    let path = format!("/api/sessions/{id}");
    let row: Value = serde_json::from_slice(&browser("GET", &path, "", address, 200)).unwrap();
    assert_eq!(row["resume_pending"], expected[0]);
    sql(
        &mut db,
        "UPDATE mesh_settings SET value='go-node' WHERE key='main_node'",
    );
    await_state(
        &mut db,
        &format!("SELECT json_array(ended_at,conversation_state) FROM sessions WHERE id='{id}'"),
        &json!(&expected[1..]),
    );
    drop((server, worker, mesh, peer));
    replay.check_budget(name);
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

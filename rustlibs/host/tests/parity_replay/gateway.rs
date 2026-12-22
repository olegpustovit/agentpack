use super::{db::*, http::serve, libraries, recording, Duration, Path, Replay};
use serde_json::{json, Value};

#[cfg(unix)]
#[path = "gateway_build.rs"]
mod build;
#[cfg(unix)]
#[path = "gateway_events.rs"]
mod events;
#[cfg(unix)]
#[path = "gateway_github.rs"]
mod github;
#[cfg(unix)]
#[path = "gateway_library.rs"]
mod library;
#[cfg(unix)]
#[path = "gateway_mesh.rs"]
mod mesh;
#[cfg(unix)]
#[path = "conversation_secrets.rs"]
mod conversation_secrets;
#[cfg(unix)]
#[path = "gateway_moves.rs"]
mod moves;
#[cfg(unix)]
#[path = "gateway_oauth.rs"]
mod oauth;
#[path = "gateway_pin.rs"]
mod pin;
#[cfg(windows)]
#[path = "integration_windows_gateway.rs"]
mod integration_windows_gateway;
#[cfg(windows)]
#[path = "integration_windows_launch.rs"]
mod integration_windows_launch;
use pin::pin_home;
#[cfg(unix)]
#[path = "gateway_mesh_cases.rs"]
mod mesh_cases;
#[cfg(unix)]
#[path = "integration_mcp.rs"]
mod integration_mcp;
#[cfg(unix)]
#[path = "integration_mcp_exec.rs"]
mod integration_mcp_exec;
#[cfg(unix)]
#[path = "integration_credentials.rs"]
mod integration_credentials;
#[cfg(unix)]
#[path = "integration_mcp_code.rs"]
mod integration_mcp_code;
#[cfg(unix)]
#[path = "integration_mcp_start.rs"]
mod integration_mcp_start;
#[cfg(unix)]
#[path = "integration_mcp_worker.rs"]
mod integration_mcp_worker;
#[cfg(unix)]
#[path = "integration_cli.rs"]
mod integration_cli;
#[cfg(unix)]
#[path = "integration_checkout.rs"]
mod integration_checkout;
#[cfg(unix)]
#[path = "integration_entrypoint.rs"]
mod integration_entrypoint;
#[cfg(unix)]
#[path = "integration_update.rs"]
mod integration_update;
#[cfg(unix)]
#[path = "integration_worktrees.rs"]
mod integration_worktrees;
#[cfg(unix)]
#[path = "integration_mesh_settings.rs"]
mod integration_mesh_settings;
#[cfg(unix)]
#[path = "integration_library.rs"]
mod integration_library;
#[cfg(unix)]
#[path = "integration_projects.rs"]
mod integration_projects;
#[cfg(unix)]
#[path = "integration_project_cutover.rs"]
mod integration_project_cutover;
#[cfg(unix)]
#[path = "integration_library_upgrade.rs"]
mod integration_library_upgrade;
#[cfg(unix)]
#[path = "integration_push.rs"]
mod integration_push;
#[cfg(unix)]
#[path = "integration_accounts.rs"]
mod integration_accounts;
#[cfg(unix)]
#[path = "integration_service.rs"]
mod integration_service;
#[cfg(unix)]
#[path = "integration_presence.rs"]
mod integration_presence;
#[cfg(target_os = "macos")]
#[path = "integration_launchd.rs"]
mod integration_launchd;
#[cfg(unix)]
#[path = "integration_launch.rs"]
mod integration_launch;
#[cfg(target_os = "linux")]
#[path = "integration_systemd.rs"]
mod integration_systemd;
#[cfg(unix)]
#[path = "integration_staging.rs"]
mod integration_staging;
#[cfg(unix)]
#[path = "integration_frozen_sync.rs"]
mod integration_frozen_sync;
#[cfg(unix)]
#[path = "integration_harness_controls.rs"]
mod integration_harness_controls;
#[cfg(unix)]
#[path = "gateway_replication.rs"]
mod replication;
#[cfg(unix)]
#[path = "gateway_rolling.rs"]
mod rolling;

#[cfg(unix)]
fn restore_gateway_schema(home: &Path) -> std::path::PathBuf {
    use std::{fs, os::unix::fs::OpenOptionsExt};

    // Regenerate with a pinned host's `state init` in an empty home, then gzip -n state.db.
    let schema = include_bytes!(
        "../../../../testdata/parity/TestRustMoveSourceGoParity/fresh-state-v75.db.gz"
    );
    let path = home.join("state.db");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    std::io::copy(
        &mut flate2::read::GzDecoder::new(schema.as_slice()),
        &mut file,
    )
    .unwrap();
    path
}

#[cfg(unix)]
fn snapshot_gateway_db(replay: &Replay, library: &Path) -> libraries::Handle {
    let mut db = open_db(library, &restore_gateway_schema(&replay.home));
    sql(&mut db, "PRAGMA synchronous=OFF");
    db
}

fn gateway_db(replay: &Replay, library: &Path) -> libraries::Handle {
    #[cfg(windows)]
    return init_db(replay, library);
    #[cfg(unix)]
    {
        use std::{fs, os::unix::fs::OpenOptionsExt};
        let path = replay.home.join("state.db");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let mut db = open_db(library, &path);
        sql(
            &mut db,
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=OFF",
        );
        // The DB bootstrap ABI installs the canonical schema and capture triggers.
        let (status, [error]) = db.invoke::<1>(39, &[b""], 64 * 1024).unwrap();
        assert_eq!(
            status,
            ap_abi::ERR_OK,
            "{}",
            String::from_utf8_lossy(&error)
        );
        db
    }
}

fn await_state(db: &mut libraries::Handle, query: &str, expected: &Value) {
    await_state_until(
        db,
        query,
        expected,
        std::time::Instant::now() + Duration::from_secs(1),
    );
}

fn await_state_until(
    db: &mut libraries::Handle,
    query: &str,
    expected: &Value,
    deadline: std::time::Instant,
) {
    loop {
        let current = db_value(db, query);
        if &current == expected {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{query}: {current}, expected {expected}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn recorded_gateway_legacy_history() {
    let name = "TestRustLegacyHistoryGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    sql(
        &mut db,
        r#"INSERT INTO local_node(id,node_id) VALUES(1,'rust-node') ON CONFLICT(id) DO UPDATE SET node_id='rust-node';
        INSERT INTO sessions(id,node_id,transport,ended_at,last_used,hidden,last_seq)
        VALUES ('session-old','rust-node','acp',42,51,1,1);
        INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-old',1,'{"seq":1,"kind":"prompt"}')"#,
    );
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, _) = serve(command);
    let expected = json!(recording::<Value>(name, "state.json"));
    await_state(
        &mut db,
        "SELECT json_array(hidden,closed_at) FROM sessions WHERE id='session-old'",
        &expected,
    );
    drop(server);
    replay.check_budget(name);
}

#[test]
fn recorded_gateway_archive() {
    let name = "TestRustArchiveGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    sql(&mut db, "INSERT INTO local_node(id,node_id) VALUES(1,'rust-node') ON CONFLICT(id) DO UPDATE SET node_id='rust-node';
        INSERT INTO mesh_settings(key,value) VALUES ('main_node','rust-node'),('archive_node','rust-node')");
    for (id, last, held, state) in [
        ("complete", 3, &[1, 3][..], "idle"),
        ("incomplete", 3, &[1][..], "idle"),
        ("working", 1, &[1][..], "working"),
        ("approval", 1, &[1][..], "needs_you"),
    ] {
        sql(&mut db, &format!("INSERT INTO sessions(id,node_id,transport,harness,last_seq,last_event_at,conversation_state)
            VALUES ('session-{id}','rust-node','acp','codex',{last},1749308800000000000,'{state}')"));
        for seq in held {
            let event = json!({"seq":seq,"ts":0,"kind":"agent_message_chunk","payload":{"text":{"text":"saved history"}}});
            sql(&mut db, &format!("INSERT INTO conversation_events(session_id,seq,body) VALUES ('session-{id}',{seq},'{event}')"));
        }
    }
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, _) = serve(command);
    let want: Vec<Value> = recording(name, "archive.json");
    await_state(&mut db, "SELECT json_object('complete',count(*),'held',(SELECT count(*) FROM conversation_events),'clocks',(SELECT count(*) FROM archive_event_clocks)) FROM sessions WHERE id='session-complete' AND archived_seq=3 AND archived_at>0", &want[0]);
    let mut archive = open_db(&library, &replay.home.join("archive.db"));
    assert_eq!(
        db_value(
            &mut archive,
            "SELECT body FROM conversation_events WHERE session_id='session-complete' AND seq=3"
        ),
        want[1]
    );
    drop(server);
    replay.check_budget(name);
}

#[cfg(unix)]
struct PeerRequest<'a> {
    method: &'a str,
    path: &'a str,
    headers: Value,
    input: &'a str,
}

#[cfg(unix)]
fn peer_http<'a>(
    method: &'a str,
    path: &'a str,
    headers: Value,
    input: &'a str,
) -> PeerRequest<'a> {
    PeerRequest {
        method,
        path,
        headers,
        input,
    }
}

#[cfg(unix)]
const PEER_REQUEST_BUDGET: Duration = Duration::from_millis(1500);

#[cfg(unix)]
impl PeerRequest<'_> {
    fn request(&self, address: std::net::SocketAddr) -> super::http::HttpReply {
        let client = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .http_status_as_error(false)
                .max_redirects(0)
                .timeout_global(Some(PEER_REQUEST_BUDGET))
                .build(),
        );
        let origin = format!("http://{address}");
        let mut builder = ureq::http::Request::builder()
            .method(self.method)
            .uri(format!("{origin}{}", self.path));
        for (name, value) in self.headers.as_object().unwrap() {
            builder = builder.header(name, value.as_str().unwrap().replace("$ORIGIN", &origin));
        }
        let mut response = client
            .run(builder.body(self.input.as_bytes()).unwrap())
            .unwrap_or_else(|error| panic!("{} {}: {error}", self.method, self.path));
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_str().unwrap().to_owned()))
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(32 << 20)
            .read_to_vec()
            .unwrap();
        super::http::HttpReply {
            status,
            headers,
            body,
        }
    }
}

#[cfg(unix)]
fn seed_mesh_owner(db: &mut libraries::Handle) {
    use sha2::{Digest, Sha256};
    let viewer: String = Sha256::digest(b"viewer")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    sql(db, &format!("INSERT INTO local_node(id,node_id) VALUES(1,'rust-node') ON CONFLICT(id) DO UPDATE SET node_id='rust-node';
        INSERT INTO users(email,role,incarnation) VALUES('owner@example.com','owner','mesh-owner');
        INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'{viewer}','owner@example.com',1,9000000000000)"));
}

#[cfg(unix)]
#[test]
fn native_archive_history_stays_readable_and_refuses_writes() {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else { return };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(&mut db, "INSERT INTO mesh_settings(key,value) VALUES('main_node','rust-node'),('archive_node','rust-node');
        INSERT INTO sessions(id,node_id,transport,harness,ended_at,closed_at,archived_at,last_seq)
        VALUES('archived-chat','rust-node','acp','claude',1,2,3,1)");
    let archive_path = replay.home.join("archive.db");
    std::fs::File::create(&archive_path).unwrap();
    let mut archive = open_db(&library, &archive_path);
    sql(&mut archive, r#"CREATE TABLE conversation_events(session_id TEXT NOT NULL, seq INTEGER NOT NULL,
        body TEXT NOT NULL, PRIMARY KEY(session_id,seq));
        INSERT INTO conversation_events VALUES('archived-chat',1,'{"seq":1,"kind":"prompt","payload":{"text":"Archived fixture message"}}');"#);
    drop(archive);

    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_server, address) = serve(command);
    let path = "/api/sessions/archived-chat/conversation";
    let history = replication::browser("GET", path, "", address, 200);
    let event: Value = serde_json::from_slice(&history).unwrap();
    assert_eq!(event["payload"]["text"], "Archived fixture message");
    for (path, body) in [
        ("/api/sessions/archived-chat/conversation/prompt", r#"{"text":"fixture"}"#),
        ("/api/sessions/archived-chat/resume", "{}"),
    ] {
        replication::browser("POST", path, body, address, 409);
    }
    assert_eq!(replication::browser("GET", path, "", address, 200), history);
}

#[cfg(unix)]
#[test]
fn recorded_gateway_content_locations() {
    use super::{fs, Deserialize};
    #[derive(Deserialize)]
    struct Cache {
        key: String,
        hash: String,
        locations: u64,
        statuses: [u16; 2],
        contents: String,
    }
    let name = "TestRustContentLocationsGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)",
    );
    let want = recording::<Cache>(name, "cache.json").pop().unwrap();
    let root = replay.home.join("cache").join(&want.key);
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("script"), &want.contents).unwrap();
    let verified = replay.home.join("verified");
    fs::create_dir_all(&verified).unwrap();
    fs::write(
        verified.join(format!("{}.json", want.key)),
        json!({"content_hash":want.hash,"metadata":"fixture"}).to_string(),
    )
    .unwrap();
    let (peer, address) = mesh::FakeServer::tcp(mesh::discovery);
    let mesh = mesh::Mesh::new(address);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, _) = serve(command);
    await_state(
        &mut db,
        &format!(
            "SELECT json(count(*)) FROM cache_locations WHERE cache_key='{}' AND content_hash='{}'",
            want.key, want.hash
        ),
        &json!(want.locations),
    );
    mesh.ready();
    let path = format!(
        "/api/cache/{}?{}",
        want.key,
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("hash", &want.hash)
            .finish()
    );
    let request = peer_http("GET", &path, json!({}), "");
    let reply = request.request(mesh.inbound);
    assert_eq!(reply.status, want.statuses[0]);
    let mut archive = tar::Archive::new(reply.body.as_slice());
    let mut entries = archive.entries().unwrap();
    let mut file = entries.next().unwrap().unwrap();
    assert_eq!(file.path().unwrap(), std::path::Path::new("script"));
    let mut contents = String::new();
    std::io::Read::read_to_string(&mut file, &mut contents).unwrap();
    assert_eq!(contents, want.contents);
    assert!(entries.next().is_none());
    fs::write(root.join("script"), "corrupt").unwrap();
    assert_eq!(request.request(mesh.inbound).status, want.statuses[1]);
    drop((server, mesh, peer));
    replay.check_budget(name);
}

#[cfg(unix)]
#[test]
fn recorded_gateway_crew_forward() {
    use std::sync::{Arc, Mutex};
    let name = "TestRustCrewForwardGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        r#"INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1);
        INSERT INTO crew_agents(id,account,spec) VALUES('lead','mesh-owner','{"retired_at":0,"rev":1}');
        INSERT INTO crew_threads(id,account,created_at,node_id,spec) VALUES('mesh-thread','mesh-owner',1700000000000,'go-node','{"lead":"lead","title":"before","archived_at":0,"rev":1}');
        INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('mesh-thread','lead','mesh-owner','{"active":true,"joined_seq":1,"rev":1}')"#,
    );
    let sequence = recording::<mesh::Exchange>(name, "peer.json");
    let want = recording::<Value>(name, "state.json");
    let pending = Arc::new(Mutex::new(std::collections::VecDeque::from(
        sequence.clone(),
    )));
    let peer_pending = pending.clone();
    let (peer, address) = mesh::FakeServer::tcp(move |request| {
        if request.url().starts_with("/api/crew/") {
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
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, browser) = serve(command);
    let title =
        "SELECT json_quote(json_extract(spec,'$.title')) FROM crew_threads WHERE id='mesh-thread'";
    for exchange in &sequence {
        let reply = peer_http(
            &exchange.method,
            &exchange.path,
            json!({"Origin":"$ORIGIN","Cookie":"agentpack_session=viewer"}),
            &exchange.input,
        )
        .request(browser);
        assert_eq!(reply.status, exchange.status);
        assert_eq!(reply.body, exchange.body.as_bytes());
        assert_eq!(db_value(&mut db, title), want[1]);
    }
    assert!(pending.lock().unwrap().is_empty());

    // Replay the Go peer's incoming request against the Rust owner, checking its actual state write.
    mesh.ready();
    sql(
        &mut db,
        "UPDATE crew_threads SET node_id='rust-node' WHERE id='mesh-thread'",
    );
    for exchange in &sequence {
        let reply = peer_http(
            &exchange.method,
            &exchange.path,
            json!(exchange.request),
            &exchange.input,
        )
        .request(mesh.inbound);
        assert_eq!(reply.status, exchange.status);
        let normalized = |body: &[u8]| {
            let mut value: Value = serde_json::from_slice(body).unwrap();
            if let Some(thread) = value.as_object_mut() {
                thread.remove("node_id");
                thread.remove("updated_at");
            }
            value
        };
        assert_eq!(
            normalized(&reply.body),
            normalized(exchange.body.as_bytes())
        );
        assert_eq!(db_value(&mut db, title), want[0]);
    }
    drop((server, mesh, peer));
    replay.check_budget(name);
}

#[cfg(unix)]
#[test]
fn recorded_gateway_mcp_peer_exec() {
    use super::fs;
    use std::sync::{Arc, Mutex};
    let name = "TestRustMCPPeerExecGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(
        &mut db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)",
    );
    let mut exchange = recording::<mesh::Exchange>(name, "peer.json")
        .pop()
        .unwrap();
    let expect_file = recording::<String>(name, "file.json").pop().unwrap();
    let checkout = replay.root().join("checkout");
    fs::create_dir(&checkout).unwrap();
    let mut input: Value = serde_json::from_str(&exchange.input).unwrap();
    assert_eq!(input["cwd"], "$CHECKOUT");
    let original_cwd = serde_json::to_string(&input["cwd"]).unwrap();
    exchange.input = exchange
        .input
        .replace(&original_cwd, &json!(checkout).to_string());
    input["cwd"] = json!(checkout);
    assert_eq!(
        serde_json::from_str::<Value>(&exchange.input).unwrap(),
        input
    );
    let pending = Arc::new(Mutex::new(Some(exchange.clone())));
    let inbound = pending.clone();
    let (peer, address) = mesh::FakeServer::tcp(move |request| {
        if request.url() == "/api/exec" {
            inbound.lock().unwrap().take().unwrap().respond(request);
        } else {
            mesh::discovery(request);
        }
    });
    let mesh = mesh::Mesh::new(address);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, browser) = serve(command);
    let outgoing = peer_http(&exchange.method, "/api/exec?node=go-node", json!({
        "Origin":"$ORIGIN", "Cookie":"agentpack_session=viewer", "Content-Type":"application/json"
    }), &exchange.input).request(browser);
    assert_eq!(outgoing.status, exchange.status);
    assert_eq!(outgoing.body, exchange.body.as_bytes());
    assert!(pending.lock().unwrap().is_none());
    let proof = checkout.join("proof");
    assert!(!proof.exists());
    mesh.ready();
    let incoming = peer_http(
        &exchange.method,
        &exchange.path,
        json!(exchange.request),
        &exchange.input,
    )
    .request(mesh.inbound);
    assert_eq!(incoming.status, exchange.status);
    assert_eq!(
        serde_json::from_slice::<Value>(&incoming.body).unwrap(),
        serde_json::from_str::<Value>(&exchange.body).unwrap()
    );
    assert_eq!(fs::read_to_string(proof).unwrap(), expect_file);
    drop((server, mesh, peer));
    replay.check_budget(name);
}

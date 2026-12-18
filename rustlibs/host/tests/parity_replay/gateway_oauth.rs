use super::super::{fs, recording, Duration, Replay};
use super::{db_value, gateway_db, mesh, peer_http, pin_home, seed_mesh_owner, serve, sql};
use serde_json::{json, Value};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Response};

#[test]
fn recorded_gateway_mcp_peer_oauth() {
    let name = "TestRustMCPPeerOAuthGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    sql(&mut db,"INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1); INSERT INTO mesh_settings(key,value) VALUES ('main_node','go-node')");
    let provider_recording = recording::<mesh::Exchange>(name, "provider.json");
    let initial_token = provider_recording
        .iter()
        .find(|exchange| exchange.path == "/token")
        .unwrap()
        .input
        .clone();
    let provider_pending = Arc::new(Mutex::new(std::collections::VecDeque::from(
        provider_recording,
    )));
    let pending = provider_pending.clone();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let renewable = count.clone();
    let (provider, upstream) = mesh::FakeServer::tcp(move |mut request| {
        let expected = pending
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected OAuth provider request");
        assert_eq!(request.url(), expected.path);
        assert_eq!(request.method().as_str(), expected.method);
        let mut input = String::new();
        request.as_reader().read_to_string(&mut input).unwrap();
        let mut body = expected.body;
        if expected.path == "/token" {
            let form = |s: &str| {
                url::form_urlencoded::parse(s.as_bytes())
                    .into_owned()
                    .collect::<std::collections::BTreeMap<_, _>>()
            };
            // Go and Rust can encode OAuth client authentication differently. The refresh grant itself must match.
            let want = form(&expected.input);
            let actual = form(&input);
            for field in ["grant_type", "refresh_token"] {
                assert_eq!(actual[field], want[field]);
            }
            renewable.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else {
            let auth = request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Authorization"))
                .map(|h| h.value.as_str());
            assert_eq!(
                auth == Some("Bearer fixture-new-access"),
                expected.request.contains_key("Authorization")
            );
            let mut actual: Value = serde_json::from_str(&input).unwrap();
            let expected: Value = serde_json::from_str(&expected.input).unwrap();
            if expected.get("id").is_some() {
                let id = actual["id"].clone();
                assert!(!id.is_null());
                actual["id"] = json!("$RPC_ID");
                body = body.replace(r#""$RPC_ID""#, &id.to_string());
            }
            assert_eq!(actual["method"], expected["method"]);
        }
        let _ = request.respond(
            Response::from_string(body)
                .with_status_code(expected.status)
                .with_header(Header::from_bytes("Content-Type", "application/json").unwrap()),
        );
    });
    let mut exchanges = recording::<mesh::Exchange>(name, "peer.json");
    let request_template = exchanges[0].clone();
    for exchange in &mut exchanges {
        exchange.body = exchange
            .body
            .replace("$CONNECT", &format!("http://{upstream}"))
            .replace(
                "$EXPIRY",
                &(chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now())
                    + chrono::Duration::hours(1))
                .to_rfc3339(),
            );
    }
    let peer_pending = Arc::new(Mutex::new(std::collections::VecDeque::from(exchanges)));
    let pending = peer_pending.clone();
    let mut go_renewed = false;
    let (peer, remote) = mesh::FakeServer::tcp(move |request| {
        if !request.url().ends_with("/refresh") {
            return mesh::discovery(request);
        }
        let expected = pending
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected delegation to Go Main");
        if !go_renewed {
            let http = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .proxy(None)
                    .timeout_global(Some(Duration::from_secs(1)))
                    .build(),
            );
            let reply = http
                .post(format!("http://{upstream}/token"))
                .header("Content-Type", "application/x-www-form-urlencoded")
                .send(initial_token.as_bytes())
                .unwrap();
            assert_eq!(reply.status(), 200);
            go_renewed = true;
        }
        expected.respond(request);
    });
    let mesh = mesh::Mesh::new(remote);
    for (id, delay) in [
        ("delegated", chrono::Duration::seconds(1)),
        ("takeover", chrono::Duration::hours(1)),
    ] {
        let expiry = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()) - delay;
        let state = json!({"status":"connected","generation":1,"renewer":"go-node","token":{"access_token":"fixture-old-access","refresh_token":"fixture-refresh","issued_at":(expiry-chrono::Duration::minutes(1)).to_rfc3339(),"expiry":expiry.to_rfc3339()}});
        let client = json!({"client_id":"fixture","token_url":format!("http://{upstream}/token")});
        let chat = format!("session-oauth-{id}");
        sql(
            &mut db,
            &format!(
                r#"INSERT INTO mcp_credentials(id,match,kind,account,client,state,created_node)
            VALUES('{id}','http://{upstream}/mcp','oauth','owner@example.com','{client}','{state}','go-node');
            INSERT INTO sessions(id,node_id,transport,directory,harness,mode,started_by,tools,code_mode)
            VALUES('{chat}','rust-node','acp','{}','claude','default','{{"kind":"browser","incarnation":"mesh-owner","user":"owner@example.com"}}',1,1)"#,
                replay.root().display()
            ),
        );
        let dir = replay.home.join("network/sessions").join(&chat);
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .unwrap();
        for (file, data) in [
            ("tools.token", format!("{chat}.fixture")),
            (
                "mcp-code-servers.json",
                json!({"remote":{"url":format!("http://{upstream}/mcp"),"credential":id}})
                    .to_string(),
            ),
        ] {
            let path = dir.join(file);
            fs::write(&path, data).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    for list in recording::<Value>(name, "lists.json") {
        let reply = peer_http("POST","/mcp",json!({"Content-Type":"application/json","Accept":"application/json, text/event-stream",
            "Authorization":format!("Bearer session-oauth-{}.fixture",list["credential"].as_str().unwrap())}),r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#).request(address);
        assert_eq!(json!(reply.status), list["status"]);
        let data: Value = serde_json::from_slice(&reply.body).unwrap();
        let visible = data["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| {
                tool["name"] == "execute"
                    && tool["description"]
                        .as_str()
                        .is_some_and(|s| s.contains("mcp__remote__ping"))
            });
        assert_eq!(json!(visible), list["listed"]);
    }
    let want = recording::<Value>(name, "state.json");
    assert_eq!(db_value(&mut db,"SELECT json_array(json_extract(state,'$.generation'),json_extract(state,'$.renewer')) FROM mcp_credentials WHERE id='takeover'"),want[1]);
    assert!(peer_pending.lock().unwrap().is_empty());
    assert!(provider_pending.lock().unwrap().is_empty());
    assert_eq!(
        json!(count.load(std::sync::atomic::Ordering::Relaxed)),
        want[3]
    );
    // The Rust receiver also accepts the observed Go request shape and returns the fresh grant
    // without rotating the token again after the local takeover.
    mesh.ready();
    let reply = peer_http(
        &request_template.method,
        "/api/mcp/credentials/takeover/refresh",
        json!(request_template.request),
        &request_template.input,
    )
    .request(mesh.inbound);
    assert_eq!(reply.status, request_template.status);
    let actual: Value = serde_json::from_slice(&reply.body).unwrap();
    let expected: Value = serde_json::from_str(&request_template.body).unwrap();
    for field in ["generation", "headers", "status", "kind"] {
        assert_eq!(actual[field], expected[field]);
    }
    assert_eq!(actual["generation"], want[0][0]);
    assert_eq!(
        json!(count.load(std::sync::atomic::Ordering::Relaxed)),
        want[3]
    );
    drop((server, mesh, peer, provider));
    replay.check_budget(name);
}

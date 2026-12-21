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

#[test]
fn oauth_authorize_signs_in_without_ui_bundle() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use sha2::{Digest, Sha256};

    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = super::super::db::init_db(&replay, &library);
    let password = "oauth test password";
    let hash = bcrypt::hash(password, 4).unwrap();
    sql(&mut db, &format!("INSERT INTO users(email,password_hash,role,incarnation) VALUES ('owner@example.com','{hash}','owner','oauth-owner')"));
    drop(db);
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("AGENTPACK_UI", replay.root().join("no-ui"));
    let (_server, address) = serve(command);
    let form = |pairs: &[(&str, &str)]| {
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs.iter().copied())
            .finish()
    };
    let post_form = |path: &str, body: &str, cookie: &str| {
        peer_http("POST", path, json!({"Origin":"$ORIGIN", "Content-Type":"application/x-www-form-urlencoded", "Cookie":cookie}), body).request(address)
    };
    let redirect = "http://127.0.0.1:12345/callback";
    let reply = peer_http(
        "POST",
        "/oauth/register",
        json!({"Content-Type":"application/json"}),
        &json!({"redirect_uris":[redirect]}).to_string(),
    )
    .request(address);
    assert_eq!(reply.status, 201);
    let registered: Value = serde_json::from_slice(&reply.body).unwrap();
    let client = registered["client_id"].as_str().unwrap();
    let verifier = "a".repeat(43);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let authorize = format!(
        "/oauth/authorize?{}",
        form(&[
            ("client_id", client),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("state", "fixture"),
        ])
    );
    let reply = peer_http("GET", &authorize, json!({}), "").request(address);
    assert_eq!(reply.status, 303);
    let login = reply.header("Location");
    assert!(login.starts_with("/login?return_to="));
    let page = peer_http("GET", login, json!({}), "").request(address);
    assert_eq!(page.status, 200);
    assert!(page.header("Content-Type").starts_with("text/html"));
    assert!(page
        .header("Content-Security-Policy")
        .contains("form-action 'self'"));
    assert!(String::from_utf8(page.body)
        .unwrap()
        .contains("name=\"password\""));
    let sign_in = |target, password| {
        form(&[
            ("return_to", target),
            ("email", "owner@example.com"),
            ("password", password),
        ])
    };
    assert_eq!(
        post_form("/login", &sign_in("//example.com/", password), "").status,
        400
    );
    assert_eq!(
        post_form(
            "/login",
            &sign_in(&authorize, "incorrect test password"),
            ""
        )
        .status,
        401
    );
    let reply = post_form("/login", &sign_in(&authorize, password), "");
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("Location"), authorize);
    let cookie = reply.header("Set-Cookie").split(';').next().unwrap();
    let consent = peer_http("GET", &authorize, json!({"Cookie":cookie}), "").request(address);
    assert_eq!(consent.status, 200);
    let html = String::from_utf8(consent.body).unwrap();
    let token = html
        .split_once("name=\"consent\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let reply = post_form(
        &authorize,
        &form(&[("consent", token), ("decision", "allow")]),
        cookie,
    );
    assert_eq!(reply.status, 303);
    let redirect_url = url::Url::parse(reply.header("Location")).unwrap();
    let code = redirect_url
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1;
    let reply = post_form(
        "/oauth/token",
        &form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", redirect),
            ("client_id", client),
            ("code_verifier", &verifier),
        ]),
        "",
    );
    assert_eq!(reply.status, 200);
    let payload: Value = serde_json::from_slice(&reply.body).unwrap();
    assert!(payload["access_token"].is_string());
}

#[test]
fn mcp_oauth_callback_returns_app_link_without_ui_bundle() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = super::super::db::init_db(&replay, &library);
    seed_mesh_owner(&mut db);
    drop(db);
    let (provider, upstream) = mesh::FakeServer::tcp(|mut request| {
        let origin = format!(
            "http://{}",
            request
                .headers()
                .iter()
                .find(|h| h.field.equiv("Host"))
                .unwrap()
                .value
                .as_str()
        );
        let body = match request.url() {
            "/.well-known/oauth-protected-resource" => json!({"authorization_servers":[origin]}),
            "/.well-known/oauth-authorization-server" => json!({
                "authorization_endpoint": format!("{origin}/authorize"), "token_endpoint": format!("{origin}/token"),
            }),
            "/token" => {
                let mut form = String::new();
                request.as_reader().read_to_string(&mut form).unwrap();
                assert!(form.contains("code=fixture-code"));
                json!({"access_token":"fixture-access"})
            }
            _ => panic!("unexpected fixture route"),
        };
        request
            .respond(Response::from_string(body.to_string()))
            .unwrap();
    });
    let mut command = replay.command();
    command
        .arg("serve-browser")
        .env("AGENTPACK_UI", replay.root().join("no-ui"));
    let (_server, address) = serve(command);
    let response = peer_http("POST", "/api/mcp/logins", json!({"Cookie":"agentpack_session=viewer","Origin":"$ORIGIN","Content-Type":"application/json"}), &json!({"url":format!("http://{upstream}/mcp"),"label":"Fixture <server>","client_id":"fixture"}).to_string()).request(address);
    assert_eq!(response.status, 200);
    let response: Value = serde_json::from_slice(&response.body).unwrap();
    let upstream = url::Url::parse(response["authorize_url"].as_str().unwrap()).unwrap();
    let state = upstream
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1;
    let callback = format!("/mcp-oauth/callback?state={state}&code=fixture-code");
    let response = peer_http("GET", &callback, json!({}), "").request(address);
    assert_eq!(response.status, 200);
    assert!(response.header("Content-Type").starts_with("text/html"));
    let html = String::from_utf8(response.body).unwrap();
    assert!(html.contains("Signed in to Fixture &lt;server&gt;. You can close this tab."));
    assert!(html.contains("href=\"agentpack://system/vault\""));
    drop(provider);
}

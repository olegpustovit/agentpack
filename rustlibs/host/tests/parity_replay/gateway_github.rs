use super::super::{Deserialize, Replay};
use super::{
    gateway_db, mesh::FakeServer, peer_http, pin_home, recording, seed_mesh_owner, serve, sql,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tiny_http::{Header, Response};

const TOKEN: &str = "fixture-github-discovery-token";

#[derive(Deserialize)]
struct Upstream {
    method: String,
    path: String,
    status: u16,
    body: String,
    #[serde(default)]
    link: String,
}

#[derive(Deserialize)]
struct Browser {
    path: String,
    cookie: String,
    status: u16,
    body: String,
    redacted_error: bool,
}

#[test]
fn recorded_gateway_github_discovery() {
    let name = "TestRustGitHubDiscoveryGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let member: String = Sha256::digest(b"member")
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    sql(
        &mut db,
        &format!(
            r#"
        INSERT INTO users(email,role,incarnation) VALUES('member@example.com','member','fixture-member');
        INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'{member}','member@example.com',1,9000000000000);
        INSERT INTO git_identities(id,account,name,email,secret) VALUES
        ('octo','owner@example.com','Octo','octo@example.invalid','{{"gh_token":"{TOKEN}"}}'),
        ('ssh','owner@example.com','SSH','ssh@example.invalid','{{}}');
    "#
        ),
    );
    drop(db);
    let remaining = Arc::new(Mutex::new(recording::<Upstream>(name, "github.json")));
    let requests = remaining.clone();
    let (github, upstream) = FakeServer::tcp(move |request| {
        let mut requests = requests.lock().unwrap();
        let index = requests
            .iter()
            .position(|item| item.path == request.url())
            .unwrap_or_else(|| panic!("unexpected GitHub request {}", request.url()));
        let exchange = requests.remove(index);
        assert_eq!(request.method().as_str(), exchange.method);
        let auth = request
            .headers()
            .iter()
            .find(|header| header.field.equiv("Authorization"))
            .unwrap();
        assert_eq!(auth.value.as_str(), format!("Bearer {TOKEN}"));
        let mut response = Response::from_string(exchange.body.replace("$TOKEN", TOKEN))
            .with_status_code(exchange.status)
            .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
        if !exchange.link.is_empty() {
            response = response.with_header(Header::from_bytes("Link", exchange.link).unwrap());
        }
        request.respond(response).unwrap();
    });
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("AGENTPACK_GITHUB_API_URL", format!("http://{upstream}"));
    let (gateway, address) = serve(command);
    for step in recording::<Browser>(name, "http.json") {
        let response = peer_http(
            "GET",
            &step.path,
            json!({
                "Origin": "$ORIGIN", "Cookie": format!("agentpack_session={}", step.cookie)
            }),
            "",
        )
        .request(address);
        let body = std::str::from_utf8(&response.body).unwrap();
        assert_eq!(response.status, step.status, "{}: {body}", step.path);
        assert!(
            !body.contains(TOKEN),
            "identity token exposed at {}",
            step.path
        );
        if response.status == 200 {
            let actual: Value = serde_json::from_str(body).unwrap();
            let expected: Value = serde_json::from_str(&step.body).unwrap();
            assert_eq!(actual, expected, "{}", step.path);
        } else if !step.redacted_error {
            assert_eq!(body, step.body, "{}", step.path);
        }
    }
    drop(gateway);
    drop(github);
    let requests = remaining.lock().unwrap();
    assert!(
        requests.is_empty(),
        "GitHub calls not replayed: {:?}",
        requests.iter().map(|item| &item.path).collect::<Vec<_>>()
    );
    replay.check_budget(name);
}

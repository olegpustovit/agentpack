use crate::{
    db::{db_value, sql},
    http::{announce, gateway_state, serve, HttpObservation},
    worker::StopWorkers,
};
use crate::{fixture, fs, json, Deserialize, Replay};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Secrets {
    sql: Vec<String>,
    http: BTreeMap<String, Vec<HttpObservation>>,
    proofs: Value,
    adapter: String,
}

fn replay_conversation_secrets(group: &str) {
    let name = "TestRustGatewayConversationSecretsGoParity";
    let replay = Replay::new();
    let Some(library) = super::pin_home(&replay.home, "db") else {
        return;
    };
    let mut recorded: Secrets =
        serde_json::from_slice(&fs::read(fixture(name).join("secrets.json")).unwrap()).unwrap();
    let root = replay.root().canonicalize().unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    sql(
        &mut db,
        "UPDATE local_node SET account_email='owner@example.com' WHERE id=1",
    );
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("TS_SOCKET", root.join("offline.sock"));
    let (mut gateway, address) = serve(command);
    let health = HttpObservation {
        method: "GET".into(),
        path: "/healthz".into(),
        ..Default::default()
    };
    assert_eq!(health.request(address).status, 200);
    sql(&mut db, "UPDATE sessions SET conversation_state='starting',ended_at=0,code_mode=1,last_used=unixepoch()*1000000000 WHERE id IN ('session-cancel-missing','session-cancel-private')");
    let workers = StopWorkers(&replay.home);
    let (worker, id) = if group == "live" {
        let fixture = root.join("direct.jsonl");
        fs::write(&fixture, recorded.adapter).unwrap();
        let launch = json!({
            "transport":"acp","directory":root,"program":root.join("fixture"),
            "session":{"harness":"opencode","transport":"acp","directory":root,
                "started_by":{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","node":"fixture-cancel-node"}}
        });
        let mut command = replay.command();
        command
            .arg("session-worker")
            .env("AGENTPACK_TEST_ACP", "2")
            .env("AGENTPACK_TEST_ACP_FIXTURE", &fixture);
        let (worker, announced) = announce(command, Some(launch.to_string().as_bytes()));
        let id = announced.trim().to_owned();
        assert!(
            id.starts_with("session-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        (Some(worker), id)
    } else {
        (None, "session-cancel-missing".into())
    };
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    for (index, step) in recorded.http.get_mut(group).unwrap().iter_mut().enumerate() {
        if group == "starting" && index == 3 {
            sql(&mut db, &format!("INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES ('t_wp06helper123456','out','{id}','session-helper','submitted',unixepoch()*1000000000,unixepoch()*1000000000)"));
        }
        step.path = step.path.replace("$SESSION", &id);
        for header in step.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", node["secret"].as_str().unwrap());
        }
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        assert_eq!(
            [
                reply.header("Content-Type"),
                reply.header("X-Agentpack-Agent-Env")
            ]
            .as_slice(),
            step.headers
        );
        let want = &step.body.as_ref().unwrap()[0];
        if reply.status >= 400 {
            // Go asserts the refusal status. The two hosts use different text for it.
            continue;
        }
        let mut actual: Value = serde_json::from_slice(&reply.body).unwrap();
        let mut expected: Value = serde_json::from_str(want).unwrap();
        if step.path.contains("/agent-env") {
            for value in [&mut actual, &mut expected] {
                let env = value.as_object_mut().unwrap();
                env.retain(|_, value| {
                    !(value.is_null()
                        || value.as_object().is_some_and(|map| map.is_empty())
                        || value.as_array().is_some_and(|list| list.is_empty()))
                });
            }
        }
        if !step.request.contains_key("Idempotency-Key") && expected.get("queued").is_some() {
            for response in [&mut actual, &mut expected] {
                assert!(response["queued"].as_str().is_some_and(|id| !id.is_empty()));
                response.as_object_mut().unwrap().remove("queued");
            }
        }
        assert_eq!(actual, expected, "{}", step.path);
    }
    if group == "starting" {
        let mentions = db_value(&mut db, &format!("SELECT json_array(count(*) FILTER(WHERE json_extract(body,'$.payload.mentions[0].id')='long' AND json_array_length(body,'$.payload.mentions')=1 AND json_extract(body,'$.payload.from') IS NULL),count(*) FILTER(WHERE json_extract(body,'$.payload.mentions') IS NOT NULL)) FROM conversation_events WHERE session_id='{id}'"));
        assert_eq!(mentions, recorded.proofs["mentions"]);
    } else {
        let mention = db_value(&mut db, &format!("SELECT json_group_array(json_extract(body,'$.payload.mentions[0].id')) FROM conversation_events WHERE session_id='{id}' AND kind='prompt'"));
        assert_eq!(mention, json!([recorded.proofs["live_mention"]]));
        let kept = db_value(&mut db, &format!("SELECT value FROM node_settings WHERE key='chat_secrets:{id}'"));
        assert_eq!(kept, json!(["mine"]), "a restarted gateway still knows the named secret");
    }
    drop(workers);
    drop(worker);
    let shutdown = HttpObservation {
        method: "POST".into(),
        path: "/api/node/stop".into(),
        request: [
            ("Origin".into(), "$ORIGIN".into()),
            ("Cookie".into(), "agentpack_session=owner".into()),
            (
                "traceparent".into(),
                "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01".into(),
            ),
        ]
        .into(),
        ..Default::default()
    };
    assert_eq!(shutdown.request(address).status, 200);
    assert!(gateway
        .wait_for_exit(std::time::Duration::from_secs(1))
        .success());
    let synthetic = recorded.proofs["redaction"]["value"]
        .as_str()
        .unwrap()
        .as_bytes();
    let mut examined = 0;
    for entry in fs::read_dir(replay.home.join("logs")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            examined += 1;
            let bytes = fs::read(entry.path()).unwrap();
            for private in [synthetic, b"wp06-unique-purpose"] {
                assert!(!bytes.windows(private.len()).any(|part| part == private));
            }
        }
    }
    assert!(examined > 0);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_conversation_secret_grants_starting() {
    replay_conversation_secrets("starting");
}
#[test]
fn recorded_conversation_secret_grants_live() {
    replay_conversation_secrets("live");
}

#[test]
fn recorded_conversation_secret_command_redaction() {
    use super::mesh;

    let name = "TestRustGatewayConversationSecretsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: Secrets =
        serde_json::from_slice(&fs::read(fixture(name).join("secrets.json")).unwrap()).unwrap();
    let redaction = &recorded.proofs["redaction"];
    let value = redaction["value"].as_str().unwrap();
    assert_eq!(value, "synthetic-wp06-only-value");
    let mut db = gateway_state(&replay, &library, "rust-node");
    sql(
        &mut db,
        "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)",
    );
    let (peer, remote) = mesh::FakeServer::tcp(mesh::discovery);
    let network = mesh::Mesh::new(remote);
    let mut command = replay.command();
    network.configure(&mut command);
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("FIXTURE_KEY", value)
        .env("AGENTPACK_MASKED_ENV", "FIXTURE_KEY");
    let (gateway, _) = serve(command);
    network.ready();
    let step = HttpObservation {
        method: "POST".into(),
        path: "/api/exec".into(),
        request: [
            ("X-Agentpack-Browser".into(), "1".into()),
            ("X-Agentpack-Incarnation".into(), "owner-fixture".into()),
            ("X-Agentpack-User".into(), "owner@example.com".into()),
        ]
        .into(),
        input: json!({"cmd":r#"printf %s "$FIXTURE_KEY"; printf %s "$FIXTURE_KEY" >&2"#,
            "cwd":replay.root().canonicalize().unwrap(),"timeout_ms":1000})
        .to_string(),
        ..Default::default()
    };
    let reply = step.request(network.inbound);
    assert_eq!(reply.status, 200);
    let result: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(result["exit_code"], 0);
    for key in ["stdout", "stderr"] {
        assert_eq!(result[key], redaction[key]);
    }
    assert!(!result["output"].as_str().unwrap().contains(value));
    drop((gateway, network, peer));
    replay.check_budget(name);
}

#[test]
fn a_command_on_another_machine_gets_the_chats_named_secret() {
    use super::mesh;

    let name = "TestRustGatewayConversationSecretsGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: Secrets =
        serde_json::from_slice(&fs::read(fixture(name).join("secrets.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "rust-node");
    sql(&mut db, "UPDATE local_node SET account_email='owner@example.com' WHERE id=1");
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    sql(&mut db, "INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1)");
    sql(&mut db, "INSERT OR IGNORE INTO users(email,role,incarnation) VALUES('member@example.com','member','member-fixture')");
    sql(&mut db, r#"INSERT INTO sessions(id,node_id,name,directory,folder_id,harness,mode,transport,started_by,state,conversation_state,account_private,archived_at) VALUES ('session-member','fixture-cancel-node','','','','','','acp','{"kind":"browser","incarnation":"member-fixture","user":"member@example.com"}','{}','',0,0)"#);
    let (peer, remote) = mesh::FakeServer::tcp(mesh::discovery);
    let network = mesh::Mesh::new(remote);
    let mut command = replay.command();
    network.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, _) = serve(command);
    network.ready();
    let exec = |session: &str| {
        let reply = HttpObservation {
            method: "POST".into(),
            path: "/api/exec".into(),
            request: [
                ("X-Agentpack-Browser".into(), "1".into()),
                ("X-Agentpack-Incarnation".into(), "owner-fixture".into()),
                ("X-Agentpack-User".into(), "owner@example.com".into()),
                ("X-Agentpack-Exec-Session".into(), session.into()),
                ("X-Agentpack-Exec-Secrets".into(), r#"["mine","theirs"]"#.into()),
            ]
            .into(),
            input: json!({"cmd":r#"printf %s "$FIXTURE_KEY"; printf %s "${FOREIGN_KEY:-none}" >&2"#,
                "cwd":replay.root().canonicalize().unwrap(),"timeout_ms":1000})
            .to_string(),
            ..Default::default()
        }
        .request(network.inbound);
        assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
        let result: Value = serde_json::from_slice(&reply.body).unwrap();
        (result["stdout"].clone(), result["stderr"].clone())
    };
    assert_eq!(exec("session-cancel-fixture"), (json!("[redacted]"), json!("none")), "the owner's named secret, masked; never another account's");
    assert_eq!(exec("session-member"), (json!(""), json!("none")), "another account's chat gives the owner nothing");
    drop((gateway, network, peer));
    replay.check_budget(name);
}

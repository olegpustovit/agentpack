use crate::{
    db::{db_value, sql},
    fixture, fs,
    http::{announce, gateway_state, serve, HttpObservation},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;

const ID: &str = "session-restart-fixture";

#[derive(Deserialize)]
struct Step {
    #[serde(flatten)]
    http: HttpObservation,
    #[serde(default)]
    worker: bool,
    #[serde(default)]
    fixture: String,
    #[serde(default)]
    replies: usize,
}

#[derive(Deserialize)]
struct Restart {
    sql: Vec<String>,
    events: String,
    denials: usize,
    steps: Vec<Step>,
    attempt: String,
}

fn replay_worker_restart(denials: bool) {
    let name = "TestRustWorkerRestartGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut test: Restart =
        serde_json::from_slice(&fs::read(fixture(name).join("restart.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &test.sql {
        sql(&mut db, query);
    }
    let actor = json!({"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true});
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let node_token = node["secret"].as_str().unwrap();
    let fixture_path = replay.root().join("replay.jsonl");
    let worker = if denials {
        let directory = replay.root().to_str().unwrap().replace('\'', "''");
        sql(&mut db, &format!("INSERT INTO sessions(id,node_id,harness,transport,started_by,directory,conversation_state) VALUES ('{ID}','fixture-cancel-node','codex','acp','{actor}','{directory}','starting')"));
        None
    } else {
        fs::write(&fixture_path, &test.events).unwrap();
        let launch = json!({
            "transport":"acp","directory":replay.root(),"program":replay.root().join("fixture"),
            "session":{"harness":"codex","transport":"acp","directory":replay.root(),"mode":"default",
                "started_by":actor}
        });
        let mut command = replay.command();
        command
            .arg("session-worker")
            .env("AGENTPACK_TEST_ACP", "2")
            .env("AGENTPACK_TEST_ACP_FIXTURE", &fixture_path);
        let (worker, announced) = announce(command, Some(launch.to_string().as_bytes()));
        let id = announced.trim().to_owned();
        assert!(
            id.starts_with("session-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "{id}"
        );
        let record: Value = serde_json::from_slice(
            &fs::read(
                replay
                    .home
                    .join("network/sessions")
                    .join(&id)
                    .join("worker.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let worker_address = record["address"]
            .as_str()
            .unwrap()
            .parse::<std::net::SocketAddr>()
            .unwrap();
        assert!(worker_address.ip().is_loopback());
        Some((
            worker,
            id,
            worker_address,
            record["secret"].as_str().unwrap().to_owned(),
        ))
    };
    let steps = if denials {
        &mut test.steps[..test.denials]
    } else {
        &mut test.steps[test.denials..]
    };
    let request_headers = [
        ("Origin".into(), "$ORIGIN".into()),
        ("Cookie".into(), "agentpack_session=owner".into()),
    ];
    let id = worker.as_ref().map_or(ID, |(_, id, _, _)| id.as_str());
    for step in steps {
        step.http.path = step.http.path.replace(ID, id);
        match step.fixture.as_str() {
            "" => (),
            "remove" => fs::remove_file(&fixture_path).unwrap(),
            "restore" => fs::write(&fixture_path, &test.events).unwrap(),
            change => panic!("unknown fixture step {change}"),
        }
        for header in step.http.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", node_token);
        }
        let target = if step.worker {
            let (_, _, address, token) = worker.as_ref().unwrap();
            step.http
                .request
                .insert("Authorization".into(), format!("Bearer {token}"));
            *address
        } else {
            address
        };
        let reply = step.http.request(target);
        let label = format!("{} {}", step.http.method, step.http.path);
        assert_eq!(reply.status, step.http.status, "{label}");
        if reply.status != 204 {
            assert_eq!(
                [reply.header("Content-Type")].as_slice(),
                step.http.headers,
                "{label}"
            );
        }
        if let Some(expected) = &step.http.body {
            assert_eq!(
                std::str::from_utf8(&reply.body).unwrap(),
                expected[0],
                "{label}"
            );
        }
        if step.replies > 0 {
            assert_eq!(
                serde_json::from_slice::<Value>(&reply.body).unwrap()["accepted"],
                true
            );
            let query = format!("SELECT json_array((SELECT count(*) FROM conversation_events WHERE session_id='{id}' AND kind='agent_message_chunk' AND body LIKE '%synthetic reply%'),agent_session_id,ended_at) FROM sessions WHERE id='{id}'");
            let expected = json!([step.replies, "test-session", 0]);
            loop {
                let state = db_value(&mut db, &query);
                if state == expected {
                    break;
                }
                assert!(
                    replay.started.elapsed() < Duration::from_millis(1700),
                    "expected {expected}, got {state}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    if let Some((mut worker, id, worker_address, token)) = worker {
        assert!(test
            .attempt
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
        assert_eq!(db_value(&mut db,&format!("SELECT json_array(count(*)) FROM conversation_events WHERE session_id='{id}' AND kind IN ('queued_prompt','prompt') AND json_extract(body,'$.payload.queueId')='{}'",test.attempt)),json!([0]));
        let stop = HttpObservation {
            method: "POST".into(),
            path: "/stop".into(),
            request: [("Authorization".into(), format!("Bearer {token}"))].into(),
            ..Default::default()
        }
        .request(worker_address);
        assert!((200..300).contains(&stop.status));
        assert!(worker.wait_for_exit(Duration::from_millis(400)).success());
    } else {
        let identity = HttpObservation {
            method: "POST".into(),
            path: format!("/api/sessions/{ID}/restart"),
            request: request_headers.into(),
            input: r#"{"operation_id":"fixture-restart-001","git_identity":"other"}"#.into(),
            ..Default::default()
        }
        .request(address);
        assert_eq!(identity.status, 409);
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_restart_authority() {
    replay_worker_restart(true);
}

#[test]
fn recorded_worker_restart_recovery() {
    replay_worker_restart(false);
}

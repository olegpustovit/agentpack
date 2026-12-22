use super::{fixture, fs, json, Deserialize, Duration, Path, Replay};
use crate::{
    db::{db_value, sql},
    http::{announce, gateway_state, serve, HttpObservation},
    worker::StopWorkers,
};
use base64::prelude::*;
use serde_json::Value;
use std::{collections::BTreeMap, io::BufRead, os::unix::fs::DirBuilderExt};

#[derive(Deserialize)]
struct Conversation {
    sql: Vec<String>,
    http: BTreeMap<String, Vec<HttpObservation>>,
    proofs: Value,
}

const STARTING: &str = "session-cancel-missing";
const HOLDER: &str = "session-cancel-fixture";

fn replay_conversation(group: &str) {
    let name = "TestRustGatewayConversationGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: Conversation =
        serde_json::from_slice(&fs::read(fixture(name).join("conversation.json")).unwrap())
            .unwrap();
    let root = replay.root().canonicalize().unwrap();
    fs::write(root.join("chat.md"), b"fixture file").unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    if group == "starting" {
        let source = &recorded.proofs["shared_blob"];
        let digest = source["digest"].as_str().unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let bytes = BASE64_STANDARD
            .decode(source["data"].as_str().unwrap())
            .unwrap();
        let blobs = replay
            .home
            .join("network/sessions")
            .join(HOLDER)
            .join("blobs");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&blobs)
            .unwrap();
        fs::write(blobs.join(digest), &bytes).unwrap();
        sql(&mut db, &format!("INSERT INTO blob_locations(sha,node_id,session_id,size) VALUES('{digest}','fixture-cancel-node','{HOLDER}',{})", bytes.len()));
    }
    let mut command = replay.command();
    if group == "live-file" {
        // This replay opens a real worker stream. Mesh startup does not participate in it.
        command.args(["serve-browser", "127.0.0.1:0"]);
    } else {
        command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    }
    command.env("TS_SOCKET", root.join("offline.sock"));
    let (gateway, address) = serve(command);
    if group == "starting" {
        let health = HttpObservation {
            method: "GET".into(),
            path: "/healthz".into(),
            ..Default::default()
        };
        assert_eq!(health.request(address).status, 200);
        sql(&mut db, &format!("UPDATE sessions SET conversation_state='starting',ended_at=0,last_used=unixepoch()*1000000000 WHERE id='{STARTING}'"));
    }
    let stop_workers = StopWorkers(&replay.home);
    let (worker, id) = if group.starts_with("live-") {
        let launch = json!({
            "transport":"acp","directory":root,"program":root.join("fixture"),
            "session":{"harness":"opencode","transport":"acp","directory":root,
                "started_by":{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","node":"fixture-cancel-node"}}
        });
        let mut command = replay.command();
        command
            .arg("session-worker")
            .env("AGENTPACK_TEST_ACP", "1")
            .env(
                "AGENTPACK_TEST_ACP_FIXTURE",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/acp/full.jsonl"),
            );
        let (worker, announced) = announce(command, Some(launch.to_string().as_bytes()));
        let id = announced.trim().to_owned();
        assert!(
            id.starts_with("session-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        (Some(worker), id)
    } else {
        (None, STARTING.into())
    };
    let query_root: String =
        url::form_urlencoded::byte_serialize(root.to_str().unwrap().as_bytes()).collect();
    let check = |step: &mut HttpObservation| {
        step.path = step
            .path
            .replace("$SESSION", &id)
            .replace("$QUERYROOT", &query_root);
        if step.path.contains("stream=1") {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_millis(650)))
                .proxy(None)
                .build()
                .into();
            let mut request = agent.get(format!("http://{address}{}", step.path));
            for (name, value) in &step.request {
                request =
                    request.header(name, value.replace("$ORIGIN", &format!("http://{address}")));
            }
            let mut reply = request.call().unwrap();
            assert_eq!(reply.status().as_u16(), step.status);
            assert_eq!(reply.headers()["Content-Type"], step.headers[0]);
            let mut cursor = String::new();
            std::io::BufReader::new(reply.body_mut().as_reader())
                .read_line(&mut cursor)
                .unwrap();
            assert_eq!(cursor.trim_end(), step.body.as_ref().unwrap()[0]);
            return;
        }
        let reply = step.request(address);
        assert_eq!(
            reply.status,
            step.status,
            "{} {}: {}",
            step.method,
            step.path,
            String::from_utf8_lossy(&reply.body)
        );
        let actual = [
            reply.header("Content-Type"),
            reply.header("Content-Security-Policy"),
            reply.header("Content-Disposition"),
        ];
        assert_eq!(actual.as_slice(), step.headers, "{}", step.path);
        if !step.body_b64.is_empty() {
            assert_eq!(reply.body, BASE64_STANDARD.decode(&step.body_b64).unwrap());
        } else {
            let want = &step.body.as_ref().unwrap()[0];
            let text = std::str::from_utf8(&reply.body).unwrap();
            if let Ok(expected) = serde_json::from_str::<Value>(want) {
                assert_eq!(
                    serde_json::from_str::<Value>(text).unwrap(),
                    expected,
                    "{}",
                    step.path
                );
            } else {
                assert_eq!(text, want, "{}", step.path);
            }
        }
    };
    for (index, step) in recorded.http.get_mut(group).unwrap().iter_mut().enumerate() {
        if group == "starting" && index == 11 {
            sql(&mut db, &format!("INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES ('t_wp06reply1234567','out','{STARTING}','session-sender','submitted',1,1)"));
        }
        check(step);
    }
    if group == "starting" {
        let accepted = db_value(&mut db, "SELECT json_quote(count(*)) FROM agent_tasks a JOIN conversation_events c ON c.session_id=a.from_session WHERE a.id='t_wp06reply1234567' AND a.state='completed' AND a.result='fixture reply' AND json_extract(c.body,'$.payload.from.task')=a.id AND json_extract(c.body,'$.payload.from.state')=a.state");
        assert_eq!(accepted, recorded.proofs["replies"]);
        let proof = db_value(&mut db, &format!("SELECT json_array(title,last_seq,json_extract(wanted_config,'$.model'),(SELECT count(*) FROM conversation_events WHERE session_id=id AND json_extract(body,'$.payload.from.session')='session-spoof'),(SELECT count(*) FROM conversation_events WHERE session_id=id AND kind='dequeued_prompt' AND json_extract(body,'$.payload.queueId')='wp06-starting-task')) FROM sessions WHERE id='{STARTING}'"));
        assert_eq!(proof, recorded.proofs["starting"]);
        sql(&mut db, &format!("UPDATE sessions SET ended_at=10,closed_at=10,conversation_state='idle' WHERE id='{STARTING}'; UPDATE agent_tasks SET state='working',result='' WHERE id='t_wp06reply1234567'"));
        for step in recorded.http.get_mut("closed").unwrap() {
            check(step);
        }
        let closed = db_value(&mut db, "SELECT json_quote(count(*)) FROM agent_tasks a JOIN sessions s ON a.from_session=s.id WHERE a.id='t_wp06reply1234567' AND a.state='completed' AND a.result='fixture reply' AND s.ended_at<>0 AND s.closed_at<>0 AND s.last_seq=5");
        assert_eq!(closed, recorded.proofs["closed"]);
        assert!(!replay
            .home
            .join("network/sessions")
            .join(STARTING)
            .join("worker.json")
            .exists());
    }
    drop(stop_workers);
    drop(worker);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_gateway_conversation_file_and_stream() {
    replay_conversation("live-file");
}
#[test]
fn recorded_gateway_conversation_blobs() {
    replay_conversation("live-blobs");
}
#[test]
fn recorded_gateway_conversation_live_controls() {
    replay_conversation("live-controls");
}
#[test]
fn recorded_gateway_conversation_starting_and_closed() {
    replay_conversation("starting");
}

#[test]
fn helper_reply_survives_large_tool_events() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = gateway_state(&replay, &library, "helper-node");
    let task = "t_large_tool_result";
    sql(&mut db, &format!(r#"
        INSERT INTO sessions(id,node_id,transport,harness,conversation_state,last_seq,last_used,started_by)
        VALUES ('session-asker','helper-node','acp','codex','idle',0,unixepoch()*1000000000,
            '{{"kind":"browser","user":"owner@example.com","incarnation":"owner-fixture"}}'),
            ('session-helper','helper-node','acp','codex','idle',5,unixepoch()*1000000000,
            '{{"kind":"browser","user":"owner@example.com","incarnation":"owner-fixture"}}');
        INSERT INTO conversation_events(session_id,seq,body) VALUES
            ('session-helper',1,'{{"seq":1,"kind":"prompt","payload":{{"from":{{"kind":"ask","task":"{task}"}}}}}}'),
            ('session-helper',2,'{{"seq":2,"kind":"agent_message_chunk","payload":{{"text":{{"text":"first"}}}}}}'),
            ('session-helper',3,json_object('seq',3,'kind','tool_call_update','payload',json_object('toolCallId','fixture','content',printf('%096000d',1)))),
            ('session-helper',4,'{{"seq":4,"kind":"agent_message_chunk","payload":{{"text":{{"text":"last"}}}}}}'),
            ('session-helper',5,'{{"seq":5,"kind":"turn_end","payload":{{"stopReason":"end_turn"}}}}');
    "#));
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_gateway, address) = serve(command);
    assert_eq!(HttpObservation {
        method: "GET".into(),
        path: "/healthz".into(),
        ..Default::default()
    }.request(address).status, 200);
    sql(&mut db, &format!(r#"
        UPDATE sessions SET conversation_state='starting' WHERE id='session-asker';
        INSERT INTO agent_tasks(id,role,from_session,from_node,to_session,state,created_at,updated_at,delivered)
        SELECT '{task}',role,'session-asker','helper-node','session-helper','working',
            unixepoch()*1000000000,unixepoch()*1000000000,1
        FROM (SELECT 'in' AS role UNION ALL SELECT 'out');
    "#));
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        let proof = db_value(&mut db, &format!(r#"
            SELECT json_array(
                (SELECT result FROM agent_tasks WHERE id='{task}' AND role='out' AND state='completed'),
                (SELECT delivered FROM agent_tasks WHERE id='{task}' AND role='in'),
                (SELECT count(*) FROM conversation_events WHERE session_id='session-asker'
                 AND json_extract(body,'$.payload.from.task')='{task}')
            )
        "#));
        if proof == json!(["first\n\nlast", 1, 1]) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "helper reply proof: {proof}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn clear_goal_reconciles_worker_that_lost_it() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};

    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = gateway_state(&replay, &library, "goal-node");
    let id = "session-goal-reconcile";
    let native_goal = r#"{"objective":"ship","state":"active","engine":"native"}"#;
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO sessions(id,node_id,transport,harness,conversation_state,last_seq,last_used,started_by,goal)
               VALUES ('{id}','goal-node','acp','claude','idle',1,unixepoch()*1000000000,
                       '{{"kind":"browser","account":true,"user":"owner@example.com","incarnation":"owner-fixture"}}',
                       '{native_goal}')"#
        ),
    );
    let worker_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let worker_addr = worker_server.server_addr().to_ip().unwrap();
    let secret = "a".repeat(64);
    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_bg = Arc::clone(&prompts);
    let worker_thread = std::thread::spawn(move || {
        for mut req in worker_server.incoming_requests() {
            match (req.method().as_str(), req.url()) {
                ("DELETE", "/conversation/goal") => {
                    let _ = req.respond(
                        tiny_http::Response::from_string("no goal is set\n").with_status_code(404),
                    );
                }
                ("POST", "/conversation/prompt") => {
                    let mut body = String::new();
                    req.as_reader().read_to_string(&mut body).unwrap();
                    let parsed: Value = serde_json::from_str(&body).unwrap();
                    prompts_bg
                        .lock()
                        .unwrap()
                        .push(parsed["text"].as_str().unwrap_or_default().to_owned());
                    let _ = req.respond(tiny_http::Response::from_string(r#"{"accepted":true}"#));
                }
                _ => {
                    let _ = req.respond(tiny_http::Response::empty(404));
                }
            }
        }
    });

    fs::set_permissions(&replay.home, fs::Permissions::from_mode(0o700)).unwrap();
    let mut dir = replay.home.clone();
    for part in ["network", "sessions", id] {
        dir.push(part);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let worker_file = dir.join("worker.json");
    fs::write(
        &worker_file,
        json!({"id": id, "pid": std::process::id(), "address": worker_addr.to_string(), "secret": secret}).to_string(),
    )
    .unwrap();
    fs::set_permissions(&worker_file, fs::Permissions::from_mode(0o600)).unwrap();

    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (_gateway, address) = serve(command);
    let clear = || {
        let mut request = BTreeMap::new();
        request.insert("Cookie".into(), "agentpack_session=owner".into());
        request.insert("Origin".into(), format!("http://{address}"));
        HttpObservation {
            method: "DELETE".into(),
            path: format!("/api/sessions/{id}/conversation/goal"),
            request,
            ..Default::default()
        }
        .request(address)
    };

    // Native goal on row while worker lost it: clears row and prompts /goal clear.
    let first = clear();
    assert_eq!(first.status, 200, "{}", String::from_utf8_lossy(&first.body));
    assert_eq!(
        db_value(&mut db, &format!("SELECT json_quote(goal) FROM sessions WHERE id='{id}'")),
        json!("")
    );
    assert_eq!(*prompts.lock().unwrap(), vec!["/goal clear".to_owned()]);

    // With no goal on the row either, the worker's 404 stands.
    let second = clear();
    assert_eq!(second.status, 404);
    assert!(String::from_utf8_lossy(&second.body).contains("no goal is set"));

    // Gateway-engine goal clears the row without prompting /goal clear.
    let gw_goal = r#"{"objective":"ship","state":"active","engine":"gateway"}"#;
    sql(&mut db, &format!("UPDATE sessions SET goal='{gw_goal}' WHERE id='{id}'"));
    let third = clear();
    assert_eq!(third.status, 200, "{}", String::from_utf8_lossy(&third.body));
    assert_eq!(
        db_value(&mut db, &format!("SELECT json_quote(goal) FROM sessions WHERE id='{id}'")),
        json!("")
    );
    assert_eq!(*prompts.lock().unwrap(), vec!["/goal clear".to_owned()]);

    drop(worker_thread);
}

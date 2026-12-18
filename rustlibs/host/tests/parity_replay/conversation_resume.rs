use super::{fixture, fs, Deserialize, Duration, Replay};
use crate::{
    db::{db_value, sql},
    http::{gateway_state, serve, HttpObservation},
    worker::StopWorkers,
};
use serde_json::Value;
use std::os::unix::fs::MetadataExt;

#[derive(Deserialize)]
struct Resume {
    id: String,
    sql: String,
    adapter: String,
    http: Vec<HttpObservation>,
    events: Value,
}

fn replay_conversation_resume(path: &str) {
    let name = "TestRustGatewayConversationResumeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let captured: Resume = serde_json::from_slice(
        &fs::read(fixture(name).join("Go").join(path).join("resume.json")).unwrap(),
    )
    .unwrap();
    let root = replay.root().canonicalize().unwrap();
    let events = root.join("reply.jsonl");
    fs::write(&events, captured.adapter).unwrap();
    let folder = format!("{:x}", fs::metadata(&root).unwrap().ino());
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    sql(
        &mut db,
        &captured
            .sql
            .replace("$ROOT", root.to_str().unwrap())
            .replace("$FOLDER_ID", &folder),
    );
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events)
        .env("TS_SOCKET", root.join("offline.sock"));
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    for step in &captured.http {
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{}", step.path);
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        assert_eq!(
            String::from_utf8(reply.body).unwrap(),
            step.body.as_ref().unwrap()[0]
        );
    }
    let id = captured.id;
    assert!(
        id.starts_with("session-reopen-")
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    );
    let query = format!("SELECT json_group_array(json_object('kind',kind,'text',json_extract(body,'$.payload.text.text'),'stop',json_extract(body,'$.payload.stopReason'))) FROM (SELECT * FROM conversation_events WHERE session_id='{id}' AND kind IN ('queued_prompt','prompt','agent_message_chunk','turn_end') ORDER BY seq)");
    loop {
        let observed = db_value(&mut db, &query);
        if observed
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "turn_end")
        {
            assert_eq!(observed, captured.events);
            break;
        }
        assert!(
            replay.started.elapsed() < Duration::from_millis(1850),
            "{path} did not finish: {observed}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let key = db_value(&mut db, &format!("SELECT json_group_array(json_extract(body,'$.payload.queueId')) FROM conversation_events WHERE session_id='{id}' AND kind='queued_prompt'"));
    assert_eq!(
        key,
        serde_json::json!([captured.http[0].request["Idempotency-Key"]])
    );
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_conversation_resume_text() {
    replay_conversation_resume("prompt");
}
#[test]
fn recorded_conversation_resume_images() {
    replay_conversation_resume("prompt/images");
}
#[test]
fn recorded_conversation_resume_message() {
    replay_conversation_resume("message");
}

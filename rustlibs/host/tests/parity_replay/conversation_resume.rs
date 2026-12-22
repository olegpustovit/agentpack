use super::{fixture, fs, Deserialize, Duration, Instant, Replay};
use crate::{
    db::{db_value, sql},
    http::{gateway_state, serve_with_startup_timeout, HttpObservation},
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

fn replay_conversation_resume(path: &str, with_image: bool) {
    let name = "TestRustGatewayConversationResumeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut captured: Resume = serde_json::from_slice(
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
    let (gateway, address) = serve_with_startup_timeout(command, Duration::from_millis(2500));
    let workers = StopWorkers(&replay.home);
    let id = captured.id;
    assert!(
        id.starts_with("session-reopen-")
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    );
    let image = with_image.then(|| {
        let upload = HttpObservation {
            method: "POST".into(),
            path: format!("/api/sessions/{id}/conversation/blobs"),
            request: captured.http[0].request.clone(),
            input_b64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==".into(),
            ..Default::default()
        }.request(address);
        assert_eq!(upload.status, 200);
        let blob: Value = serde_json::from_slice(&upload.body).unwrap();
        assert_eq!(blob["mime"], "image/png");
        let sha = blob["sha"].as_str().unwrap();
        for step in &mut captured.http {
            let mut input: Value = serde_json::from_str(&step.input).unwrap();
            input["images"] = serde_json::json!([{"sha":sha,"name":"pixel.png"}]);
            step.input = input.to_string();
        }
        format!("sha256:{sha}")
    });
    // Measure delivery once the scratch database, gateway and upload are ready.
    // cargo t still bounds the complete test, including all setup and teardown.
    replay.started = Instant::now();
    for step in &captured.http {
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{}", step.path);
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        assert_eq!(
            String::from_utf8(reply.body).unwrap(),
            step.body.as_ref().unwrap()[0]
        );
    }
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
        if replay.started.elapsed() >= Duration::from_millis(1850) {
            let state = db_value(&mut db, &format!("SELECT json_array(conversation_state, ended_at<>0, json_extract(state,'$.exit_code')) FROM sessions WHERE id='{id}'"));
            let events = db_value(&mut db, &format!("SELECT json_group_array(json_array(kind,json_extract(body,'$.payload.code'))) FROM conversation_events WHERE session_id='{id}' ORDER BY seq"));
            panic!("{path} did not finish. Session state {state}, events {events}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let key = db_value(&mut db, &format!("SELECT json_group_array(json_extract(body,'$.payload.queueId')) FROM conversation_events WHERE session_id='{id}' AND kind='queued_prompt'"));
    assert_eq!(
        key,
        serde_json::json!([captured.http[0].request["Idempotency-Key"]])
    );
    if let Some(blob) = image {
        let attachments = db_value(&mut db, &format!("SELECT json_group_array(json_array(kind,json_extract(body,'$.payload.images[0].blob'),json_extract(body,'$.payload.images[0].name'))) FROM (SELECT * FROM conversation_events WHERE session_id='{id}' AND kind IN ('queued_prompt','prompt') ORDER BY seq)"));
        assert_eq!(
            attachments,
            serde_json::json!([
                ["queued_prompt", blob, "pixel.png"],
                ["prompt", blob, "pixel.png"],
            ])
        );
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_conversation_resume_text() {
    replay_conversation_resume("prompt", false);
}
#[test]
fn recorded_conversation_resume_images() {
    replay_conversation_resume("prompt/images", true);
}
#[test]
fn recorded_conversation_resume_empty_image_list() {
    replay_conversation_resume("prompt/images", false);
}
#[test]
fn recorded_conversation_resume_message() {
    replay_conversation_resume("message", false);
}

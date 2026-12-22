use super::{
    db::{db_value, sql},
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    worker::StopWorkers,
    Deserialize, Duration, Replay,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, os::unix::fs::MetadataExt};

#[derive(Deserialize)]
struct Start {
    sql: Vec<String>,
    ended: Vec<String>,
    events: String,
    steps: BTreeMap<String, Vec<HttpObservation>>,
    queued_prompt: Value,
}

const CHAT: &str = "session-0123456789abcdef0123456789abcdef";
const FORK: &str = "session-11111111111111111111111111111111";

fn replay_start(group: &str) {
    let name = "TestRustSessionStartGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: Start =
        serde_json::from_slice(&fs::read(fixture(name).join("start.json")).unwrap()).unwrap();
    let root = replay.root().canonicalize().unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let root_text = root.to_str().unwrap();
    let folder_id = format!("{:x}", fs::metadata(&project).unwrap().ino());
    let resolve = |text: &str| {
        text.replace("$ROOT", root_text)
            .replace("$FOLDER_ID", &folder_id)
    };
    let mut db = gateway_state(&replay, &library, "fixture-start-node");
    let seed = if group == "resume" {
        &recorded.ended
    } else {
        &recorded.sql
    };
    for query in seed {
        sql(
            &mut db,
            &resolve(query).replace("$HOSTNAME", "fixture-host"),
        );
    }
    let events = root.join("events.jsonl");
    fs::write(&events, recorded.events).unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events);
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let timestamps =
        regex::Regex::new(r#""(last_used|started_at|last_event_at|ended_at)":"[^"]*""#).unwrap();
    let native =
        regex::Regex::new(r#""agent_session_id":"[^"]*",("agent_capabilities":\{[^}]*\},)?"#)
            .unwrap();
    let sequence = regex::Regex::new(r#""last_seq":[1-9][0-9]*,"#).unwrap();
    let node = regex::Regex::new(r#""node":"[^"]+""#).unwrap();
    let check = |step: &HttpObservation| {
        let request = HttpObservation {
            method: step.method.clone(),
            path: step.path.clone(),
            input: resolve(&step.input),
            request: step.request.clone(),
            ..Default::default()
        };
        let response = request.request(address);
        assert_eq!(response.status, step.status, "{}", step.path);
        let raw = String::from_utf8(response.body).unwrap();
        let expected = resolve(&step.body.as_ref().unwrap()[0]);
        if (step.path == "/api/sessions" || step.path.ends_with("/fork"))
            && expected.contains(r#""conversation_state":"starting""#)
        {
            let row: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(row["state"]["launch_step"], "startup");
            if group == "start" {
                assert_eq!(row["last_seq"], 1);
            }
        }
        let raw = raw.replace(r#""launch_step":"startup","#, "");
        // The Go snapshots predate the sequence returned with the saved transcript.
        let raw = sequence.replace_all(&raw, "");
        let normalized = timestamps.replace_all(&raw, "$1");
        let normalized = native.replace_all(&normalized, "");
        let normalized = node.replace_all(&normalized, r#""node":"$$HOSTNAME""#);
        assert_eq!(
            normalized,
            expected,
            "{}",
            step.path
        );
    };
    let mut await_idle = |id: &str, turns: usize| {
        let query = format!(
            "SELECT json_array(conversation_state,ended_at=0,(SELECT count(*) FROM conversation_events WHERE session_id=sessions.id AND kind='turn_end')) FROM sessions WHERE id='{id}'"
        );
        loop {
            let current = db_value(&mut db, &query);
            if current == json!(["idle", 1, turns]) {
                break;
            }
            if replay.started.elapsed() >= Duration::from_millis(1850) {
                let query = format!("SELECT json_group_array(kind) FROM (SELECT kind FROM conversation_events WHERE session_id='{id}' ORDER BY seq)");
                panic!(
                    "{id} did not settle: {current}, events {}",
                    db_value(&mut db, &query)
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let steps = &recorded.steps[group];
    for (index, step) in steps.iter().enumerate() {
        if group == "start" && index == 2 {
            await_idle(CHAT, 1);
        }
        if group == "resume" && step.path.ends_with("/harness") && index == 5 {
            await_idle(CHAT, 2);
        }
        check(step);
    }
    if group == "start" {
        let query = format!("SELECT json_remove(body,'$.ts') FROM conversation_events WHERE session_id='{CHAT}' ORDER BY seq LIMIT 1");
        let mut queued = recorded.queued_prompt;
        queued.as_object_mut().unwrap().remove("ts");
        assert_eq!(db_value(&mut db, &query), queued);
        for step in &recorded.steps["stop"] {
            check(step);
        }
        let query = format!("SELECT json(ended_at>0) FROM sessions WHERE id='{CHAT}'");
        while db_value(&mut db, &query) != json!(1) {
            assert!(
                replay.started.elapsed() < Duration::from_millis(1700),
                "session did not stop"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    } else if group == "resume" {
        await_idle(CHAT, 2);
    } else if group == "fork" {
        await_idle(FORK, 0);
    } else if group.starts_with("agent-") {
        let input: Value = serde_json::from_str(&steps[0].input).unwrap();
        await_idle(input["id"].as_str().unwrap(), 0);
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_session_start_rejections() {
    replay_start("validation");
}

#[test]
fn recorded_session_start_and_stop() {
    replay_start("start");
}

#[test]
fn recorded_session_resume_and_switch() {
    replay_start("resume");
}

#[test]
fn recorded_session_start_private_fork() {
    replay_start("fork");
}

#[test]
fn recorded_session_start_claude() {
    replay_start("agent-claude");
}

#[test]
fn recorded_session_start_codex() {
    replay_start("agent-codex");
}

#[test]
fn recorded_session_start_opencode() {
    replay_start("agent-opencode");
}

#[test]
fn recorded_session_start_cursor() {
    replay_start("agent-cursor");
}

#[test]
fn recorded_session_start_grok() {
    replay_start("agent-grok");
}

#[test]
fn recorded_session_start_omp() {
    replay_start("agent-omp");
}

#[test]
fn recorded_session_start_agy() {
    replay_start("agent-agy");
}

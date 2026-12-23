use super::{
    db_value, fixture, fs, gateway_state, serve, sql, Deserialize, Duration, HttpObservation,
    Replay,
};
use crate::worker::StopWorkers;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct TurnReplay {
    sql: Vec<String>,
    events: String,
    http: [HttpObservation; 3],
    snapshots: [Value; 2],
}

const THREAD: &str = "/api/crew/threads/turns";

#[test]
fn recorded_crew_turn() {
    let name = "TestRustCrewTurnGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: TurnReplay =
        serde_json::from_slice(&fs::read(fixture(name).join("turn.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-turn-node");
    for query in &recorded.sql {
        sql(&mut db, query);
    }
    // Undated limits are refreshed at once, sometimes before the turn reads them.
    sql(&mut db, "UPDATE limits SET collected_at=unixepoch()*1000");
    let events = replay.root().join("replay.jsonl");
    fs::write(&events, recorded.events).unwrap();
    fs::write(
        replay.root().join("CODEX_HOME/auth.json"),
        br#"{"OPENAI_API_KEY":"test-only"}"#,
    )
    .unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("CODEX_PATH", "/usr/bin/true")
        .env("AGENTPACK_TEST_CREW_POLL", "10ms")
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events);
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let get = |path| {
        let reply = HttpObservation {
            method: "GET".into(),
            path,
            request: [("Cookie".into(), "agentpack_session=owner".into())].into(),
            ..Default::default()
        }
        .request(address);
        assert_eq!(reply.status, 200);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    let post = |step: &HttpObservation| {
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{}", step.path);
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        let mut got: Value = serde_json::from_slice(&reply.body).unwrap();
        let mut want: Value = serde_json::from_str(&step.body.as_ref().unwrap()[0]).unwrap();
        if step.path.ends_with("/items") {
            for value in [&mut got, &mut want] {
                let item = value["item"]["id"].as_str().unwrap();
                assert_eq!(value["turn"]["id"], format!("route:{item}"));
                assert!(value["item"]["at"].as_str().is_some_and(|s| !s.is_empty()));
                value["item"]["id"] = json!("ITEM");
                value["item"]["at"] = json!(1);
                value["turn"]["id"] = json!("TURN");
            }
        }
        assert_eq!(got, want, "{}", step.path);
    };
    let machine = regex::Regex::new(r#"on the machine "[^"]+""#).unwrap();
    post(&recorded.http[0]);
    for (index, expected) in recorded.snapshots.iter().enumerate() {
        let turns = index + 1;
        let mut saved = loop {
            let saved = db_value(&mut db, "SELECT json_group_array(json_patch(json_object('id',id,'thread_id',thread_id,'agent_id',agent_id,'trigger_seq',trigger_seq,'chain_root',chain_root,'chain_depth',chain_depth),json_set(execution,'$.receipt',json('null')))) FROM (SELECT * FROM crew_turns WHERE thread_id='turns' ORDER BY trigger_seq,id)");
            let rows = saved.as_array().unwrap();
            if rows.len() == turns && rows.iter().all(|row| row["status"] == "completed") {
                break saved;
            }
            assert!(
                replay.started.elapsed() < Duration::from_millis(1850),
                "Crew turn {turns} did not finish: {saved}"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        let mut aliases = Vec::new();
        let chat = saved[0]["session_id"].as_str().unwrap().to_owned();
        for (i, turn) in saved.as_array_mut().unwrap().iter_mut().enumerate() {
            aliases.push((turn["id"].as_str().unwrap().to_owned(), format!("TURN{i}")));
            assert_eq!(turn["session_id"], chat);
            let started = turn["started_at"].as_i64().unwrap();
            assert!(started > 0 && turn["ended_at"].as_i64().unwrap() >= started);
            turn["started_at"] = json!(1);
            turn["ended_at"] = json!(1);
            turn["receipt"] = Value::Null;
            let usage = turn["usage"].as_object_mut().unwrap();
            for key in ["cost", "size", "used"] {
                usage.entry(key).or_insert(Value::Null);
            }
        }
        aliases.push((chat.clone(), "CHAT".into()));
        let mut timeline = get(format!("{THREAD}/items?after=0&limit=100"));
        let items = timeline["items"].as_array_mut().unwrap();
        for (i, item) in items.iter_mut().enumerate() {
            aliases.push((item["id"].as_str().unwrap().to_owned(), format!("ITEM{i}")));
            assert!(item["at"].as_str().is_some_and(|time| !time.is_empty()));
            item["at"] = json!(1);
        }
        let normalize = |data: &Value| {
            let mut raw = data
                .to_string()
                .replace(replay.home.to_str().unwrap(), "HOME");
            for (id, alias) in &aliases {
                raw = raw.replace(id, alias);
            }
            serde_json::from_str::<Value>(&raw).unwrap()
        };
        assert_eq!(normalize(&saved), expected["turns"]);
        assert_eq!(normalize(&timeline["items"]), expected["items"]);
        for (i, (id, _)) in aliases.iter().take(turns).enumerate() {
            let receipt = get(format!("{THREAD}/turns/{id}/receipt"));
            assert_eq!(receipt["turn_id"], *id);
            assert_eq!(receipt["session_id"], chat);
            assert_eq!(normalize(&receipt), expected["receipts"][i]);
        }
        let mut actual = db_value(&mut db, &format!("SELECT json_object('name',name,'harness',harness,'directory',directory,'crew_link',json(crew_link),'started_by',json(started_by),'tools',json(iif(tools,'true','false')),'code_mode',json(iif(code_mode,'true','false')),'replace_shell',json(iif(replace_shell,'true','false')),'prompts',json((SELECT json_group_array(text) FROM (SELECT json_extract(body,'$.payload.text.text') AS text FROM conversation_events WHERE session_id=s.id AND kind='prompt' ORDER BY seq)))) FROM sessions s WHERE id='{chat}'"));
        assert!(actual["started_by"]["node"]
            .as_str()
            .is_some_and(|node| !node.is_empty()));
        actual["started_by"]["node"] = json!("HOSTNAME");
        for prompt in actual["prompts"].as_array_mut().unwrap() {
            *prompt = machine
                .replace_all(prompt.as_str().unwrap(), "on the machine \"HOSTNAME\"")
                .into_owned()
                .into();
        }
        let mut wanted = expected["chats"][0].clone();
        for key in ["started_by", "crew_link"] {
            wanted[key] = serde_json::from_str(wanted[key].as_str().unwrap()).unwrap();
        }
        assert_eq!(normalize(&actual), wanted);
        let blobs = db_value(
            &mut db,
            &format!("SELECT json(count(*)) FROM blob_locations WHERE session_id='{chat}'"),
        );
        assert_eq!(blobs, index);
        if index == 0 {
            post(&recorded.http[1]);
            post(&recorded.http[2]);
        }
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

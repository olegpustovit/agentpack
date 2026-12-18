use crate::{
    db::{db_value, open_db, sql},
    fixture, fs,
    http::{gateway_state, serve},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    sync::mpsc,
};
use tiny_http::{Header, Response, Server};

const CLOSED: &str = "session-reap-closed";
const DEAD: &str = "session-reap-dead-agent";

#[derive(Deserialize)]
struct Outcome {
    ended: bool,
    hidden: bool,
    state: String,
    events: String,
}

#[derive(Deserialize)]
struct Reaper {
    node: String,
    sql: Vec<String>,
    outcomes: BTreeMap<String, Outcome>,
}

#[test]
fn recorded_session_reaper() {
    let name = "TestRustReaperGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let test: Reaper =
        serde_json::from_slice(&fs::read(fixture(name).join("reaper.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, &test.node);
    let directory = replay.root().to_str().unwrap().replace('\'', "''");
    for query in &test.sql {
        sql(
            &mut db,
            &query
                .replace("$DIR", &directory)
                .replace("$OLD", "(unixepoch()-3600)*1000000000"),
        );
    }
    let history = test.outcomes[CLOSED].events.trim().replace('\'', "''");
    sql(&mut db,&format!("INSERT INTO conversation_events(session_id,seq,body) VALUES('{CLOSED}',1,'{history}'); UPDATE sessions SET last_seq=1 WHERE id='{CLOSED}'"));
    let fake = Server::http("127.0.0.1:0").unwrap();
    let closed = "a".repeat(64);
    let dead = "b".repeat(64);
    for (id, token) in [(CLOSED, &closed), (DEAD, &dead)] {
        let dir = replay.home.join("network/sessions").join(id);
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .unwrap();
        let record = dir.join("worker.json");
        fs::write(
            &record,
            json!({"id":id,"address":fake.server_addr().to_string(),"secret":token}).to_string(),
        )
        .unwrap();
        fs::set_permissions(record, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let db_path = replay.home.join("state.db");
    let (stop, closed_connection) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let mut writer = open_db(&library, &db_path);
            sql(&mut writer, "PRAGMA synchronous=OFF");
            let mut stopped = BTreeSet::new();
            let live_bearer = format!("Bearer {closed}");
            let dead_bearer = format!("Bearer {dead}");
            while let Err(mpsc::TryRecvError::Empty) = closed_connection.try_recv() {
                let Some(req) = fake.recv_timeout(Duration::from_millis(5)).unwrap() else { continue };
                let bearer = req.headers().iter().find(|h| h.field.equiv("Authorization")).unwrap().value.as_str();
                let id = if bearer == live_bearer { CLOSED } else { assert_eq!(bearer,dead_bearer); DEAD };
                let body = match (req.method().as_str(), req.url()) {
                    ("GET", "/state") => json!({"running": id == CLOSED && !stopped.contains(CLOSED)}),
                    ("POST", "/stop") => {
                        assert!(stopped.insert(id), "reaper stopped {id} twice");
                        // The fixture worker ends its session just as Go's worker did on stop.
                        sql(&mut writer,&format!("UPDATE sessions SET ended_at=unixepoch()*1000000000,hidden=1,conversation_state='idle' WHERE id='{id}'"));
                        json!({"stopped":true})
                    }
                    (method,path) => panic!("unexpected worker request {method} {path}"),
                };
                req.respond(Response::from_string(body.to_string()).with_header(Header::from_bytes("Content-Type","application/json").unwrap())).unwrap();
            }
            stopped
        });
        let stop = stop;
        let mut command = replay.command();
        command
            .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
            .env("AGENTPACK_TEST_REAP_INTERVAL", "30ms");
        // Make the replicated close visible to the immediate startup pass.
        sql(
            &mut db,
            &format!("UPDATE sessions SET closed_at=unixepoch()*1000000000 WHERE id='{CLOSED}'"),
        );
        let (gateway, _) = serve(command);
        let clock = regex::Regex::new(r#""ts":[0-9]+|"trace_id":"[0-9a-f]+""#).unwrap();
        let normalize = |line: &str| {
            serde_json::from_str::<Value>(&clock.replace_all(line, r#""ts":0"#)).unwrap()
        };
        for (id, expected) in &test.outcomes {
            let query = format!("SELECT json_array(ended_at>0,hidden,conversation_state,json((SELECT json_group_array(body) FROM (SELECT body FROM conversation_events WHERE session_id='{id}' ORDER BY seq)))) FROM sessions WHERE id='{id}'");
            let events: Vec<_> = expected.events.lines().map(normalize).collect();
            loop {
                let value = db_value(&mut db, &query);
                let observed: Vec<_> = value[3]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|event| normalize(event.as_str().unwrap()))
                    .collect();
                if value[0] == i32::from(expected.ended)
                    && value[1] == i32::from(expected.hidden)
                    && value[2] == expected.state
                    && observed == events
                {
                    break;
                }
                assert!(
                    replay.started.elapsed() < Duration::from_millis(1750),
                    "{id} did not reach its recorded outcome: {value}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        drop(gateway);
        stop.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), BTreeSet::from([CLOSED, DEAD]));
    });
    replay.check_budget(name);
}

#[test]
fn recorded_session_auto_resume() {
    use super::StopWorkers;
    use std::os::unix::fs::MetadataExt;

    #[derive(Deserialize)]
    struct AutoResume {
        node: String,
        sql: Vec<String>,
        events: String,
        query: String,
        want: Value,
    }

    let name = "TestRustAutoResumeGoParity";
    let mut replay = Replay::new();
    let directory = replay.root().canonicalize().unwrap();
    replay.home = directory.join("rust");
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let observed: AutoResume =
        serde_json::from_slice(&fs::read(fixture(name).join("auto-resume.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, &observed.node);
    let folder = format!("{:x}", fs::metadata(&directory).unwrap().ino());
    let directory_string = directory.to_str().unwrap().replace('\'', "''");
    for query in &observed.sql {
        sql(
            &mut db,
            &query
                .replace("$DIR", &directory_string)
                .replace("$FOLDER", &folder)
                .replace("$ENDED", "(unixepoch()-1)*1000000000"),
        );
    }
    let events_path = directory.join("acp.jsonl");
    fs::write(&events_path, observed.events).unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", events_path)
        .env("AGENTPACK_TEST_REAP_INTERVAL", "30ms");
    let (gateway, _) = serve(command);
    let workers = StopWorkers(&replay.home);
    loop {
        let current = db_value(&mut db, &observed.query);
        if current == observed.want {
            break;
        }
        assert!(
            replay.started.elapsed() < Duration::from_millis(1800),
            "interrupted session did not resume once: {current}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

use super::{
    db_value, fixture, fs, gateway_state, open_db, recording, serve, sql, CrewSeed, Deserialize,
    Duration, HttpObservation, Replay,
};
use crate::{libraries::Handle, worker::mock_worker_record};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};
use tiny_http::{Response, Server};

#[derive(Deserialize)]
struct Guards {
    safety: Vec<HttpObservation>,
    captures: BTreeMap<usize, Vec<String>>,
    active_path: String,
    race_path: String,
}

#[derive(Clone, Copy)]
enum Case {
    Refuse,
    Archive,
    Stop,
    Guard,
    Race,
}

fn compare_step(step: &HttpObservation, address: std::net::SocketAddr, node_token: &str) {
    let input = if step.input == "$OVERSIZE_TITLE" {
        "x".repeat((128 << 10) + 1)
    } else {
        step.input.clone()
    };
    let request = HttpObservation {
        method: step.method.clone(),
        path: step.path.clone(),
        input,
        request: step
            .request
            .iter()
            .map(|(key, value)| (key.clone(), value.replace("$NODE_TOKEN", node_token)))
            .collect(),
        ..Default::default()
    };
    let reply = request.request(address);
    assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
    assert_eq!(
        [String::from_utf8(reply.body).unwrap()],
        step.body.as_ref().unwrap().as_slice(),
        "{} {}",
        step.method,
        step.path
    );
}

fn check_capture(db: &mut Handle, cursor: i64, tables: &[String]) -> i64 {
    let query = format!(
        r#"WITH changes AS (SELECT * FROM sync_log WHERE batch>{cursor} AND "table" GLOB 'crew_*')
        SELECT json_array((SELECT count(DISTINCT batch) FROM changes),
        json((SELECT json_group_array(name) FROM (SELECT DISTINCT "table" AS name FROM changes ORDER BY name))),
        (SELECT count(*) FROM changes WHERE node<>'fixture-archive-node'),coalesce((SELECT max(id) FROM sync_batches),0))"#
    );
    let capture = db_value(db, &query);
    let mut names = tables.to_vec();
    names.sort();
    assert_eq!(capture[0], usize::from(!tables.is_empty()));
    assert_eq!(capture[1], json!(names));
    assert_eq!(capture[2], 0);
    capture[3].as_i64().unwrap()
}

fn replay_archive(case: Case) {
    let name = "TestRustCrewArchiveGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let setup: CrewSeed =
        serde_json::from_slice(&fs::read(fixture(name).join("crew.json")).unwrap()).unwrap();
    let guards: Guards =
        serde_json::from_slice(&fs::read(fixture(name).join("guards.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, &setup.node);
    for query in &setup.sql {
        sql(&mut db, query);
    }
    let cursor = "SELECT json(coalesce((SELECT max(id) FROM sync_batches),0))";
    let mut version = db_value(&mut db, cursor).as_i64().unwrap();
    let secret = "a".repeat(64);
    let target = match case {
        Case::Guard => Some((
            "session-active",
            guards.active_path.as_str(),
            &[202u16, 204][..],
        )),
        Case::Race => Some((
            "session-active-race",
            guards.race_path.as_str(),
            &[204u16][..],
        )),
        _ => None,
    };
    let server = target.map(|(session, _, _)| {
        let server = Server::http("127.0.0.1:0").unwrap();
        mock_worker_record(
            &replay.home,
            session,
            session,
            server.server_addr().to_ip().unwrap(),
            &secret,
        );
        server
    });
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    let compared: Vec<HttpObservation> = recording(name, "http.json");
    let range = match case {
        Case::Refuse => 0..6,
        Case::Archive => 6..9,
        Case::Stop => 9..11,
        Case::Guard => 11..13,
        Case::Race => 0..0,
    };
    let calls = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        if let (Some((_, path, statuses)), Some(server)) = (target, server) {
            let calls = &calls;
            let library = &library;
            let database_path = replay.home.join("state.db");
            scope.spawn(move || {
                let mut race_db = open_db(library, &database_path);
                let authorization = format!("Bearer {secret}");
                for status in statuses {
                    let deadline = std::time::Instant::now() + Duration::from_millis(850);
                    let request = loop {
                        let wait = deadline.saturating_duration_since(std::time::Instant::now());
                        let request = server.recv_timeout(wait).unwrap().expect("missing Crew attempt guard");
                        assert!(request.headers().iter().any(|h| h.field.equiv("Authorization") && h.value.as_str() == authorization));
                        assert!(request.headers().iter().all(|h| !h.field.equiv("Cookie")));
                        if request.method().as_str() == "GET" && request.url() == "/state" {
                            request.respond(Response::from_string(r#"{"running":true}"#)).unwrap();
                            continue;
                        }
                        break request;
                    };
                    assert_eq!(request.method().as_str(), "DELETE");
                    assert_eq!(request.url(), path);
                    calls.fetch_add(1, Ordering::Release);
                    if matches!(case, Case::Race) {
                        sql(&mut race_db, "UPDATE crew_turns SET execution=json_set(execution,'$.attempt',2,'$.rev',4) WHERE account='owner-fixture' AND id='active-race-working'");
                    }
                    request.respond(Response::empty(*status)).unwrap();
                }
            });
        }
        if matches!(case, Case::Refuse) {
            let query = "SELECT json_group_array(json_array(t.id,t.spec,c.id,c.execution)) FROM crew_threads t JOIN crew_turns c ON c.thread_id=t.id WHERE t.id IN ('archive','busy','waiting-live','waiting-unresolved') ORDER BY t.id,c.id";
            let before = db_value(&mut db, query);
            for step in &guards.safety[..8] {
                compare_step(step, address, token);
            }
            assert_eq!(db_value(&mut db, query), before);
        } else if matches!(case, Case::Race) {
            compare_step(&guards.safety[8], address, token);
            assert_eq!(db_value(&mut db, "SELECT json_array(coalesce(json_extract(t.spec,'$.archived_at'),0),json_extract(c.execution,'$.status'),json_extract(c.execution,'$.attempt'),json_extract(c.execution,'$.rev')) FROM crew_threads t JOIN crew_turns c ON c.thread_id=t.id WHERE t.id='active-race'"), json!([0, "running", 2, 4]));
        }
        for index in range {
            compare_step(&compared[index], address, token);
            if index == 11 {
                assert_eq!(calls.load(Ordering::Acquire), 0);
            }
            for checkpoint in setup
                .state
                .iter()
                .filter(|step| step.after_http == index + 1)
            {
                assert_eq!(
                    db_value(&mut db, &checkpoint.query),
                    checkpoint.want,
                    "{}",
                    compared[index].path
                );
            }
            if let Some(tables) = guards.captures.get(&(index + 1)) {
                version = check_capture(&mut db, version, tables);
            }
        }
    });
    if let Some((_, _, statuses)) = target {
        assert_eq!(calls.load(Ordering::Acquire), statuses.len());
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_crew_archive_refusals() {
    replay_archive(Case::Refuse);
}

#[test]
fn recorded_crew_archive() {
    replay_archive(Case::Archive);
}

#[test]
fn recorded_crew_archive_stop() {
    replay_archive(Case::Stop);
}

#[test]
fn recorded_crew_archive_guard() {
    replay_archive(Case::Guard);
}

#[test]
fn recorded_crew_archive_stale_guard() {
    replay_archive(Case::Race);
}

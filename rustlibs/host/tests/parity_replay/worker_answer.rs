use crate::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation, HttpReply},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    sync::mpsc,
};
use tiny_http::{Header, Request, Response, Server};

#[derive(Deserialize)]
struct Answers {
    sql: Vec<String>,
    before: Vec<HttpObservation>,
    race: [HttpObservation; 5],
    after: Vec<HttpObservation>,
    worker: Vec<HttpObservation>,
    result_counts: BTreeMap<String, usize>,
}

fn assert_reply(step: &HttpObservation, reply: &HttpReply) {
    assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
    assert_eq!([reply.header("Content-Type")].as_slice(), step.headers);
    assert_eq!(
        std::str::from_utf8(&reply.body).unwrap(),
        step.body.as_ref().unwrap()[0]
    );
}

fn respond(req: Request, step: &HttpObservation) {
    let mut reply = Response::from_data(step.body.as_ref().unwrap()[0].as_bytes().to_vec())
        .with_status_code(step.status);
    let content_type = &step.headers[0];
    if !content_type.is_empty() {
        reply =
            reply.with_header(Header::from_bytes("Content-Type", content_type.as_str()).unwrap());
    }
    req.respond(reply).unwrap();
}

fn replay_worker_answers(rejections: bool) {
    let name = "TestRustWorkerAnswerGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut test: Answers =
        serde_json::from_slice(&fs::read(fixture(name).join("answer.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &test.sql {
        sql(&mut db, query);
    }
    drop(db);
    let fake = Server::http("127.0.0.1:0").unwrap();
    let secret = "f".repeat(64);
    for id in ["session-cancel-fixture", "session-cancel-remote"] {
        let dir = replay.home.join("network/sessions").join(id);
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dir)
            .unwrap();
        let record = dir.join("worker.json");
        fs::write(&record, json!({"id":id,"address":fake.server_addr().to_string(),"secret":secret,"pid":std::process::id()}).to_string()).unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    for step in test
        .before
        .iter_mut()
        .chain(&mut test.race)
        .chain(&mut test.after)
    {
        for header in step.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", token);
        }
        if step.input == "$OVERSIZED_WHITESPACE" {
            step.input = " ".repeat((1 << 20) + 1);
        }
    }
    let winner = &test.race[0];
    let first = test
        .worker
        .iter()
        .position(|step| step.input == winner.input)
        .unwrap();
    let worker = if rejections {
        &test.worker[..first]
    } else {
        &test.worker[first..]
    };
    std::thread::scope(|scope| {
        let (entered, wait) = mpsc::sync_channel(1);
        let (release, proceed) = mpsc::sync_channel(1);
        let (stop, closed) = mpsc::sync_channel(1);
        let task = scope.spawn(move || {
            let authorization = format!("Bearer {secret}");
            let mut queue = worker.iter();
            let mut pending = None;
            let mut counts = BTreeMap::<String, usize>::new();
            while let Err(mpsc::TryRecvError::Empty) = closed.try_recv() {
                if pending.is_some() && proceed.try_recv().is_ok() {
                    let (req, expected) = pending.take().unwrap();
                    respond(req, expected);
                }
                let Some(mut req) = fake.recv_timeout(Duration::from_millis(5)).unwrap() else {
                    continue;
                };
                let header = |key| {
                    req.headers()
                        .iter()
                        .find(|header| header.field.equiv(key))
                        .map(|header| header.value.as_str())
                };
                assert_eq!(header("Authorization"), Some(authorization.as_str()));
                assert!(header("Origin").is_none() && header("Cookie").is_none());
                if req.url() == "/state" {
                    req.respond(Response::from_string(r#"{"running":true}"#))
                        .unwrap();
                    continue;
                }
                let expected = queue.next().expect("unexpected private worker request");
                assert_eq!(req.url().trim_end_matches('?'), expected.path);
                assert_eq!(req.method().as_str(), expected.method);
                let mut input = String::new();
                req.as_reader().read_to_string(&mut input).unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&input).unwrap(),
                    serde_json::from_str::<Value>(&expected.input).unwrap()
                );
                if expected.status == 200 {
                    let kind = if expected.path.ends_with("/permission") {
                        "permission_result"
                    } else {
                        "elicitation_result"
                    };
                    *counts.entry(kind.to_owned()).or_default() += 1;
                }
                if expected.input == winner.input {
                    assert!(pending.replace((req, expected)).is_none());
                    entered.send(()).unwrap();
                } else {
                    respond(req, expected);
                }
            }
            assert!(
                pending.is_none() && queue.next().is_none(),
                "unreplayed private worker request"
            );
            counts
        });
        // Disconnect the fixture listener before joining the scoped thread on unwind.
        let stop = stop;
        let call = |step: &HttpObservation| assert_reply(step, &step.request(address));
        if rejections {
            for step in &test.before {
                call(step);
            }
        } else {
            let won = scope.spawn(|| winner.request(address));
            wait.recv_timeout(Duration::from_secs(1)).unwrap();
            let result = std::panic::catch_unwind(|| {
                call(&test.race[1]);
                call(&test.race[2]);
            });
            // Release the first call even if the duplicate or health assertion failed.
            release.send(()).unwrap();
            if let Err(failure) = result {
                std::panic::resume_unwind(failure);
            }
            assert_reply(winner, &won.join().unwrap());
            for step in test.race[3..].iter().chain(&test.after) {
                call(step);
            }
        }
        stop.send(()).unwrap();
        let counts = task.join().unwrap();
        if rejections {
            assert!(counts.is_empty());
        } else {
            for key in ["permission_result", "elicitation_result"] {
                assert_eq!(counts[key], test.result_counts[key]);
            }
        }
    });
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_answer_rejections() {
    replay_worker_answers(true);
}

#[test]
fn recorded_worker_answers() {
    replay_worker_answers(false);
}

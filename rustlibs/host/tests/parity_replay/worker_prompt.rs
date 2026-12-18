use super::{assert_worker_reply, mock_worker_record, send_worker_reply};
use crate::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::sync::mpsc;
use tiny_http::{Request, Response, Server};

#[derive(Deserialize)]
struct Prompts {
    sql: Vec<String>,
    denials: usize,
    public: Vec<HttpObservation>,
    race: [HttpObservation; 2],
    health: HttpObservation,
    worker: Vec<HttpObservation>,
}

#[derive(Clone, Copy)]
enum Case {
    Rejections,
    Capacity,
    Queue,
}

const SLOTS: usize = 8;

fn assert_worker_request(request: &mut Request, step: &HttpObservation) {
    assert_eq!(request.url().trim_end_matches('?'), step.path);
    assert_eq!(request.method().as_str(), step.method);
    let key = request
        .headers()
        .iter()
        .find(|h| h.field.equiv("Idempotency-Key"))
        .map_or("", |h| h.value.as_str());
    assert_eq!(key, step.request["Idempotency-Key"]);
    let mut body = String::new();
    request.as_reader().read_to_string(&mut body).unwrap();
    if step.input.is_empty() {
        assert!(body.is_empty());
    } else {
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            serde_json::from_str::<Value>(&step.input).unwrap()
        );
    }
}

fn replay_worker_prompts(case: Case) {
    let name = "TestRustWorkerPromptGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut test: Prompts =
        serde_json::from_slice(&fs::read(fixture(name).join("prompt.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &test.sql {
        sql(&mut db, query);
    }
    drop(db);
    let server = Server::http("127.0.0.1:0").unwrap();
    let worker_address = server.server_addr().to_ip().unwrap();
    let secret = "d".repeat(64);
    for id in ["session-cancel-fixture", "session-cancel-remote"] {
        mock_worker_record(&replay.home, id, id, worker_address, &secret);
    }
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    for step in test.public.iter_mut().chain(&mut test.race) {
        for header in step.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", token);
        }
        if step.input == "$OVERSIZED_WHITESPACE" {
            step.input = " ".repeat((1 << 20) + 1);
        }
    }
    let first = test
        .public
        .iter()
        .position(|step| step.status < 400)
        .unwrap();
    assert!(first >= test.denials);
    let [same, repeated, queued @ ..] = test.worker.as_slice() else {
        panic!("missing worker prompt records");
    };
    assert_eq!(same.path, repeated.path);
    assert_eq!(same.request, repeated.request);
    assert_eq!(same.input, repeated.input);
    assert_eq!(same.body, repeated.body);
    let (arrived, wait) = mpsc::channel::<()>();
    let (release, proceed) = mpsc::sync_channel::<()>(1);
    let (stop, closed) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || {
            let authorization = format!("Bearer {secret}");
            let mut queue = queued.iter();
            let mut pending = Vec::new();
            let mut calls = 0;
            while let Err(mpsc::TryRecvError::Empty) = closed.try_recv() {
                if proceed.try_recv().is_ok() {
                    for req in pending.drain(..) {
                        send_worker_reply(req, same);
                    }
                }
                let Some(mut req) = server.recv_timeout(Duration::from_millis(5)).unwrap() else {
                    continue;
                };
                let header = |name| {
                    req.headers()
                        .iter()
                        .find(|h| h.field.equiv(name))
                        .map(|h| h.value.as_str())
                };
                assert_eq!(header("Authorization"), Some(authorization.as_str()));
                for name in [
                    "Cookie",
                    "Origin",
                    "X-Agentpack-From",
                    "X-Agentpack-Mentions",
                ] {
                    assert!(header(name).is_none(), "worker received {name}");
                }
                if req.url() == "/state" {
                    req.respond(Response::from_string(r#"{"running":true}"#))
                        .unwrap();
                    continue;
                }
                calls += 1;
                match case {
                    Case::Rejections => panic!("rejected prompt reached the worker"),
                    Case::Capacity => {
                        assert!(calls <= SLOTS, "prompt above capacity reached the worker");
                        assert_worker_request(&mut req, same);
                        pending.push(req);
                        arrived.send(()).unwrap();
                    }
                    Case::Queue => {
                        let expected = queue.next().expect("unexpected worker queue request");
                        assert_worker_request(&mut req, expected);
                        send_worker_reply(req, expected);
                    }
                }
            }
            assert!(pending.is_empty(), "prompt did not get its recorded reply");
            calls
        });
        let stop = stop;
        let check = |step: &HttpObservation| assert_worker_reply(step, &step.request(address));
        let expected = match case {
            Case::Rejections => {
                for step in &test.public[..first] {
                    check(step);
                }
                0
            }
            Case::Queue => {
                for step in &test.public[first..] {
                    check(step);
                }
                queued.len()
            }
            Case::Capacity => {
                let callers = (0..SLOTS)
                    .map(|i| {
                        let step = &test.race[i % test.race.len()];
                        scope.spawn(move || (step, step.request(address)))
                    })
                    .collect::<Vec<_>>();
                let check_capacity = std::panic::catch_unwind(|| {
                    for _ in 0..SLOTS {
                        wait.recv_timeout(Duration::from_millis(750)).unwrap();
                    }
                    check(&test.health);
                    let owner = &test.race[1];
                    let mut overflow = HttpObservation {
                        method: owner.method.clone(),
                        path: owner.path.clone(),
                        input: owner.input.clone(),
                        request: owner.request.clone(),
                        ..Default::default()
                    };
                    overflow
                        .request
                        .insert("Idempotency-Key".into(), "fixture-prompt-overflow".into());
                    assert_eq!(overflow.request(address).status, 503);
                });
                release.send(()).unwrap();
                if let Err(failure) = check_capacity {
                    std::panic::resume_unwind(failure);
                }
                for caller in callers {
                    let (step, reply) = caller.join().unwrap();
                    assert_worker_reply(step, &reply);
                }
                SLOTS
            }
        };
        stop.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), expected);
    });
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_prompt_rejections() {
    replay_worker_prompts(Case::Rejections);
}

#[test]
fn recorded_worker_prompt_capacity() {
    replay_worker_prompts(Case::Capacity);
}

#[test]
fn recorded_worker_prompt_queue() {
    replay_worker_prompts(Case::Queue);
}

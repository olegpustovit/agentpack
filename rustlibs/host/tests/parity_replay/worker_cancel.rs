use crate::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    net::SocketAddr,
    os::unix::fs::{symlink, DirBuilderExt, PermissionsExt},
};
use tiny_http::{Header, Response, Server};

#[derive(Deserialize)]
struct Cancellation {
    sql: Vec<String>,
    public: Vec<HttpObservation>,
    private: Vec<HttpObservation>,
    denials: usize,
    cancels: usize,
}

const SESSION: &str = "session-cancel-fixture";
const CANCEL: &str = "/api/sessions/session-cancel-fixture/conversation/cancel";
const SECRET: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn record(
    home: &std::path::Path,
    directory: &str,
    id: &str,
    address: SocketAddr,
) -> std::path::PathBuf {
    let dir = home.join("network/sessions").join(directory);
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)
        .unwrap();
    let path = dir.join("worker.json");
    fs::write(
        &path,
        json!({"id":id,"address":address.to_string(),"secret":SECRET,"pid":std::process::id()})
            .to_string(),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    path
}

fn replay_worker_cancellation(denials: bool) {
    let name = "TestRustWorkerCancellationGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut test: Cancellation =
        serde_json::from_slice(&fs::read(fixture(name).join("cancel.json")).unwrap()).unwrap();
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    for query in &test.sql {
        sql(&mut db, query);
    }
    drop(db);
    let fake = Server::http("127.0.0.1:0").unwrap();
    let worker_address = fake.server_addr().to_ip().unwrap();
    let worker_file = record(&replay.home, SESSION, SESSION, worker_address);
    record(
        &replay.home,
        "session-cancel-wrong-record",
        SESSION,
        worker_address,
    );
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (gateway, address) = serve(command);
    let node: Value =
        serde_json::from_slice(&fs::read(replay.home.join("network/node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    let call = |step: &mut HttpObservation| {
        for header in step.request.values_mut() {
            *header = header.replace("$NODE_TOKEN", token);
        }
        if step.input == "$OVERSIZED_WHITESPACE" {
            step.input = " ".repeat(4097);
        }
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        assert_eq!([reply.header("Content-Type")].as_slice(), step.headers);
        assert_eq!(
            std::str::from_utf8(&reply.body).unwrap(),
            step.body.as_ref().unwrap()[0]
        );
    };
    let (stop, closed) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let private = if denials { &[][..] } else { &test.private };
        let worker = scope.spawn(move || {
            let authorization = format!("Bearer {SECRET}");
            // Rust applies the size limit before opening the private endpoint.
            let mut messages = private
                .iter()
                .filter(|step| step.input != "$OVERSIZED_WHITESPACE");
            let mut cancels = 0;
            while let Err(std::sync::mpsc::TryRecvError::Empty) = closed.try_recv() {
                let Some(mut req) = fake.recv_timeout(Duration::from_millis(5)).unwrap() else {
                    continue;
                };
                let header = |name| {
                    req.headers()
                        .iter()
                        .find(|h| h.field.equiv(name))
                        .map(|h| h.value.as_str())
                };
                assert_eq!(header("Authorization"), Some(authorization.as_str()));
                assert!(header("Origin").is_none() && header("Cookie").is_none());
                if req.url() == "/state" {
                    req.respond(Response::from_string(r#"{"running":true}"#))
                        .unwrap();
                    continue;
                }
                let step = messages.next().expect("unexpected worker request");
                assert_eq!(req.url().trim_end_matches('?'), step.path);
                assert_eq!(req.method().as_str(), step.method);
                assert_eq!(
                    header("Idempotency-Key").unwrap_or(""),
                    step.request["Idempotency-Key"]
                );
                let mut input = String::new();
                req.as_reader().read_to_string(&mut input).unwrap();
                let got = serde_json::from_str::<Value>(&input);
                let want = serde_json::from_str::<Value>(&step.input);
                match (got, want) {
                    (Ok(got), Ok(want)) => assert_eq!(got, want),
                    _ => assert_eq!(input, step.input),
                }
                if step.path == "/conversation/cancel" && step.status == 200 {
                    cancels += 1;
                }
                let reply = Response::from_string(step.body.as_ref().unwrap()[0].clone())
                    .with_status_code(step.status)
                    .with_header(
                        Header::from_bytes("Content-Type", step.headers[0].as_str()).unwrap(),
                    );
                req.respond(reply).unwrap();
            }
            assert!(messages.next().is_none(), "unreplayed worker request");
            cancels
        });
        let stop = stop;
        if denials {
            for step in &mut test.public[..test.denials] {
                call(step);
            }
            let post = |path: &str, fields: &[(&str, &str)]| {
                HttpObservation {
                    method: "POST".into(),
                    path: path.into(),
                    request: fields
                        .iter()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect(),
                    ..Default::default()
                }
                .request(address)
                .status
            };
            let owner = [("Origin", "$ORIGIN"), ("Cookie", "agentpack_session=owner")];
            assert_eq!(
                post(
                    CANCEL,
                    &[
                        ("Origin", "$ORIGIN"),
                        ("Authorization", &format!("Bearer {SECRET}"))
                    ]
                ),
                401
            );
            assert_eq!(
                post(
                    CANCEL,
                    &[
                        ("X-Forwarded-Host", "outside.example"),
                        ("Authorization", &format!("Bearer {token}"))
                    ]
                ),
                403
            );
            assert_eq!(
                post(
                    "/api/sessions/session-%2Fcancel/conversation/cancel",
                    &owner
                ),
                404
            );
            fs::set_permissions(&worker_file, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(post(CANCEL, &owner), 404);
            let alias = record(
                &replay.root().join("outside"),
                "session-cancel-alias",
                "session-cancel-alias",
                worker_address,
            );
            symlink(
                alias.parent().unwrap(),
                replay.home.join("network/sessions/session-cancel-alias"),
            )
            .unwrap();
            assert_eq!(
                post(
                    "/api/sessions/session-cancel-alias/conversation/cancel",
                    &owner
                ),
                404
            );
        } else {
            for step in &mut test.public[test.denials..] {
                call(step);
            }
            let redirect = Server::http("127.0.0.1:0").unwrap();
            let target = Server::http("127.0.0.1:0").unwrap();
            let id = "session-cancel-redirect";
            record(
                &replay.home,
                id,
                id,
                redirect.server_addr().to_ip().unwrap(),
            );
            let target_url = format!("http://{}/", target.server_addr());
            let (done, redirect_done) = std::sync::mpsc::channel::<()>();
            let redirect_handle = scope.spawn(move || {
                while let Err(std::sync::mpsc::TryRecvError::Empty) = redirect_done.try_recv() {
                    if let Some(req) = redirect.recv_timeout(Duration::from_millis(5)).unwrap() {
                        req.respond(Response::empty(307).with_header(
                            Header::from_bytes("Location", target_url.as_str()).unwrap(),
                        ))
                        .unwrap();
                    }
                }
            });
            let done = done;
            let status = HttpObservation {
                method: "POST".into(),
                path: format!("/api/sessions/{id}/conversation/cancel"),
                request: [
                    ("Origin".into(), "$ORIGIN".into()),
                    ("Cookie".into(), "agentpack_session=owner".into()),
                ]
                .into(),
                ..Default::default()
            }
            .request(address)
            .status;
            done.send(()).unwrap();
            redirect_handle.join().unwrap();
            assert_eq!(status, 502);
            assert!(
                target.try_recv().unwrap().is_none(),
                "forwarded worker credentials to redirect"
            );
        }
        stop.send(()).unwrap();
        assert_eq!(
            worker.join().unwrap(),
            if denials { 0 } else { test.cancels }
        );
    });
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worker_cancel_denials() {
    replay_worker_cancellation(true);
}

#[test]
fn recorded_worker_cancel_delivery() {
    replay_worker_cancellation(false);
}

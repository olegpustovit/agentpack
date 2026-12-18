use super::{recording, Observation, Replay};

#[cfg(unix)]
#[test]
fn recorded_hook_session_state() {
    use super::{fs, json, Deserialize, Duration};
    #[derive(Deserialize)]
    struct Report {
        command: Observation,
        report: Option<serde_json::Value>,
    }
    let name = "TestRustHookSessionStateGoParity";
    let replay = Replay::new();
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let address = server.server_addr().to_ip().unwrap();
    let secret = "a".repeat(64);
    let id = "session-fixture";
    let dir = replay.home.join("network/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("worker.json"),
        json!({"id": id, "address": address.to_string(), "secret": secret}).to_string(),
    )
    .unwrap();
    let (send, reports) = std::sync::mpsc::channel();
    let (stop, closed) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let authorization = format!("Bearer {secret}");
            // Channel disconnect also stops the listener when an assertion unwinds.
            loop {
                match closed.try_recv() {
                    Err(std::sync::mpsc::TryRecvError::Empty) => (),
                    _ => return,
                }
                let Some(mut req) = server.recv_timeout(Duration::from_millis(10)).unwrap() else {
                    continue;
                };
                assert_eq!(req.url(), "/agent-state");
                assert_eq!(req.method(), &tiny_http::Method::Post);
                assert!(req
                    .headers()
                    .iter()
                    .any(|header| header.field.equiv("Authorization")
                        && header.value.as_str() == authorization));
                let body: serde_json::Value = serde_json::from_reader(req.as_reader()).unwrap();
                send.send(body).unwrap();
                req.respond(tiny_http::Response::empty(204)).unwrap();
            }
        });
        let stop = stop;
        for item in recording::<Report>(name, "worker.json") {
            let mut command = replay.command();
            command.args(&item.command.args);
            let stderr = item.command.check(name, command);
            assert!(stderr.is_empty(), "{stderr}");
            assert_eq!(reports.try_recv().ok(), item.report);
            assert!(
                reports.try_recv().is_err(),
                "duplicate session state report"
            );
        }
        stop.send(()).unwrap();
    });
    replay.check_budget(name);
}

#[test]
fn recorded_worker_signal() {
    let name = "TestRustWorkerSignalGoParity";
    let replay = Replay::new();
    for observation in recording::<Observation>(name, "commands.json") {
        let mut command = replay.command();
        command.args(&observation.args);
        observation.check(name, command);
    }
    replay.check_budget(name);
}

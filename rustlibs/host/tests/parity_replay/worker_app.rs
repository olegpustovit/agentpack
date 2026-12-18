use crate::{
    db::{db_value, init_db, sql},
    fixture, fs,
    http::{announce, HttpObservation},
    json, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader},
    os::unix::fs::MetadataExt,
};

#[derive(Deserialize)]
struct Step {
    method: String,
    path: String,
    status: u16,
}

struct AppStop {
    agent: ureq::Agent,
    url: String,
    auth: String,
    pending: bool,
}

impl Drop for AppStop {
    fn drop(&mut self) {
        if self.pending {
            let _ = self
                .agent
                .post(format!("{}/stop", self.url))
                .header("Authorization", &self.auth)
                .send_empty();
        }
    }
}

#[test]
fn recorded_worker_app() {
    #[derive(Deserialize)]
    struct Recorded {
        command: String,
        steps: Vec<Step>,
        stream_marker: String,
        tail: Value,
        saved_text: String,
        state: String,
    }
    let name = "TestRustWorkerAppGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: Recorded =
        serde_json::from_slice(&fs::read(fixture(name).join("app.json")).unwrap()).unwrap();
    let checkout = replay.root().join("checkout");
    fs::create_dir(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let folder = format!("{:x}", fs::metadata(&checkout).unwrap().ino());
    let id = "session-0123456789abcdef0123456789abcdef";
    let mut db = init_db(&replay, &library);
    sql(&mut db, &format!("UPDATE local_node SET node_id='fixture-app' WHERE id=1; INSERT INTO app_instances(node_id,directory,name,project_key,run_id,account_id,state,port,url_path,started_at,updated_at) VALUES('fixture-app','{}','sample','fixture','{id}','owner','preparing',0,'/',1,1)", checkout.to_str().unwrap().replace('\'', "''")));
    let input = json!({"app": {
        "RunID":id, "FolderID":folder, "CwdID":folder, "Checkout":checkout,
        "Worktree":"", "Spec":{"run": recorded.command}, "Plain":null, "Secrets":null,
        "SkipPrepare":false,
    }});
    let mut command = replay.command();
    command.arg("session-worker");
    let (mut worker, announced) = announce(command, Some(input.to_string().as_bytes()));
    assert_eq!(announced.trim(), id);
    let directory = replay.home.join("network/apps").join(id);
    let record: Value =
        serde_json::from_slice(&fs::read(directory.join("worker.json")).unwrap()).unwrap();
    let address: std::net::SocketAddr = record["address"].as_str().unwrap().parse().unwrap();
    assert!(address.ip().is_loopback());
    let auth = format!("Bearer {}", record["secret"].as_str().unwrap());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(650)))
        .proxy(None)
        .build()
        .into();
    let mut cleanup = AppStop {
        agent,
        url: format!("http://{address}"),
        auth,
        pending: true,
    };
    for step in &recorded.steps {
        if step.path == "/logs?follow=1" {
            let mut stream = cleanup
                .agent
                .get(format!("{}{}", cleanup.url, step.path))
                .header("Authorization", &cleanup.auth)
                .call()
                .unwrap();
            assert_eq!(stream.status().as_u16(), step.status);
            let reader = BufReader::new(stream.body_mut().as_reader());
            assert!(reader
                .lines()
                .map_while(Result::ok)
                .any(|line| line.contains(&recorded.stream_marker)));
            continue;
        }
        let reply = HttpObservation {
            method: step.method.clone(),
            path: step.path.clone(),
            request: [("Authorization".into(), cleanup.auth.clone())].into(),
            ..Default::default()
        }
        .request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        if step.path == "/logs?max_bytes=12" {
            let actual: Value = serde_json::from_slice(&reply.body).unwrap();
            assert_eq!(actual["text"], recorded.tail["text"]);
            assert_eq!(actual["truncated"], recorded.tail["truncated"]);
        } else if step.path == "/stop" {
            cleanup.pending = false;
        }
    }
    assert!(!cleanup.pending);
    assert!(worker.wait_for_exit(Duration::from_millis(600)).success());
    let state = db_value(
        &mut db,
        "SELECT json_array(state,port>0) FROM app_instances WHERE name='sample'",
    );
    assert_eq!(state, json!([recorded.state, 1]));
    let tail: Value =
        serde_json::from_slice(&fs::read(directory.join("tail.json")).unwrap()).unwrap();
    assert!(tail["text"]
        .as_str()
        .unwrap()
        .ends_with(&recorded.saved_text));
    assert!(!directory.join("worker.json").exists());
    replay.check_budget(name);
}

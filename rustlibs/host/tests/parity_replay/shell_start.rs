use super::StopWorkers;
use crate::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpStream},
    os::unix::fs::{MetadataExt, PermissionsExt},
};
use tungstenite::client::IntoClientRequest;

#[derive(Deserialize)]
struct Shell {
    node: String,
    sql: Vec<String>,
    script: String,
    denials: Vec<HttpObservation>,
    runs: [Run; 2],
}

#[derive(Deserialize)]
struct Run {
    start: HttpObservation,
    related: Option<HttpObservation>,
    input: HttpObservation,
    fields: BTreeMap<String, String>,
    attached: String,
}

fn replay_shell(index: Option<usize>) {
    let name = "TestRustShellStartGoParity";
    let mut replay = Replay::new();
    replay.home = replay.root().canonicalize().unwrap().join("rust");
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut test: Shell =
        serde_json::from_slice(&fs::read(fixture(name).join("shell.json")).unwrap()).unwrap();
    let workspace = replay.root().canonicalize().unwrap();
    let folder = format!("{:x}", fs::metadata(&workspace).unwrap().ino());
    let user_home = workspace.join("HOME");
    let shell = workspace.join("login-shell");
    fs::write(&shell, test.script).unwrap();
    fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
    let mut db = gateway_state(&replay, &library, &test.node);
    for query in &test.sql {
        sql(
            &mut db,
            &query
                .replace(
                    "$WORKSPACE",
                    &workspace.to_str().unwrap().replace('\'', "''"),
                )
                .replace("$FOLDER", &folder),
        );
    }
    drop(db);
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("SHELL", shell)
        .env("HOME", &user_home)
        .env("USERPROFILE", &user_home);
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let call = |step: &HttpObservation| {
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        if let Some(expected) = &step.body {
            assert_eq!(
                std::str::from_utf8(&reply.body).unwrap(),
                expected[0],
                "{}",
                step.path
            );
        }
        reply.body
    };
    if let Some(index) = index {
        let run = &mut test.runs[index];
        // The app names every machine by ID, the gateway it is connected to included.
        run.start.path += &format!("?node={}", test.node);
        let response: Value = serde_json::from_slice(&call(&run.start)).unwrap();
        let id = response["id"].as_str().unwrap();
        assert!(
            id.starts_with("session-")
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            "{id}"
        );
        let mut fields = BTreeMap::new();
        for key in ["directory", "transport", "harness", "parent_id"] {
            fields.insert(
                key.into(),
                response[key].as_str().unwrap_or_default().to_owned(),
            );
        }
        fields.insert(
            "user".into(),
            response["started_by"]["user"].as_str().unwrap().to_owned(),
        );
        let directory = run.fields.get_mut("directory").unwrap();
        *directory = directory
            .replace("$WORKSPACE", workspace.to_str().unwrap())
            .replace("$HOME", user_home.to_str().unwrap());
        assert_eq!(fields, run.fields);
        if let Some(related) = &run.related {
            assert!(std::str::from_utf8(&call(related)).unwrap().contains(id));
        }
        let record = replay
            .home
            .join("network/sessions")
            .join(id)
            .join("worker.json");
        let worker: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        let worker_address = worker["address"]
            .as_str()
            .unwrap()
            .parse::<SocketAddr>()
            .unwrap();
        assert!(worker_address.ip().is_loopback());
        let authorization = format!("Bearer {}", worker["secret"].as_str().unwrap());
        let state = HttpObservation {
            method: "GET".into(),
            path: "/state".into(),
            request: [("Authorization".into(), authorization.clone())].into(),
            ..Default::default()
        }
        .request(worker_address);
        assert_eq!(state.status, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&state.body).unwrap()["running"],
            true
        );
        let mut attach = format!("ws://{worker_address}/attach?since=0")
            .into_client_request()
            .unwrap();
        attach
            .headers_mut()
            .insert("Authorization", authorization.parse().unwrap());
        attach
            .headers_mut()
            .insert("X-Agentpack-Local-Terminal", "1".parse().unwrap());
        let socket =
            TcpStream::connect_timeout(&worker_address, Duration::from_millis(400)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let (mut attached, _) = tungstenite::client(attach, socket).unwrap();
        let notice: Value =
            serde_json::from_str(attached.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(notice["type"], run.attached);
        run.input.path = run.input.path.replace("$SESSION", id);
        call(&run.input);
        let _ = attached.close(None);
        while record.exists() {
            assert!(
                replay.started.elapsed() < Duration::from_millis(1800),
                "login shell did not exit"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    } else {
        for denial in &test.denials {
            call(denial);
        }
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_shell_start_denials() {
    replay_shell(None);
}

#[test]
fn recorded_shell_start_child() {
    replay_shell(Some(0));
}

#[test]
fn recorded_shell_start_home() {
    replay_shell(Some(1));
}

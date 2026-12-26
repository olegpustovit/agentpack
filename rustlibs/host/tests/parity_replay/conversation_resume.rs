use super::{Deserialize, Duration, Instant, Replay, fixture, fs};
use crate::{
    db::{db_value, sql},
    http::{gateway_state, serve_with_startup_timeout, HttpObservation},
    worker::StopWorkers,
};
use serde_json::Value;
use std::os::unix::fs::MetadataExt;

#[derive(Deserialize)]
struct Resume {
    id: String,
    sql: String,
    adapter: String,
    http: Vec<HttpObservation>,
    events: Value,
}

fn idle_adapter(home: &std::path::Path, adapter: &str, version: &str) {
    use sha2::{Digest, Sha256};
    let name = format!("@agentclientprotocol/{adapter}");
    let package = format!("node_modules/{name}");
    let integrity = "sha512-fixture";
    let hash = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let key = hash(format!("{package}\0{version}\0{integrity}\n").as_bytes());
    let digest = format!("sha256-npm-tree-v1:{key}");
    let slot = home.join(format!("adapters/_agentclientprotocol_{adapter}@{version}"));
    let tree = slot.join(&key);
    let bin = "index.cjs";
    let script_path = format!("{package}/{bin}");
    let script = br#"
const fs = require('node:fs');
const readline = require('node:readline');
// Claude also reconnects while idle, with requests that take a few hundred milliseconds.
const reconnect = (url, headers) => {
    const body = JSON.stringify({jsonrpc: '2.0', id: 'tools', method: 'tools/list', params: {}});
    // No Content-Length: the relay's server holds back a short declared body until it is whole.
    const request = require('node:http').request(url, {method: 'POST', headers}, response => {
        response.on('end', () => reconnect(url, headers)).resume();
    }).on('error', () => {});
    request.write(body.slice(0, 1));
    setTimeout(() => request.end(body.slice(1)), 250);
};
// Claude opens this through the worker's tools relay and holds it while idle.
const listen = servers => {
    const tools = servers.find(server => server.type === 'http');
    if (!tools) return;
    const headers = Object.fromEntries(tools.headers.map(header => [header.name, header.value]));
    headers['Content-Type'] = 'application/json';
    headers.Accept = 'application/json, text/event-stream';
    reconnect(tools.url, headers);
    require('node:http').request(tools.url, {method: 'POST', headers}, response => {
        response.once('data', () => fs.writeFileSync('listening', ''));
    }).on('error', () => {}).end(JSON.stringify({jsonrpc: '2.0', id: 'listen',
        method: 'subscriptions/listen', params: {notifications: {toolsListChanged: true}}}));
};
readline.createInterface({input: process.stdin}).on('line', async line => {
    const {id, method, params} = JSON.parse(line);
    if (id === undefined) return;
    let result = {};
    switch (method) {
    case 'initialize':
        // Stands for a tool server such as Playwright's, started by the agent.
        require('node:child_process').spawn('sleep', ['60'], {stdio: 'ignore'});
        result = {protocolVersion: 1, agentCapabilities: {loadSession: true, mcpCapabilities: {http: true}}};
        break;
    case 'session/new':
        result = {sessionId: 'native-idle-fixture'};
        listen(params.mcpServers);
        break;
    case 'session/load':
        if (params.sessionId !== 'native-idle-fixture') process.exit(2);
        if (fs.existsSync('slow-load')) {
            fs.writeFileSync('load-started', '');
            for (let i=0; i<300 && !fs.existsSync('release-load'); i++) {
                await new Promise(resolve => setTimeout(resolve, 10));
            }
        }
        if (fs.existsSync('refuse-load')) {
            console.log(JSON.stringify({jsonrpc:'2.0', id, error:{code:-32002,message:'missing native session'}}));
            return;
        }
        listen(params.mcpServers);
        break;
    case 'session/prompt':
        result = {stopReason: 'end_turn'};
        break;
    }
    console.log(JSON.stringify({jsonrpc: '2.0', id, result}));
    if (method === 'initialize') fs.appendFileSync('adapter-pids', process.pid + '\n');
});
"#;
    fs::create_dir_all(tree.join(&package)).unwrap();
    fs::write(tree.join(&script_path), script).unwrap();
    let files = hash(format!("{script_path}\0false\0{}\n", hash(script)).as_bytes());
    fs::write(
        tree.join(".agentpack-tree-complete"),
        format!("{digest}\nfiles-sha256:{files}\n"),
    )
    .unwrap();
    fs::write(slot.join(format!("{key}.lock")), "").unwrap();
    fs::write(
        slot.join("adapter.json"),
        serde_json::json!({
            "server": format!("{name}@{version}"), "package": name, "version": version,
            "registry": "https://registry.npmjs.org", "bin": bin, "tree_digest": digest,
            "tree": [{ "Path": package, "Version": version, "Integrity": integrity }],
        })
        .to_string(),
    )
    .unwrap();
}

const IDLE_CHAT: &str = "session-0123456789abcdef0123456789abcdef";

// A project folder, its recent-folder row and the fixture adapter for one idle chat.
fn idle_home(
    replay: &Replay,
    library: &std::path::Path,
    harness: &str,
    adapter: &str,
    version: &str,
) -> (std::path::PathBuf, std::path::PathBuf, crate::libraries::Handle) {
    idle_adapter(&replay.home, adapter, version);
    let root = replay.root().canonicalize().unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let mut db = gateway_state(replay, library, "idle-agent-node");
    let folder = format!("{:x}", fs::metadata(&project).unwrap().ino());
    sql(
        &mut db,
        &format!(
            "INSERT INTO sessions(id,node_id,directory,folder_id,harness,ended_at) VALUES('session-idle-known','idle-agent-node','{}','{folder}','{harness}',1)",
            project.display()
        ),
    );
    (root, project, db)
}

fn idle_gateway(
    replay: &Replay,
    root: &std::path::Path,
    mode: &str,
    listen: &str,
) -> (crate::http::Server, std::net::SocketAddr) {
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", listen])
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("TS_SOCKET", root.join("offline.sock"))
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("AGENTPACK_TEST_ACP", mode)
        .env("CODEX_PATH", "/bin/true")
        .env("CLAUDE_CODE_PATH", "/bin/true");
    if matches!(mode, "retire" | "outdated") {
        command.env("AGENTPACK_TEST_REAP_INTERVAL", "20ms");
    }
    serve_with_startup_timeout(command, Duration::from_secs(5))
}

fn idle_post(path: &str, input: Value, operation: &str) -> HttpObservation {
    HttpObservation {
        method: "POST".into(),
        path: path.into(),
        input: input.to_string(),
        request: [
            ("Cookie".into(), "agentpack_session=owner".into()),
            ("Origin".into(), "$ORIGIN".into()),
            (
                "Idempotency-Key".into(),
                format!("fixture-idle-{operation}"),
            ),
        ]
        .into(),
        ..Default::default()
    }
}

fn idle_start(address: std::net::SocketAddr, project: &std::path::Path, harness: &str) {
    let reply = idle_post(
        "/api/sessions",
        serde_json::json!({"id":IDLE_CHAT,"directory":project,"harness":harness,
        // Code mode for Codex would need its model catalog; the subscription is Claude's anyway.
        "transport":"acp","tools":harness == "claude"}),
        "idle-start",
    )
    .request(address);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

// One claude chat whose idle agent sleeps after 50 ms and whose worker leaves 150 ms later.
struct Retiring {
    address: std::net::SocketAddr,
    record: std::path::PathBuf,
    project: std::path::PathBuf,
    db: crate::libraries::Handle,
}

impl Retiring {
    fn run(test: impl FnOnce(Retiring)) {
        let mut replay = Replay::new();
        let Some((library, _)) = replay.pin("db") else {
            return;
        };
        if replay.pin("pm").is_none() || replay.pin("harness_claude").is_none() {
            return;
        }
        let (root, project, db) =
            idle_home(&replay, &library, "claude", "claude-agent-acp", "0.100.0");
        let _workers = StopWorkers(&replay.home);
        let (_server, address) = idle_gateway(&replay, &root, "retire", "127.0.0.1:0");
        idle_start(address, &project, "claude");
        let record = replay
            .home
            .join(format!("network/sessions/{IDLE_CHAT}/worker.json"));
        wait_for("worker", || record.exists());
        wait_for("tool subscription", || project.join("listening").exists());
        test(Retiring {
            address,
            record,
            project,
            db,
        });
    }

    fn post(&self, action: &str, input: Value, operation: &str) -> crate::http::HttpReply {
        let path = format!("/api/sessions/{IDLE_CHAT}/conversation{action}");
        idle_post(&path, input, operation)
            .request_with_timeout(self.address, Duration::from_secs(4))
    }

    fn prompt(&self, text: &str) {
        let reply = self.post("/prompt", serde_json::json!({"text":text}), text);
        assert_eq!(reply.status, 200, "{text}: {}", String::from_utf8_lossy(&reply.body));
    }

    fn endpoint(&self) -> (std::net::SocketAddr, String) {
        let record: Value = serde_json::from_slice(&fs::read(&self.record).unwrap()).unwrap();
        (
            record["address"].as_str().unwrap().parse().unwrap(),
            format!("Bearer {}", record["secret"].as_str().unwrap()),
        )
    }

    // state, ended, closed, asleep, exit code, turns
    fn row(&mut self) -> Value {
        let query = format!(
            "SELECT json_array(conversation_state,ended_at<>0,closed_at,coalesce(json_extract(state,'$.agent_sleeping'),0),json_extract(state,'$.exit_code'),(SELECT count(*) FROM conversation_events WHERE session_id=sessions.id AND kind='turn_end')) FROM sessions WHERE id='{IDLE_CHAT}'"
        );
        db_value(&mut self.db, &query)
    }

    fn await_row(&mut self, row: Value) {
        wait_for(&row.to_string(), || self.row() == row);
    }

    // Half an hour later.
    fn age(&mut self) {
        let query = format!("UPDATE sessions SET last_event_at=1 WHERE id='{IDLE_CHAT}'");
        sql(&mut self.db, &query);
    }

    fn agent_starts(&self) -> usize {
        fs::read_to_string(self.project.join("adapter-pids")).unwrap().lines().count()
    }
}

// One codex chat whose worker an earlier build started (the same program in a file of its own,
// never sleeping), and the gateway that replaced that build.
#[cfg(unix)]
fn upgraded(test: impl FnOnce(Retiring, &dyn Fn() -> crate::http::Server)) {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    if replay.pin("pm").is_none() || replay.pin("harness_codex").is_none() {
        return;
    }
    let (root, project, db) = idle_home(&replay, &library, "codex", "codex-acp", "2.8.0");
    let _workers = StopWorkers(&replay.home);
    let installed = std::mem::replace(&mut replay.binary, root.join("previous-ap"));
    fs::copy(&installed, &replay.binary).unwrap();
    let (previous, address) = idle_gateway(&replay, &root, "outdated", "127.0.0.1:0");
    idle_start(address, &project, "codex");
    let record = replay
        .home
        .join(format!("network/sessions/{IDLE_CHAT}/worker.json"));
    wait_for("worker", || record.exists());
    let mut chat = Retiring {
        address,
        record,
        project,
        db,
    };
    chat.prompt("first");
    chat.await_row(serde_json::json!(["idle", 0, 0, 0, -1, 1]));
    drop(previous);
    replay.binary = installed;
    test(chat, &|| {
        idle_gateway(&replay, &root, "outdated", &address.to_string()).0
    });
}

#[cfg(unix)]
#[test]
fn idle_outdated_worker_leaves_and_the_next_message_resumes() {
    use serde_json::json;

    upgraded(|mut chat, gateway| {
        let _server = gateway();
        chat.age();
        wait_for("worker leaving", || !chat.record.exists());
        // As if it had left by itself: asleep, no newer than before, and nothing started.
        chat.await_row(json!(["idle", 1, 0, 1, 0, 1]));
        let query = format!("SELECT json_array(agent_session_id,last_event_at) FROM sessions WHERE id='{IDLE_CHAT}'");
        wait_for("the last activity", || {
            db_value(&mut chat.db, &query) == json!(["native-idle-fixture", 1])
        });
        let history = HttpObservation {
            method: "GET".into(),
            path: format!("/api/sessions/{IDLE_CHAT}/conversation"),
            request: [("Cookie".into(), "agentpack_session=owner".into())].into(),
            ..Default::default()
        }
        .request(chat.address);
        assert_eq!(history.status, 200);
        assert!(String::from_utf8_lossy(&history.body).contains("first"));
        assert_eq!(chat.agent_starts(), 1);

        chat.prompt("second");
        chat.await_row(json!(["idle", 0, 0, 0, -1, 2]));
        assert_eq!(chat.agent_starts(), 2);
        assert_eq!(db_value(&mut chat.db, &query)[0], "native-idle-fixture");
        // Its new worker runs this build, so another half hour takes nothing.
        chat.age();
        std::thread::sleep(Duration::from_millis(100));
        assert!(chat.record.exists());
    });
}

#[cfg(unix)]
#[test]
fn idle_outdated_worker_answers_a_late_sender_and_stays() {
    use serde_json::json;

    upgraded(|mut chat, gateway| {
        let (worker, secret) = chat.endpoint();
        // A gateway that died while retiring left the endpoint aside; the next one puts it back.
        fs::rename(&chat.record, chat.record.with_file_name("worker.retiring")).unwrap();
        let _server = gateway();
        wait_for("endpoint restored", || chat.record.exists());
        chat.age();
        wait_for("worker leaving", || !chat.record.exists());
        // A sender that read the endpoint just before: the same worker answers and stays.
        let late = HttpObservation {
            method: "POST".into(),
            path: "/conversation/prompt".into(),
            input: json!({"text":"late"}).to_string(),
            request: [
                ("Authorization".into(), secret),
                ("Idempotency-Key".into(), "fixture-late-sender".into()),
            ]
            .into(),
            ..Default::default()
        };
        assert_eq!(late.request(worker).status, 200);
        wait_for("worker staying", || chat.record.exists());
        chat.await_row(json!(["idle", 0, 0, 0, -1, 2]));
        assert_eq!(chat.agent_starts(), 1);
    });
}

#[cfg(unix)]
#[test]
fn idle_outdated_worker_leaving_holds_a_prompt_for_the_next_one() {
    use serde_json::json;

    upgraded(|mut chat, gateway| {
        let _server = gateway();
        chat.age();
        wait_for("worker leaving", || !chat.record.exists());
        chat.prompt("during");
        chat.await_row(json!(["idle", 0, 0, 0, -1, 2]));
        assert_eq!(chat.agent_starts(), 2);
        let query = format!("SELECT json_array(count(*)) FROM conversation_events WHERE session_id='{IDLE_CHAT}' AND kind='prompt' AND body LIKE '%during%'");
        assert_eq!(db_value(&mut chat.db, &query), json!([1]));
    });
}

#[test]
fn idle_worker_stays_for_a_viewer_and_for_a_late_sender() {
    use serde_json::json;
    use std::io::{Read as _, Write as _};

    Retiring::run(|mut chat| {
        let (worker, secret) = chat.endpoint();
        let mut viewer = std::net::TcpStream::connect(worker).unwrap();
        write!(viewer, "GET /conversation?stream=1 HTTP/1.1\r\nHost: worker\r\nAuthorization: {secret}\r\n\r\n").unwrap();
        viewer.read_exact(&mut [0]).unwrap();
        chat.prompt("first");
        chat.await_row(json!(["idle", 0, 0, 1, -1, 1]));
        // Past the fixture's 150 ms stay.
        std::thread::sleep(Duration::from_millis(200));
        assert!(chat.record.exists(), "a viewed chat lost its worker");
        drop(viewer);
        chat.prompt("second");

        // A sender that read the endpoint just before it went still reaches the worker.
        chat.await_row(json!(["idle", 0, 0, 1, -1, 2]));
        let (worker, secret) = chat.endpoint();
        // A package reload leaves a sleeping agent asleep: its next wake stages afresh.
        let reload = HttpObservation {
            method: "POST".into(),
            path: "/restart?when=idle".into(),
            request: [
                ("Authorization".into(), secret.clone()),
                ("Idempotency-Key".into(), "fixture-idle-reload".into()),
            ]
            .into(),
            ..Default::default()
        };
        assert_eq!(reload.request(worker).status, 200);
        assert_eq!(chat.agent_starts(), 2);
        wait_for("worker leaving", || !chat.record.exists());
        let late = HttpObservation {
            method: "POST".into(),
            path: "/conversation/prompt".into(),
            input: json!({"text":"third"}).to_string(),
            request: [
                ("Authorization".into(), secret),
                ("Idempotency-Key".into(), "fixture-late-sender".into()),
            ]
            .into(),
            ..Default::default()
        };
        assert_eq!(late.request(worker).status, 200);
        wait_for("worker staying", || chat.record.exists());
        chat.await_row(json!(["idle", 0, 0, 1, -1, 3]));
    });
}

#[test]
fn idle_worker_exits_and_the_next_message_resumes() {
    use serde_json::json;
    use std::io::{Read as _, Write as _};

    Retiring::run(|mut chat| {
        chat.prompt("first");
        chat.await_row(json!(["idle", 0, 0, 1, -1, 1]));
        // A sender that finds no endpoint waits for the exit, then starts a new worker.
        wait_for("worker leaving", || !chat.record.exists());
        chat.prompt("second");
        chat.await_row(json!(["idle", 0, 0, 1, -1, 2]));
        // The gateway reads /state of every quiet chat, and that keeps no worker.
        let (worker, secret) = chat.endpoint();
        wait_for("exit under health checks", || {
            if let Ok(mut check) = std::net::TcpStream::connect(worker) {
                let _ = write!(check, "GET /state HTTP/1.1\r\nHost: worker\r\nAuthorization: {secret}\r\n\r\n");
                let _ = check.read(&mut [0]);
            }
            chat.row() == json!(["idle", 1, 0, 1, 0, 2])
        });
        assert!(!chat.record.exists());

        // Several reaper passes leave the sleeping chat alone, and its history needs no worker.
        std::thread::sleep(Duration::from_millis(60));
        chat.await_row(json!(["idle", 1, 0, 1, 0, 2]));
        assert_eq!(chat.agent_starts(), 2);
        let history = HttpObservation {
            method: "GET".into(),
            path: format!("/api/sessions/{IDLE_CHAT}/conversation"),
            request: [("Cookie".into(), "agentpack_session=owner".into())].into(),
            ..Default::default()
        }
        .request(chat.address);
        assert_eq!(history.status, 200);
        assert!(String::from_utf8_lossy(&history.body).contains("second"));

        // Revert sends no message, yet needs the worker: it starts one and gets its answer.
        let revert = chat.post("/revert", json!({"turn":1}), "revert");
        assert_eq!(revert.status, 409);
        assert!(String::from_utf8_lossy(&revert.body).contains("changed no files"));
        assert_eq!(chat.agent_starts(), 3);
        let query = format!("SELECT json_array(agent_session_id,(SELECT count(*) FROM conversation_events WHERE session_id=sessions.id AND kind IN ('agent_exit','notice'))) FROM sessions WHERE id='{IDLE_CHAT}'");
        assert_eq!(db_value(&mut chat.db, &query), json!(["native-idle-fixture", 0]));
    });
}

#[test]
fn idle_agent_codex_load_after_sleep_and_gateway_restart() {
    idle_agent_load_after_sleep_and_gateway_restart("codex", "codex-acp", "2.8.0");
}

#[test]
fn idle_agent_claude_load_after_sleep_and_gateway_restart() {
    idle_agent_load_after_sleep_and_gateway_restart("claude", "claude-agent-acp", "0.100.0");
}

fn idle_agent_load_after_sleep_and_gateway_restart(harness: &str, adapter: &str, version: &str) {
    use serde_json::json;

    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    if replay.pin("pm").is_none() || replay.pin(&format!("harness_{harness}")).is_none() {
        return;
    }
    let (root, project, mut db) = idle_home(&replay, &library, harness, adapter, version);
    let _workers = StopWorkers(&replay.home);
    let gateway = |listen: &str| idle_gateway(&replay, &root, "idle", listen);
    let (server, address) = gateway("127.0.0.1:0");
    idle_start(address, &project, harness);
    let id = IDLE_CHAT;
    let post = idle_post;
    let await_state = |db: &mut _, sleeping, turns| {
        let query = format!(
            "SELECT json_array(conversation_state,ended_at=0,agent_session_id,coalesce(json_extract(state,'$.agent_sleeping'),0),(SELECT count(*) FROM conversation_events WHERE session_id=sessions.id AND kind='turn_end')) FROM sessions WHERE id='{id}'"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let state = db_value(db, &query);
            if state == json!(["idle", 1, "native-idle-fixture", sleeping, turns]) {
                break;
            }
            if state[1] == 0 || Instant::now() >= deadline {
                let notices = db_value(
                    db,
                    &format!(
                        "SELECT json_group_array(json_extract(body,'$.payload.description')) FROM conversation_events WHERE session_id='{id}' AND kind='notice'"
                    ),
                );
                panic!("{harness}: {state}, notices: {notices}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let prompt_path = format!("/api/sessions/{id}/conversation/prompt");
    await_state(&mut db, 0, 0);
    // The row turns idle a moment before the worker publishes its endpoint.
    let record_path = replay.home.join(format!("network/sessions/{id}/worker.json"));
    wait_for("worker", || record_path.exists());
    if harness == "claude" {
        wait_for("tool subscription", || project.join("listening").exists());
    }
    assert_eq!(post(&prompt_path, json!({"text":"first"}), "first-prompt").request(address).status, 200);
    await_state(&mut db, 1, 1);
    // The whole process group went with the agent, not only the adapter.
    let group = fs::read_to_string(project.join("adapter-pids")).unwrap();
    let group = nix::unistd::Pid::from_raw(group.trim().parse().unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    while nix::sys::signal::killpg(group, None).is_ok() {
        assert!(Instant::now() < deadline, "a tool server outlived its sleeping agent");
        std::thread::sleep(Duration::from_millis(5));
    }
    let next = post(&prompt_path, json!({"text":"during sleep"}), "idle-race");
    let node_path = replay.home.join("network/node.json");
    let node_bytes = fs::read(&node_path).unwrap();
    let environment = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut node: Value = serde_json::from_slice(&node_bytes).unwrap();
    node["address"] = json!(environment.server_addr().to_string());
    fs::write(&node_path, node.to_string()).unwrap();
    assert_eq!(next.request(address).status, 200);
    let env_request = environment.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
    assert!(env_request.url().ends_with("/agent-env?masked=1"));
    let message = post(
        &format!("/api/sessions/{id}/conversation/message"),
        json!({"kind":"ask", "task":"t_fixture_during_wake", "from_session":"session-ffffffffffffffffffffffffffffffff", "text":"during environment fetch", "operation":"idle-message-wake"}),
        "message-during-wake",
    );
    let response = message.request(address);
    assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
    assert_eq!(next.request(address).status, 200);
    sql(&mut db, "DELETE FROM agent_tasks WHERE id='t_fixture_during_wake'");
    fs::write(&node_path, node_bytes).unwrap();
    fs::write(project.join("slow-load"), "").unwrap();
    env_request.respond(tiny_http::Response::from_string(r#"{"env":{}}"#)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !project.join("load-started").exists() {
        assert!(Instant::now() < deadline, "worker never began native load");
        std::thread::sleep(Duration::from_millis(5));
    }
    let during_load = post(
        &message.path,
        json!({"kind":"ask", "task":"t_fixture_during_load", "from_session":"session-ffffffffffffffffffffffffffffffff", "text":"during native load", "operation":"idle-message-load"}),
        "message-during-load",
    );
    std::thread::scope(|scope| {
        let waited = scope.spawn(|| during_load.request_with_timeout(address, Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(60));
        let health = HttpObservation { method: "GET".into(), path: "/healthz".into(), ..Default::default() };
        let response = health.request(address);
        fs::write(project.join("release-load"), "").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(waited.join().unwrap().status, 200);
    });
    sql(&mut db, "DELETE FROM agent_tasks WHERE id='t_fixture_during_load'");
    await_state(&mut db, 1, 4);
    drop(server);
    let (_server, address) = gateway(&address.to_string());
    assert_eq!(
        post(
            &prompt_path,
            json!({"text":"after gateway restart"}),
            "idle-restart"
        )
        .request(address)
        .status,
        200
    );
    await_state(&mut db, 1, 5);
    let pids = fs::read_to_string(project.join("adapter-pids")).unwrap();
    assert_eq!(pids.lines().count(), 3);
    let process = pids.lines().next().unwrap().parse().unwrap();
    assert!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(process), None).is_err());
    assert_eq!(
        db_value(
            &mut db,
            &format!(
                "SELECT json(count(*)) FROM conversation_events WHERE session_id='{id}' AND kind='agent_exit'"
            )
        ),
        json!(0)
    );
    fs::write(project.join("refuse-load"), "").unwrap();
    assert_eq!(
        post(
            &prompt_path,
            json!({"text":"keep queued"}),
            "missing-native"
        )
        .request(address)
        .status,
        200
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while fs::read_to_string(project.join("adapter-pids"))
        .unwrap()
        .lines()
        .count()
        < 4
    {
        assert!(Instant::now() < deadline, "worker never attempted the wake");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut control = post(
        &format!("/api/sessions/{id}/conversation/goal"),
        json!({"action":"pause"}),
        "control-during-wake",
    );
    control.method = "PATCH".into();
    assert_eq!(control.request(address).status, 404);
    let cancel = post(
        &format!("/api/sessions/{id}/conversation/cancel"),
        json!({"operation_id":"already-ended-operation"}),
        "scoped-cancel",
    );
    assert_eq!(cancel.request(address).status, 409);
    assert_eq!(
        db_value(
            &mut db,
            &format!(
                "SELECT json_array(agent_session_id,json_extract(state,'$.agent_sleeping'),(SELECT kind FROM conversation_events WHERE session_id=sessions.id ORDER BY seq DESC LIMIT 1)) FROM sessions WHERE id='{id}'"
            )
        ),
        json!(["native-idle-fixture", 1, "queued_prompt"])
    );

    let original = fs::read(&record_path).unwrap();
    let mut record: Value = serde_json::from_slice(&original).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    record["address"] = json!(listener.local_addr().unwrap().to_string());
    drop(listener);
    fs::write(&record_path, record.to_string()).unwrap();
    let uncertain = post(
        &message.path,
        json!({"kind":"ask", "task":"t_fixture_unconfirmed", "from_session":"session-ffffffffffffffffffffffffffffffff", "text":"check durable receipt", "operation":"idle-message-unconfirmed"}),
        "message-unconfirmed",
    );
    let response = uncertain.request(address);
    fs::write(&record_path, original).unwrap();
    assert_eq!(response.status, 202);
    assert_eq!(db_value(&mut db, "SELECT json_quote(state) FROM agent_tasks WHERE id='t_fixture_unconfirmed'"), json!("submitted"));
}

fn replay_conversation_resume(path: &str, with_image: bool) {
    let name = "TestRustGatewayConversationResumeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut captured: Resume = serde_json::from_slice(
        &fs::read(fixture(name).join("Go").join(path).join("resume.json")).unwrap(),
    )
    .unwrap();
    let root = replay.root().canonicalize().unwrap();
    let events = root.join("reply.jsonl");
    fs::write(&events, captured.adapter).unwrap();
    let folder = format!("{:x}", fs::metadata(&root).unwrap().ino());
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    sql(
        &mut db,
        &captured
            .sql
            .replace("$ROOT", root.to_str().unwrap())
            .replace("$FOLDER_ID", &folder),
    );
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events)
        .env("TS_SOCKET", root.join("offline.sock"));
    let (gateway, address) = serve_with_startup_timeout(command, Duration::from_millis(2500));
    let workers = StopWorkers(&replay.home);
    let id = captured.id;
    assert!(
        id.starts_with("session-reopen-")
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    );
    let image = with_image.then(|| {
        let upload = HttpObservation {
            method: "POST".into(),
            path: format!("/api/sessions/{id}/conversation/blobs"),
            request: captured.http[0].request.clone(),
            input_b64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==".into(),
            ..Default::default()
        }.request(address);
        assert_eq!(upload.status, 200);
        let blob: Value = serde_json::from_slice(&upload.body).unwrap();
        assert_eq!(blob["mime"], "image/png");
        let sha = blob["sha"].as_str().unwrap();
        for step in &mut captured.http {
            let mut input: Value = serde_json::from_str(&step.input).unwrap();
            input["images"] = serde_json::json!([{"sha":sha,"name":"pixel.png"}]);
            step.input = input.to_string();
        }
        format!("sha256:{sha}")
    });
    // Measure delivery once the scratch database, gateway and upload are ready.
    // cargo t still bounds the complete test, including all setup and teardown.
    replay.started = Instant::now();
    for step in &captured.http {
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{}", step.path);
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        assert_eq!(
            String::from_utf8(reply.body).unwrap(),
            step.body.as_ref().unwrap()[0]
        );
    }
    let query = format!("SELECT json_group_array(json_object('kind',kind,'text',json_extract(body,'$.payload.text.text'),'stop',json_extract(body,'$.payload.stopReason'))) FROM (SELECT * FROM conversation_events WHERE session_id='{id}' AND kind IN ('queued_prompt','prompt','agent_message_chunk','turn_end') ORDER BY seq)");
    loop {
        let observed = db_value(&mut db, &query);
        if observed
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "turn_end")
        {
            assert_eq!(observed, captured.events);
            break;
        }
        if replay.started.elapsed() >= Duration::from_millis(1850) {
            let state = db_value(&mut db, &format!("SELECT json_array(conversation_state, ended_at<>0, json_extract(state,'$.exit_code')) FROM sessions WHERE id='{id}'"));
            let events = db_value(&mut db, &format!("SELECT json_group_array(json_array(kind,json_extract(body,'$.payload.code'))) FROM conversation_events WHERE session_id='{id}' ORDER BY seq"));
            panic!("{path} did not finish. Session state {state}, events {events}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let key = db_value(&mut db, &format!("SELECT json_group_array(json_extract(body,'$.payload.queueId')) FROM conversation_events WHERE session_id='{id}' AND kind='queued_prompt'"));
    assert_eq!(
        key,
        serde_json::json!([captured.http[0].request["Idempotency-Key"]])
    );
    if let Some(blob) = image {
        let attachments = db_value(&mut db, &format!("SELECT json_group_array(json_array(kind,json_extract(body,'$.payload.images[0].blob'),json_extract(body,'$.payload.images[0].name'))) FROM (SELECT * FROM conversation_events WHERE session_id='{id}' AND kind IN ('queued_prompt','prompt') ORDER BY seq)"));
        assert_eq!(
            attachments,
            serde_json::json!([
                ["queued_prompt", blob, "pixel.png"],
                ["prompt", blob, "pixel.png"],
            ])
        );
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_conversation_resume_text() {
    replay_conversation_resume("prompt", false);
}
#[test]
fn recorded_conversation_resume_images() {
    replay_conversation_resume("prompt/images", true);
}
#[test]
fn recorded_conversation_resume_empty_image_list() {
    replay_conversation_resume("prompt/images", false);
}
#[test]
fn recorded_conversation_resume_message() {
    replay_conversation_resume("message", false);
}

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
readline.createInterface({input: process.stdin}).on('line', async line => {
    const {id, method, params} = JSON.parse(line);
    if (id === undefined) return;
    let result = {};
    switch (method) {
    case 'initialize':
        // Stands for a tool server such as Playwright's, started by the agent.
        require('node:child_process').spawn('sleep', ['60'], {stdio: 'ignore'});
        result = {protocolVersion: 1, agentCapabilities: {loadSession: true}};
        break;
    case 'session/new':
        result = {sessionId: 'native-idle-fixture'};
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
    idle_adapter(&replay.home, adapter, version);
    let root = replay.root().canonicalize().unwrap();
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let mut db = gateway_state(&replay, &library, "idle-agent-node");
    let folder = format!("{:x}", fs::metadata(&project).unwrap().ino());
    sql(
        &mut db,
        &format!(
            "INSERT INTO sessions(id,node_id,directory,folder_id,harness,ended_at) VALUES('session-idle-known','idle-agent-node','{}','{folder}','{harness}',1)",
            project.display()
        ),
    );
    let gateway = |listen: &str| {
        let mut command = replay.command();
        command
            .args(["gateway", "serve", "--listen", listen])
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("TS_SOCKET", root.join("offline.sock"))
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("AGENTPACK_TEST_ACP", "idle")
            .env("CODEX_PATH", "/bin/true")
            .env("CLAUDE_CODE_PATH", "/bin/true");
        serve_with_startup_timeout(command, Duration::from_secs(5))
    };
    let (server, address) = gateway("127.0.0.1:0");
    let _workers = StopWorkers(&replay.home);
    let id = "session-0123456789abcdef0123456789abcdef";
    let post = |path: &str, input: Value, operation: &str| HttpObservation {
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
    };
    let reply = post(
        "/api/sessions",
        json!({"id":id,"directory":project,"harness":harness,
        "transport":"acp","tools":false}),
        "idle-start",
    )
    .request(address);
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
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
    std::thread::sleep(Duration::from_millis(330));
    await_state(&mut db, 0, 0);
    sql(
        &mut db,
        &format!(
            "INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES('idle-open-task','out','{id}','other','working',unixepoch()*1000000000,unixepoch()*1000000000)"
        ),
    );
    assert_eq!(post(&prompt_path, json!({"text":"first"}), "first-prompt").request(address).status, 200);
    await_state(&mut db, 0, 1);
    std::thread::sleep(Duration::from_millis(330));
    assert_eq!(
        db_value(
            &mut db,
            &format!(
                "SELECT json(coalesce(json_extract(state,'$.agent_sleeping'),0)) FROM sessions WHERE id='{id}'"
            )
        ),
        json!(0)
    );
    sql(&mut db, "DELETE FROM agent_tasks WHERE id='idle-open-task'");
    await_state(&mut db, 1, 1);
    // The whole process group went with the agent, not only the adapter.
    let group = fs::read_to_string(project.join("adapter-pids")).unwrap();
    let group = nix::unistd::Pid::from_raw(group.trim().parse().unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    while nix::sys::signal::killpg(group, None).is_ok() {
        assert!(Instant::now() < deadline, "a tool server outlived its sleeping agent");
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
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
    await_state(&mut db, 0, 4);
    eprintln!(
        "{harness} mock adapter wake and turn: {:?}",
        started.elapsed()
    );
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

    let record_path = replay.home.join(format!("network/sessions/{id}/worker.json"));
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

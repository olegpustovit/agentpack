use super::super::{fs, recording, Deserialize, Replay};
use super::replication::WorkerCleanup;
use super::{await_state, db_value, gateway_db, peer_http, pin_home, serve, sql};
use serde_json::{json, Value};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

#[derive(Deserialize)]
struct Start {
    tool: String,
    args: String,
    result: Value,
}

#[test]
fn recorded_integration_mcp_start_session() {
    replay("start_session");
}
#[test]
fn recorded_integration_mcp_start_helper() {
    replay("run_helper");
}
#[test]
fn recorded_integration_mcp_start_top_level() {
    replay("top_level");
}
#[test]
fn recorded_integration_mcp_start_fork() {
    replay("fork_session");
}
#[test]
fn recorded_integration_mcp_start_restart() {
    replay("restart_session");
}

fn replay(case: &str) {
    let name = "TestRustMCPSessionStartGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    let workspace = replay.root().join("project");
    fs::create_dir(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let folder = fs::metadata(&workspace).unwrap().ino();
    let workspace = workspace.to_str().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    sql(
        &mut db,
        &format!(
            r#"UPDATE local_node SET node_id='fixture-mcp-start' WHERE id=1;
        INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','owner-fixture');
        INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,agent_session_id,tools,last_used,ended_at,started_by,state) VALUES
        ('session-mcp-root','fixture-mcp-start','{workspace}','{folder:x}','codex','default','acp','',1,{now},0,'{{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","node":"fixture-mcp-start"}}','{{"running":true}}'),
        ('session-mcp-stopped','fixture-mcp-start','{workspace}','{folder:x}','codex','default','acp','fixture-native',1,{now},{now},'{{"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","node":"fixture-mcp-start"}}','{{}}');"#
        ),
    );
    let dir = replay.home.join("network/sessions/session-mcp-root");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)
        .unwrap();
    let token = dir.join("tools.token");
    fs::write(&token, "session-mcp-root.fixture").unwrap();
    fs::set_permissions(token, fs::Permissions::from_mode(0o600)).unwrap();
    let fixture = replay.root().join("reply.jsonl");
    fs::write(&fixture, "{\"seq\":1,\"ts\":1,\"kind\":\"agent_message_chunk\",\"payload\":{\"text\":{\"text\":\"ready\"}}}\n").unwrap();
    let mut command = replay.command();
    command
        .env("TS_SOCKET", replay.root().join("no-tailscale"))
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", fixture)
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let want = recording::<Start>(name, &format!("{case}/start.json"))
        .pop()
        .unwrap();
    let input = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":want.tool,"arguments":serde_json::from_str::<Value>(&want.args.replace("$WORKSPACE",workspace)).unwrap()}});
    let reply = peer_http("POST", "/mcp", json!({"Authorization":"Bearer session-mcp-root.fixture","Content-Type":"application/json","Accept":"application/json, text/event-stream"}), &input.to_string()).request(address);
    assert_eq!(reply.status, 200);
    let decoded: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_ne!(decoded["result"]["isError"], true, "{decoded}");
    let mut result = decoded["result"]["structuredContent"].clone();
    if case == "run_helper" {
        assert!(result["task_id"].as_str().unwrap().starts_with("t_"));
        result = result["session"].take();
    }
    let mut id = "session-mcp-stopped".to_owned();
    if case != "restart_session" {
        let fields = result.as_object_mut().unwrap();
        id = fields.remove("id").unwrap().as_str().unwrap().to_owned();
        assert!(
            id.starts_with("session-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        fields.remove("last_used");
        fields.remove("last_event_at");
    }
    let worker = WorkerCleanup(
        replay
            .home
            .join("network/sessions")
            .join(&id)
            .join("worker.json"),
    );
    let result: Value =
        serde_json::from_str(&result.to_string().replace(workspace, "$WORKSPACE")).unwrap();
    assert_eq!(result, want.result);
    if case == "top_level" {
        assert_eq!(
            db_value(
                &mut db,
                &format!("SELECT json_quote(origin_id) FROM sessions WHERE id='{id}'")
            ),
            "session-mcp-root"
        );
    }
    if matches!(case, "start_session" | "run_helper") {
        await_state(&mut db,&format!("SELECT json(count(*)) FROM agent_tasks WHERE role='in' AND from_session='session-mcp-root' AND to_session='{id}'"),&json!(1));
    }
    await_state(
        &mut db,
        &format!("SELECT json_array(conversation_state,ended_at) FROM sessions WHERE id='{id}'"),
        &json!(["idle", 0]),
    );
    drop((worker, server));
    replay.check_budget(name);
}

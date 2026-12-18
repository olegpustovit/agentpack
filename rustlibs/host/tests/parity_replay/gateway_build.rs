use super::super::{fs, recording, Replay};
use super::pin_home;
use super::replication::{browser, WorkerCleanup};
use super::{await_state, db_value, gateway_db, mesh, peer_http, seed_mesh_owner, serve, sql};
use serde_json::{json, Value};
use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};

#[test]
fn recorded_gateway_crew_build_approval() {
    replay_build(false);
}

#[test]
fn recorded_gateway_crew_build_claim() {
    replay_build(true);
}

fn replay_build(claim: bool) {
    let name = "TestRustCrewBuildMeshGoParity";
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let checkout = replay.root().join("project");
    fs::create_dir(&checkout).unwrap();
    fs::write(checkout.join("agentpack.toml"), "").unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let folder = fs::metadata(&checkout).unwrap().ino();
    let go_project = format!("dir:go-node:{}", checkout.display());
    let rust_project = format!("dir:rust-node:{}", checkout.display());
    let want = recording::<Value>(name, "build.json");
    let mut request = want[0].clone();
    request["project_key"] = json!(go_project);
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO registry_peers(node_id,mesh) VALUES('go-node',1);
        INSERT INTO mesh_nodes(node_id) VALUES('go-node');
        INSERT INTO agent_defaults(key,value) VALUES ('agentpack_tools',0),('code_mode',0) ON CONFLICT(key) DO UPDATE SET value=excluded.value;
        INSERT INTO crew_agents(id,account,spec) VALUES ('lead','mesh-owner','{{"name":"Lead","harness":"codex","builds":"ask","builds_max":1,"rev":1}}');
        INSERT INTO crew_threads(id,account,node_id,spec) VALUES ('go-thread','mesh-owner','go-node','{{"lead":"lead","rev":1}}'),('rust-thread','mesh-owner','rust-node','{{"lead":"lead","rev":1}}');
        INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES ('go-thread','lead','mesh-owner','{{"active":true,"joined_seq":1}}'),('rust-thread','lead','mesh-owner','{{"active":true,"joined_seq":1}}');
        INSERT INTO sessions(id,node_id,directory,folder_id,project_key,harness,transport,ended_at) VALUES
        ('go-checkout','go-node','{dir}','{folder:x}','{go_project}','codex','acp',1),('rust-checkout','rust-node','{dir}','{folder:x}','{rust_project}','codex','acp',1);
        INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,op_id) VALUES
        ('rust-thread',1,'build-approval','mesh-owner',1700000000000,'agent','lead','build_request','{request}','[]','request-fixture')"#,
            dir = checkout.display()
        ),
    );
    let outgoing = recording::<mesh::Exchange>(name, "outgoing.json");
    let mut pending = std::collections::VecDeque::from(outgoing);
    let remote_project = go_project.clone();
    let observed = Arc::new(Mutex::new(String::new()));
    let launched = observed.clone();
    let (peer, remote) = mesh::FakeServer::tcp(move |request| {
        if request.url() == "/api/mesh/crew-builds" {
            pending.pop_front().unwrap().respond_with(request, |body| {
                assert_eq!(body["project_key"], remote_project);
                body["project_key"] = json!("$GO_PROJECT");
                *launched.lock().unwrap() = body["session_id"].as_str().unwrap().into();
                body["session_id"] = json!("$BUILD");
            });
        } else {
            mesh::discovery(request);
        }
    });
    let mesh = mesh::Mesh::new(remote);
    let mut command = replay.command();
    mesh.configure(&mut command);
    let fixture = replay.root().join("reply.jsonl");
    fs::write(&fixture, "").unwrap();
    command
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", fixture)
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    if !claim {
        let mut session = String::new();
        let route = "/api/crew/threads/rust-thread/items/1/answer";
        for _ in 0..2 {
            let response = browser(
                "POST",
                route,
                r#"{"op_id":"Approve","value":"start"}"#,
                address,
                200,
            );
            let reply: Value = serde_json::from_slice(&response).unwrap();
            let mut build = reply["item"]["body"].clone();
            assert_eq!(build["project_key"], go_project);
            let id = build["session_id"].as_str().unwrap();
            if session.is_empty() {
                session = id.into();
            }
            assert_eq!(session, id);
            build["project_key"] = json!("$GO_PROJECT");
            build["session_id"] = json!("$BUILD");
            assert_eq!(build, want[1]);
        }
        assert_eq!(*observed.lock().unwrap(), session);
        drop((server, mesh, peer));
        replay.check_budget("Crew Build approval");
        return;
    }
    assert!(observed.lock().unwrap().is_empty());
    let session = format!("session-{}", "1".repeat(32));
    let worker = WorkerCleanup(
        replay
            .home
            .join("network/sessions")
            .join(&session)
            .join("worker.json"),
    );
    mesh.ready();
    for incoming in recording::<mesh::Exchange>(name, "incoming.json") {
        let mut input: Value = serde_json::from_str(&incoming.input).unwrap();
        assert_eq!(input["project_key"], "$RUST_PROJECT");
        assert_eq!(input["session_id"], "$RUST_BUILD");
        input["project_key"] = json!(rust_project);
        input["session_id"] = json!(session);
        let reply = peer_http(
            &incoming.method,
            &incoming.path,
            json!(incoming.request),
            &input.to_string(),
        )
        .request(mesh.inbound);
        assert_eq!(
            reply.status,
            incoming.status,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
    }
    let query = format!("SELECT json_array(node_id,directory,project_key,json_extract(started_by,'$.incarnation'),json_extract(started_by,'$.user'),tools,code_mode,replace_shell,json(crew_link)) FROM sessions WHERE id='{session}'");
    assert_eq!(
        db_value(&mut db, &query),
        json!(["rust-node",checkout,rust_project,"mesh-owner","owner@example.com",1,1,0,{"thread_id":"go-thread","agent_id":"lead"}])
    );
    let prompt = format!(
        "Project: {rust_project}

{}",
        want[2].as_str().unwrap()
    );
    let query = format!("SELECT coalesce((SELECT json_quote(json_extract(body,'$.payload.text.text')) FROM conversation_events WHERE session_id='{session}' AND kind='queued_prompt' ORDER BY seq LIMIT 1),'null')");
    await_state(&mut db, &query, &json!(prompt));
    drop((worker, server, mesh, peer));
    replay.check_budget(name);
}

use super::super::{fs, http::announce, recording, Duration, Replay};
use super::replication::{browser, OriginRecording};
use super::{
    await_state, db_value, gateway_db, mesh, peer_http, pin_home, seed_mesh_owner, serve, sql,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{os::unix::fs::MetadataExt, sync::mpsc};

#[derive(Deserialize)]
struct LegacyReply {
    status: u16,
    body: String,
}

#[test]
fn recorded_gateway_rolling_upgrade() {
    let name = "TestRustRollingUpgradeGoParity";
    let replay = Replay::new();
    let Some(db_library) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let mut db = gateway_db(&replay, &db_library);
    seed_mesh_owner(&mut db);
    let project = replay.root().join("project");
    fs::create_dir(&project).unwrap();
    let project = fs::canonicalize(project).unwrap();
    fs::write(project.join("agentpack.toml"), "name='rolling-rust'\n").unwrap();
    fs::write(project.join("pack.lock"), "lockfile_version=2\n").unwrap();
    sql(
        &mut db,
        &format!(
            "INSERT INTO sessions(id,node_id,name,directory,folder_id,transport) VALUES ('rolling-rust','rust-node','from-rust','{}','{:x}','acp');
             INSERT INTO agent_credentials(key,value) VALUES ('rolling-rust',json_object('rev',4,'fixture','synthetic-rust'))",
            project.to_string_lossy().replace('\'', "''"),
            project.metadata().unwrap().ino()
        ),
    );
    let origin = recording::<OriginRecording>(name, "origin.json")
        .pop()
        .unwrap();
    let schema = origin.index["schema"].as_i64().unwrap();
    let legacy = recording::<mesh::Exchange>(name, "legacy.json")
        .pop()
        .unwrap();
    let release = recording::<mesh::Exchange>(name, "release.json")
        .pop()
        .unwrap();
    let (release_seen, old_main) = mpsc::sync_channel(1);
    let (peer, address) =
        mesh::FakeServer::tcp(
            move |request| match request.url().split('?').next().unwrap() {
                "/api/projects/artifacts" => legacy.respond(request),
                "/api/sync/main/release" => {
                    release.respond(request);
                    release_seen.try_send(()).unwrap();
                }
                _ => origin.serve(request),
            },
        );
    let mesh = mesh::Mesh::new(address);
    let mut command = replay.command();
    mesh.configure(&mut command);
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (server, address) = serve(command);
    let enrolled = "SELECT json(count(*)) FROM registry_peers WHERE node_id='go-node' AND mesh=1 AND removed=0";
    await_state(&mut db, enrolled, &json!(1));
    browser(
        "POST",
        "/api/library/replication/sync",
        r#"{"peer":"go-node"}"#,
        address,
        200,
    );
    let state = "SELECT json_array(
        (SELECT name FROM sessions WHERE id='rolling-go'), (SELECT name FROM sessions WHERE id='rolling-rust'),
        (SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='rolling-go'),
        (SELECT json_extract(value,'$.rev') FROM agent_credentials WHERE key='rolling-rust'),
        (SELECT json_extract(value,'$.fixture') FROM agent_credentials WHERE key='rolling-go'),
        (SELECT json_extract(value,'$.fixture') FROM agent_credentials WHERE key='rolling-rust'))";
    let want = json!(recording::<Value>(name, "state.json"));
    await_state(&mut db, state, &want);
    let roles = "SELECT json_array((SELECT value FROM mesh_settings WHERE key='main_node'),
        (SELECT CAST(value AS INTEGER) FROM mesh_settings WHERE key='main_epoch'),
        (SELECT value FROM mesh_settings WHERE key='archive_node'))";
    await_state(&mut db, roles, &json!(["go-node", 1, "go-node"]));

    let library_path = "/api/library/agentpacks";
    browser(
        "POST",
        library_path,
        &json!({"agentpack_id":"b".repeat(32),"name":"Rust Library","directory":project})
            .to_string(),
        address,
        200,
    );
    let listed: Vec<Value> =
        serde_json::from_slice(&browser("GET", library_path, "", address, 200)).unwrap();
    let names = recording::<String>(name, "library.json");
    assert_eq!(
        listed
            .iter()
            .map(|pack| pack["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        names
    );

    let legacy_browser = recording::<LegacyReply>(name, "legacy-browser.json")
        .pop()
        .unwrap();
    let missing = browser(
        "GET",
        "/api/projects/artifacts?directory=%2Ffixture&node=go-node",
        "",
        address,
        legacy_browser.status,
    );
    assert_eq!(missing, legacy_browser.body.as_bytes());

    let run_main = |args: &[&str], input: &[u8]| {
        let mut command = replay.command();
        command.args(["gateway", "main"]).args(args);
        let (mut child, reply) = announce(command, Some(input));
        assert!(!reply.is_empty() && child.wait_for_exit(Duration::from_millis(300)).success());
    };
    let roles_recorded = recording::<Value>(name, "main.json");
    run_main(&["set"], b"switch\n");
    old_main
        .recv_timeout(Duration::from_millis(200))
        .expect("Rust requested the old Main to release its epoch");
    assert_eq!(db_value(&mut db, roles), roles_recorded[0]);
    run_main(&["archive-ready", "--empty"], b"");
    assert_eq!(db_value(&mut db, roles), roles_recorded[1]);

    mesh.ready();
    let site = db_value(
        &mut db,
        "SELECT json_quote(lower(hex(site))) FROM sync_meta",
    );
    let path = format!(
        "/api/sync/log?schema={schema}&origin={}&after=0",
        site.as_str().unwrap()
    );
    let reply = peer_http("GET", &path, json!({}), "").request(mesh.inbound);
    assert_eq!(reply.status, 200);
    let page: Value = serde_json::from_slice(&reply.body).unwrap();
    let changes = page["changes"].as_array().unwrap();
    let exports = |table: &'static str, column: &'static str| {
        changes
            .iter()
            .filter(move |row| row["table"] == table && row["column"] == column)
    };
    assert!(exports("sessions", "name").any(|row| row["value"]["data"] == want[1]));
    assert!(exports("agent_credentials", "value").any(|row| {
        let value: Value = serde_json::from_str(row["value"]["data"].as_str().unwrap()).unwrap();
        value["rev"] == want[3] && value["fixture"] == want[5]
    }));
    assert!(exports("registry_names", "body").any(|row| {
        let value: Value = serde_json::from_str(row["value"]["data"].as_str().unwrap()).unwrap();
        value["name"] == names[1]
    }));
    assert!(exports("registry_objects", "body").any(|row| {
        let value: Value = serde_json::from_str(row["value"]["data"].as_str().unwrap()).unwrap();
        value["agentpack_id"] == listed[1]["id"] && value["manifest"].is_string()
    }));
    drop((server, mesh, peer));
    replay.check_budget(name);
}

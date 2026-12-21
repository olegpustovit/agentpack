use super::{serve, HttpObservation};
use crate::{
    db::{db_value, init_db, open_db, sql},
    fixture, fs, Deserialize, Replay, Sha256,
};
use serde_json::Value;
use sha2::Digest;

const NAME: &str = "TestRustBrowserStartupGoParity";

#[derive(Deserialize)]
struct Startup {
    claim: String,
    http: Vec<HttpObservation>,
    schema_sha256: String,
    schema_version: u32,
}

fn startup() -> Startup {
    serde_json::from_slice(&fs::read(fixture(NAME).join("startup.json")).unwrap()).unwrap()
}

fn state(replay: &Replay, action: &str) -> Vec<u8> {
    let output = replay.command().args(["state", action]).output().unwrap();
    assert!(
        output.status.success(),
        "{action}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn recorded_browser_startup_without_ui() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let fixture = startup();
    let mut db = init_db(&replay, &library);
    sql(
        &mut db,
        "UPDATE local_node SET node_id='parity-node' WHERE id=1",
    );
    drop(db);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, address) = serve(command);
    let claim = HttpObservation {
        method: "POST".into(),
        path: "/api/claim".into(),
        input: fixture.claim,
        request: [("Origin".into(), "$ORIGIN".into())].into(),
        ..Default::default()
    }
    .request(address);
    assert_eq!(claim.status, 200);
    let get = |path: &str| {
        HttpObservation {
            method: "GET".into(),
            path: path.into(),
            ..Default::default()
        }
        .request(address)
    };
    for path in ["/", "/sessions", "/assets/index.js", "/login"] {
        let reply = get(path);
        assert_eq!(reply.status, 404, "{path}");
        assert_eq!(
            reply.header("Content-Type"),
            "text/plain; charset=utf-8",
            "{path}"
        );
        assert_eq!(
            reply.body, b"This gateway has no web interface. Use the Agentpack app.\n",
            "{path}"
        );
    }
    let config = get("/api/config");
    assert_eq!(config.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&config.body).unwrap(),
        serde_json::json!({
            "ui_build_id": "", "conversation_events": true, "partial_gateway_events": true,
            "conversation_config_log": true, "debug_chat_timings": true,
        })
    );
    assert_eq!(get("/api/unknown").status, 401);
    for path in [
        "/mcp",
        "/.well-known/oauth-protected-resource",
        "/oauth/authorize",
        "/.well-known/oauth-unknown",
    ] {
        let reply = get(path);
        assert!(
            !reply.header("Content-Type").contains("text/html"),
            "{path}"
        );
        if path != "/.well-known/oauth-protected-resource" {
            assert_ne!(reply.status, 200, "{path}");
        }
    }
    let rebind = HttpObservation {
        method: "GET".into(),
        path: "/".into(),
        request: [("Host".into(), "rebind.example".into())].into(),
        ..Default::default()
    }
    .request(address);
    assert_eq!(rebind.status, 403);
    drop(gateway);
    replay.check_budget(NAME);
}

#[test]
fn recorded_browser_startup_state() {
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    state(&replay, "init");
    let before = state(&replay, "inspect");
    state(&replay, "init");
    assert_eq!(state(&replay, "inspect"), before);
    let mut command = replay.command();
    command.arg("serve-browser");
    let (gateway, address) = serve(command);
    for step in startup()
        .http
        .into_iter()
        .filter(|step| step.path == "/healthz")
    {
        step.check_static(address);
    }
    drop(gateway);
    replay.check_budget(NAME);
}

#[test]
fn recorded_browser_startup_previous_schema() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let fixture = startup();
    let mut db = init_db(&replay, &library);
    sql(&mut db, &format!("DROP INDEX crew_tell_posts_pending; DROP TABLE crew_tell_posts; UPDATE schema_meta SET version={}", fixture.schema_version - 1));
    drop(db);
    state(&replay, "init");
    let mut db = open_db(&library, &replay.home.join("state.db"));
    let mut objects = Vec::new();
    loop {
        let batch = db_value(&mut db, &format!("SELECT json_group_array(json_array(type,name,tbl_name,sql)) FROM (SELECT * FROM sqlite_schema ORDER BY type,name LIMIT 8 OFFSET {})", objects.len()));
        let batch = batch.as_array().unwrap();
        if batch.is_empty() {
            break;
        }
        objects.extend_from_slice(batch);
    }
    let checksum: String = Sha256::digest(serde_json::to_vec(&objects).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(checksum, fixture.schema_sha256);
    replay.check_budget(NAME);
}

#[test]
fn recorded_browser_startup_newer_schema() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let fixture = startup();
    let mut db = init_db(&replay, &library);
    sql(
        &mut db,
        &format!(
            "UPDATE schema_meta SET version={}",
            fixture.schema_version + 1
        ),
    );
    drop(db);
    let path = replay.home.join("state.db");
    let before = Sha256::digest(fs::read(&path).unwrap());
    let output = replay.command().args(["state", "init"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let expected = format!(
        "unsupported state schema {}; this host supports {}",
        fixture.schema_version + 1,
        fixture.schema_version
    );
    assert!(
        !output.status.success() && stderr.contains(&expected),
        "{stderr}"
    );
    assert_eq!(Sha256::digest(fs::read(path).unwrap()), before);
    replay.check_budget(NAME);
}

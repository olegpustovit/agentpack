use super::{
    db::*,
    fixture, fs,
    http::{serve, HttpObservation},
    Deserialize, Duration, Path, Replay,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;

const NAME: &str = "TestRustFreshBootstrapGoParity";

#[derive(Deserialize)]
struct Bootstrap {
    schema_sha256: String,
    identity_prefix: String,
}

fn assert_bootstrap(replay: &Replay, library: &Path) -> String {
    let input: Bootstrap =
        serde_json::from_slice(&fs::read(fixture(NAME).join("bootstrap.json")).unwrap()).unwrap();
    let state = replay.home.join("state.db");
    assert_private(&replay.home, 0o700);
    assert_private(&state, 0o600);
    let mut db = open_db(library, &state);
    let mut objects = Vec::new();
    loop {
        let query = format!("SELECT json_group_array(sql) FROM (SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name LIMIT 8 OFFSET {})", objects.len());
        let batch = db_value(&mut db, &query);
        let batch = batch.as_array().unwrap();
        if batch.is_empty() {
            break;
        }
        objects.extend(batch.iter().map(|sql| sql.as_str().unwrap().to_owned()));
    }
    let digest: String = Sha256::digest(objects.join("\n"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, input.schema_sha256);
    let id = db_value(&mut db, "SELECT json_array(node_id,length(site),lower(hex(site))) FROM local_node JOIN sync_meta ON sync_meta.id=local_node.id");
    let node = id[0].as_str().unwrap();
    assert_eq!(id[1], 16);
    assert_eq!(node, input.identity_prefix + id[2].as_str().unwrap());
    node.to_owned()
}

fn assert_private(path: &Path, mode: u32) {
    let info = fs::symlink_metadata(path).unwrap();
    assert_eq!(
        info.permissions().mode() & 0o777,
        mode,
        "{}",
        path.display()
    );
    assert_eq!(info.is_dir(), mode == 0o700, "{}", path.display());
    assert_eq!(info.is_file(), mode == 0o600, "{}", path.display());
}

#[test]
fn recorded_fresh_bootstrap_concurrent() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    fs::create_dir(&replay.home).unwrap();
    fs::set_permissions(&replay.home, fs::Permissions::from_mode(0o755)).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let output = replay.command().args(["state", "init"]).output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            });
        }
    });
    assert_bootstrap(&replay, &library);
    replay.check_budget(NAME);
}

#[test]
fn recorded_fresh_bootstrap_reopen() {
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    let init = || {
        let output = replay.command().args(["state", "init"]).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    init();
    let inspect = || {
        let output = replay
            .command()
            .args(["state", "inspect"])
            .output()
            .unwrap();
        assert!(output.status.success());
        output.stdout
    };
    let before = inspect();
    init();
    assert_eq!(before, inspect());
    replay.check_budget(NAME);
}

#[test]
fn recorded_fresh_bootstrap_redirect() {
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    let target = replay.root().join("redirect-target");
    fs::create_dir(&target).unwrap();
    std::os::unix::fs::symlink(&target, &replay.home).unwrap();
    let output = replay.command().args(["state", "init"]).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("private directory"));
    assert!(!target.join("state.db").exists());
    replay.check_budget(NAME);
}

#[test]
fn recorded_fresh_bootstrap_gateway() {
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut command = replay.command();
    command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let (mut gateway, address) = serve(command);
    let network = replay.home.join("network");
    for path in [
        "state.db",
        "state.db-wal",
        "state.db-shm",
        "network/gateway.lock",
        "network/node.json",
    ] {
        assert_private(&replay.home.join(path), 0o600);
    }
    assert_private(&network, 0o700);
    let node: Value =
        serde_json::from_slice(&fs::read(network.join("node.json")).unwrap()).unwrap();
    let token = node["secret"].as_str().unwrap();
    let reply = HttpObservation {
        method: "GET".into(),
        path: "/api/identity".into(),
        request: [("Authorization".into(), format!("Bearer {token}"))].into(),
        ..Default::default()
    }
    .request(address);
    assert_eq!(reply.status, 200);
    let identity: Value = serde_json::from_slice(&reply.body).unwrap();
    assert!(replay
        .command()
        .args(["gateway", "stop"])
        .status()
        .unwrap()
        .success());
    assert!(gateway.wait_for_exit(Duration::from_secs(1)).success());
    assert!(!network.join("node.json").exists());
    assert_private(&network.join("disabled"), 0o600);
    assert_eq!(identity["node"]["id"], assert_bootstrap(&replay, &library));
    drop(gateway);
    replay.check_budget(NAME);
}

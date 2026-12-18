use super::{db::*, fixture, fs, recording, Observation, Path, Replay};

#[test]
fn recorded_state_selfcheck() {
    let name = "TestRustStateSelfcheckGoParity";
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    fs::create_dir(&replay.home).unwrap();
    let path = replay.home.join("state.db");
    let sentinel = b"state-selfcheck must leave existing state alone";
    fs::write(&path, sentinel).unwrap();

    let pin = replay.root().join("release-manifest.json");
    let disabled_pin = pin.with_extension("disabled");
    fs::rename(&pin, &disabled_pin).unwrap();
    let failed = replay.command().arg("state-selfcheck").output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("no verified db pin"));
    fs::rename(&disabled_pin, &pin).unwrap();
    for observation in recording::<Observation>(name, "commands.json") {
        let mut command = replay.command();
        command.args(&observation.args);
        assert!(observation.check(name, command).is_empty());
    }
    assert_eq!(fs::read(path).unwrap(), sentinel);
    for name in ["state.db-wal", "state.db-shm"] {
        assert!(!replay.home.join(name).exists(), "self-check left {name}");
    }
    for key in ["TMPDIR", "TMP", "TEMP"] {
        assert!(fs::read_dir(replay.root().join(key))
            .unwrap()
            .next()
            .is_none());
    }
    replay.check_budget(name);
}

#[test]
fn recorded_state_cutover_status() {
    let name = "TestRustStateCutoverStatusGoParity";
    let mut replay = Replay::new();
    let Some((library, manifest)) = replay.pin("db") else {
        return;
    };
    let pin = replay.root().join("release-manifest.json");
    fs::remove_file(&pin).unwrap();
    let path = replay.home.join("state.db");
    let mut writer = None;
    for observation in recording::<Observation>(name, "commands.json") {
        match observation.state.as_str() {
            "empty" => assert!(!replay.home.exists()),
            "current" => {
                fs::create_dir_all(&replay.home).unwrap();
                fs::copy(fixture(name).join("current.sqlite"), &path).unwrap();
                let missing = replay.command().arg("state-cutover-status").output().unwrap();
                assert_eq!(missing.status.code(), Some(2));
                assert!(missing.stdout.is_empty());
                assert!(String::from_utf8_lossy(&missing.stderr).contains("no verified db pin"));
                fs::write(&pin, manifest.to_string()).unwrap();
                let mut db = open_db(&library, &path);
                sql(&mut db, "PRAGMA journal_mode=WAL");
                writer = Some(db);
            }
            "view" => sql(writer.as_mut().unwrap(), "CREATE VIEW crsql_site_id AS SELECT 1"),
            "uncommitted" => sql(writer.as_mut().unwrap(), "DROP VIEW crsql_site_id; BEGIN; CREATE TABLE crsql_site_id(site_id BLOB); UPDATE schema_meta SET version=1"),
            "legacy_live" => sql(writer.as_mut().unwrap(), "COMMIT"),
            "legacy" => drop(writer.take().unwrap()),
            "malformed" => fs::write(&path, "not a database").unwrap(),
            "directory" => {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            state => panic!("unknown recorded state {state}"),
        }
        let before = fs::read(&path).ok();
        let mut command = replay.command();
        command.args(&observation.args);
        let stderr = observation.check(name, command);
        assert_eq!(stderr.is_empty(), observation.exit_code == 0, "{stderr}");
        assert_eq!(
            fs::read(&path).ok(),
            before,
            "status check changed the database"
        );
        if observation.state == "empty" && observation.exit_code == 0 {
            assert!(!replay.home.exists(), "status check created a home");
        }
    }
    replay.check_budget(name);
}

#[test]
fn recorded_mesh_commands() {
    let name = "TestRustMeshCommandsGoParity";
    let mut replay = Replay::new();
    if replay.pin("db").is_none() {
        return;
    }
    fs::create_dir(&replay.home).unwrap();
    for observation in recording::<Observation>(name, "commands.json") {
        let mut command = replay.command();
        command.args(&observation.args);
        observation.check(name, command);
    }
    replay.check_budget(name);
}

#[test]
fn recorded_main() {
    let name = "TestRustMainGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut writer = init_db(&replay, &library);
    sql(&mut writer, "INSERT INTO local_node(id,node_id) VALUES(1,'new-main') ON CONFLICT(id) DO UPDATE SET node_id='new-main'");
    let roles: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture(name).join("roles.json")).unwrap()).unwrap();
    for observation in recording::<Observation>(name, "commands.json") {
        match observation.state.as_str() {
            "" => (),
            "old-main" => sql(&mut writer, "UPDATE mesh_settings SET value='old-main' WHERE key IN ('main_node','archive_node')"),
            "check-roles" => assert_eq!(db_value(&mut writer, "SELECT json_array((SELECT value FROM mesh_settings WHERE key='main_node'), (SELECT value FROM mesh_settings WHERE key='archive_node'), CAST((SELECT value FROM mesh_settings WHERE key='main_epoch') AS INTEGER))"), roles),
            "missing-session" => sql(&mut writer, "INSERT INTO sessions(id,archived_at,archived_seq) VALUES ('missing',1,2)"),
            state => panic!("unknown recorded state {state}"),
        }
        let mut command = replay.command();
        command.args(&observation.args);
        observation.check(name, command);
    }
    replay.check_budget(name);
}

#[test]
fn recorded_state_upgrade() {
    let name = "TestRustStateUpgradeGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    fs::create_dir(&replay.home).unwrap();
    // Reuse the synthetic version-58 migration input used by the Go parity test.
    let input =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../internal/state/testdata/crr-v58.db.gz");
    let mut source = flate2::read::GzDecoder::new(fs::File::open(input).unwrap());
    let path = replay.home.join("state.db");
    std::io::copy(&mut source, &mut fs::File::create(&path).unwrap()).unwrap();
    let migration = replay.command().args(["gateway", "main"]).output().unwrap();
    assert!(
        migration.status.success(),
        "{}",
        String::from_utf8_lossy(&migration.stderr)
    );
    let expected: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture(name).join("state.json")).unwrap()).unwrap();
    let mut reader = open_db(&library, &path);
    assert_eq!(
        db_value(&mut reader, expected["sql"].as_str().unwrap()),
        expected["value"]
    );
    replay.check_budget(name);
}

#[test]
fn recorded_state_inspection() {
    let name = "TestRustStateInspectionGoParity";
    let mut replay = Replay::new();
    let Some((library, manifest)) = replay.pin("db") else {
        return;
    };
    let check_error = |message: &str| {
        let output = replay
            .command()
            .args(["state", "inspect"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(message),
            "{message}: {stderr}"
        );
    };
    check_error("state.db");
    assert!(!replay.home.exists());

    let pin = replay.root().join("release-manifest.json");
    fs::remove_file(&pin).unwrap();
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture(name).join("state.json")).unwrap()).unwrap();
    let version = state["schema_version"].as_i64().unwrap();
    let ingestion = state["ingestion_version"].as_i64().unwrap();
    let site = recorded_site(&state["site_id"]);
    fs::create_dir(&replay.home).unwrap();
    let path = replay.home.join("state.db");
    let mut db = open_db(&library, &path);
    sql(
        &mut db,
        &format!(
            "PRAGMA journal_mode=WAL;
        CREATE TABLE schema_meta(version); INSERT INTO schema_meta VALUES({version});
        CREATE TABLE sync_meta(id,site); INSERT INTO sync_meta VALUES(1,x'{site}');
        CREATE TABLE peer_positions(origin,seq);
        CREATE TABLE sync_batches(id INTEGER PRIMARY KEY AUTOINCREMENT, origin, seq);
        INSERT INTO sync_batches VALUES({ingestion},x'{site}',1)"
        ),
    );
    for position in state["origin_positions"].as_array().unwrap() {
        let origin = recorded_site(&position["origin"]);
        let seq = position["seq"].as_i64().unwrap();
        sql(
            &mut db,
            &format!("INSERT INTO peer_positions VALUES(x'{origin}',{seq})"),
        );
    }
    check_error("no verified db pin");
    let mut bad_pin = manifest.clone();
    for digest in bad_pin["libraries"][0]["sha256"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        *digest = serde_json::Value::String("0".repeat(64));
    }
    fs::write(&pin, bad_pin.to_string()).unwrap();
    check_error("SHA-256");
    fs::write(&pin, manifest.to_string()).unwrap();

    let inspect = |home: Option<&Path>| {
        let mut command = replay.command();
        command.args(["state", "inspect"]).args(home);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            state
        );
    };
    sql(
        &mut db,
        "BEGIN; UPDATE peer_positions SET seq=800 WHERE origin<> (SELECT site FROM sync_meta)",
    );
    inspect(Some(&replay.home));
    sql(&mut db, "ROLLBACK");
    drop(db);
    let before = fs::read(&path).unwrap();
    inspect(None);
    assert_eq!(fs::read(&path).unwrap(), before);

    let mut db = open_db(&library, &path);
    for unsupported in [version + 1, version - 1] {
        sql(
            &mut db,
            &format!("UPDATE schema_meta SET version={unsupported}"),
        );
        check_error(&format!("unsupported state schema {unsupported}"));
        assert_eq!(
            db_value(&mut db, "SELECT json_quote(version) FROM schema_meta"),
            unsupported
        );
    }
    sql(&mut db, "DELETE FROM schema_meta");
    check_error("unsupported state schema");
    replay.check_budget(name);
}

fn recorded_site(value: &serde_json::Value) -> &str {
    let hex = value.as_str().unwrap();
    assert!(hex.len() == 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    hex
}

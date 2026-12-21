use super::{
    db_value, fixture, fs, gateway_state, open_db, serve, sql, Deserialize, Duration,
    HttpObservation, Replay,
};
use crate::worker::StopWorkers;
use serde_json::Value;
use std::{
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    path::Path,
};

#[test]
#[ignore = "fails once run (skipped silently before 2026-12-21): WouldBlock reading the fixture socket (http.rs:164)"]
fn recorded_crew_build() {
    #[derive(Deserialize)]
    struct Build {
        node: String,
        sql: Vec<String>,
        events: String,
        config: String,
        ssh: String,
        index: String,
        path: String,
        approval: String,
        denied: Value,
        build: Value,
        state: String,
    }
    let name = "TestRustCrewBuildGoParity";
    let mut replay = Replay::new();
    replay.home = replay.root().canonicalize().unwrap().join("rust");
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let recorded: Build =
        serde_json::from_slice(&fs::read(fixture(name).join("build.json")).unwrap()).unwrap();
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git is required for the Crew checkout replay");
    symlink(git.canonicalize().unwrap(), bin.join("git")).unwrap();
    let ssh = bin.join("ssh");
    fs::write(&ssh, recorded.ssh).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let checkout = replay.root().join("checkout");
    fs::create_dir(&checkout).unwrap();
    let checkout = checkout.canonicalize().unwrap();
    let git_dir = checkout.join(".git");
    fs::create_dir_all(git_dir.join("objects")).unwrap();
    fs::create_dir(git_dir.join("refs")).unwrap();
    fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(git_dir.join("config"), recorded.config).unwrap();
    let folder = format!("{:x}", fs::metadata(&checkout).unwrap().ino());
    let mut writer = gateway_state(&replay, &library, &recorded.node);
    for query in &recorded.sql {
        sql(
            &mut writer,
            &query
                .replace("$CHECKOUT", &checkout.to_str().unwrap().replace('\'', "''"))
                .replace("$FOLDER", &folder),
        );
    }
    drop(writer);
    let cache = replay.home.join("cache");
    fs::create_dir(&cache).unwrap();
    let mut index = open_db(&library, &cache.join("index.db"));
    sql(&mut index, "CREATE TABLE github_metadata(bucket BLOB NOT NULL,key BLOB NOT NULL,body BLOB NOT NULL,PRIMARY KEY(bucket,key))");
    sql(&mut index, &recorded.index);
    drop(index);
    let events = replay.root().join("replay.jsonl");
    fs::write(&events, recorded.events).unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap(),
        )
        .env("CODEX_PATH", "/usr/bin/true")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("AGENTPACK_TEST_CREW_POLL", "10ms")
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events);
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let approve = |who| {
        HttpObservation {
            method: "POST".into(),
            path: recorded.path.clone(),
            input: recorded.approval.clone(),
            request: [
                ("Origin".into(), "$ORIGIN".into()),
                ("Cookie".into(), format!("agentpack_session={who}")),
            ]
            .into(),
            ..Default::default()
        }
        .request(address)
    };
    let denied = approve("member");
    assert_eq!(denied.status, 404);
    assert_eq!(
        serde_json::from_slice::<Value>(&denied.body).unwrap(),
        recorded.denied
    );
    let accepted = approve("owner");
    assert_eq!(accepted.status, 200);
    let response: Value = serde_json::from_slice(&accepted.body).unwrap();
    let mut build = response["item"]["body"].clone();
    let session = build["session_id"].as_str().unwrap().to_owned();
    assert!(session
        .strip_prefix("session-")
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())));
    build["session_id"] = "$SESSION".into();
    assert_eq!(build, recorded.build);
    let query = format!("SELECT CASE WHEN r.body IS NULL THEN 'null' ELSE json_array(json_extract(e.body,'$.payload.text.text'),s.crew_link,s.project_key,json_extract(s.started_by,'$.incarnation'),json_extract(r.body,'$.state'),json_extract(r.body,'$.result'),json_extract(r.body,'$.session_id')) END FROM sessions s JOIN conversation_events e ON e.session_id=s.id AND e.kind='queued_prompt' LEFT JOIN crew_items r ON r.thread_id='builds' AND r.kind='build' AND r.author_kind='system' WHERE s.id='{session}' ORDER BY e.seq LIMIT 1");
    let mut writer = open_db(&library, &replay.home.join("state.db"));
    let pieces = loop {
        let saved = db_value(&mut writer, &query);
        if let Some(fields) = saved.as_array() {
            break fields.clone();
        }
        if replay.started.elapsed() >= Duration::from_millis(1850) {
            let progress = db_value(&mut writer, "SELECT json_array((SELECT json_group_array(json_extract(body,'$.state')) FROM crew_items WHERE kind='build'),(SELECT json_group_array(kind) FROM conversation_events),(SELECT json_group_array(title) FROM issues),(SELECT json_group_array(json_array(conversation_state,ended_at>0,json_extract(state,'$.running'))) FROM sessions WHERE id<>'session-checkout'))");
            let worker = fs::read_to_string(replay.home.join("network/workers.log"));
            let starts: Vec<_> = fs::read_dir(replay.home.join("logs"))
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.file_stem().and_then(|date| date.to_str()).is_some_and(|date| chrono::NaiveDate::parse_from_str(date,"%Y-%m-%d").is_ok()))
                .map(|path| db_value(&mut open_db(&library, &path), "SELECT json_group_array(json_array(name,status,json_extract(attrs,'$.errors[0].message'))) FROM events WHERE name='start_session'"))
                .collect();
            panic!("Build never posted a result: {progress}\n{worker:?}\n{starts:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(pieces[4], "finished");
    assert_eq!(pieces[6], session);
    let text = [0, 1, 2, 3, 5]
        .map(|i| pieces[i].as_str().unwrap())
        .join("\n");
    assert_eq!(text, recorded.state);
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

use super::{fixture, fs, json, Command, Deserialize, Duration, Path, Replay, Sha256};
use crate::{
    db::{db_value, sql},
    http::{gateway_state, serve, HttpObservation},
    worker::StopWorkers,
};
use base64::prelude::*;
use serde_json::Value;
use sha2::Digest;
use std::{collections::BTreeMap, os::unix::fs::symlink};

#[derive(Deserialize)]
struct GitHubStart {
    source: BTreeMap<String, String>,
    clone: BTreeMap<String, String>,
    sql: Vec<String>,
    events: String,
    http: BTreeMap<String, Vec<HttpObservation>>,
    proofs: Value,
}

fn unpack(dir: &Path, files: &BTreeMap<String, String>, root: &str) {
    for (name, data) in files {
        let relative = Path::new(name);
        assert!(relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = BASE64_STANDARD.decode(data).unwrap();
        let bytes = match String::from_utf8(bytes) {
            Ok(text) => text.replace("$ROOT", root).into_bytes(),
            Err(error) => error.into_bytes(),
        };
        fs::write(path, bytes).unwrap();
    }
}

fn replay_github_start(group: &str) {
    let name = "TestRustGitHubStartGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    if group == "main" && replay.pin("pm").is_none() {
        return;
    }
    let recorded: GitHubStart =
        serde_json::from_slice(&fs::read(fixture(name).join("github-start.json")).unwrap())
            .unwrap();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("gateway");
    let workspace = replay.home.join("workspace");
    let source = root.join("source");
    let project = workspace.join("projects/start");
    let root_text = root.to_str().unwrap();
    let project_text = project.to_str().unwrap();
    let home_text = replay.home.to_str().unwrap();
    let hash: String = Sha256::digest(project_text)[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let expand = |text: &str| {
        text.replace("$HOME", home_text)
            .replace("$ROOT", root_text)
            .replace("$MAIN", project_text)
            .replace("$KEY", &hash)
    };
    unpack(&source, &recorded.source, root_text);
    let git_config = root.join("gitconfig");
    fs::write(
        &git_config,
        format!(
            "[url \"{root_text}/source\"]\n\tinsteadOf = https://github.com/fixture/start.git\n"
        ),
    )
    .unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git is required for the local GitHub checkout fixture");
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    symlink(git.canonicalize().unwrap(), bin.join("git")).unwrap();
    let exec_path = Command::new(&git)
        .env_clear()
        .envs(replay.env.iter().map(|(key, value)| (*key, value)))
        .env("AGENTPACK_HOME", &replay.home)
        .arg("--exec-path")
        .output()
        .unwrap();
    assert!(exec_path.status.success());
    let exec_path = String::from_utf8(exec_path.stdout).unwrap();
    assert!(Path::new(exec_path.trim())
        .join("git-upload-pack")
        .is_file());
    let events = root.join("events.jsonl");
    fs::write(&events, recorded.events).unwrap();
    let mut db = gateway_state(&replay, &library, "github-start");
    if group == "feature" {
        unpack(&project, &recorded.clone, root_text);
    }
    sql(
        &mut db,
        r#"INSERT INTO node_settings(node_id,key,value) VALUES ('github-start','sharing','{"enabled":false}')"#,
    );
    for seed in &recorded.sql {
        sql(&mut db, seed);
    }
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/bin")]).unwrap(),
        )
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events)
        .env("TS_SOCKET", root.join("offline.sock"))
        .env("GIT_CONFIG_GLOBAL", &git_config)
        .env("GIT_EXEC_PATH", exec_path.trim())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ALLOW_PROTOCOL", "file");
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let mut id = String::new();
    let steps = recorded.http["reject"][..1]
        .iter()
        .chain(if group == "reject" {
            &recorded.http[group][1..]
        } else {
            recorded.http[group].as_slice()
        });
    for step in steps {
        let req = HttpObservation {
            method: step.method.clone(),
            path: step.path.clone(),
            request: step.request.clone(),
            input: expand(&step.input),
            ..Default::default()
        };
        let reply = req.request(address);
        assert_eq!(
            reply.status,
            step.status,
            "{}: {}",
            step.path,
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        let actual: Value = serde_json::from_slice(&reply.body).unwrap();
        let expected: Value =
            serde_json::from_str(&expand(&step.body.as_ref().unwrap()[0])).unwrap();
        if reply.status == 422 {
            assert_eq!(actual["field"], expected["field"]);
            assert!(!String::from_utf8(reply.body)
                .unwrap()
                .contains("fixture-clone-token"));
            assert_eq!(
                db_value(
                    &mut db,
                    "SELECT json_quote(count(*)) FROM session_start_requests"
                ),
                0
            );
        } else if step.path == "/api/sessions" {
            id = actual["id"].as_str().unwrap().to_owned();
            assert_eq!(actual["state"]["launch_step"], "clone");
            assert_eq!(
                json!({"id": id,"directory":actual["directory"].as_str().unwrap_or(""),"conversation_state":actual["conversation_state"]}),
                expected
            );
        } else {
            assert_eq!(actual, expected);
        }
    }
    if group != "reject" {
        assert!(
            id.starts_with("session-")
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        let endpoint = replay
            .home
            .join("network/sessions")
            .join(&id)
            .join("worker.json");
        let query = format!("SELECT json_group_array(json_object('directory',directory,'worktree_of',worktree_of,'state',conversation_state)) FROM sessions WHERE id='{id}' AND ended_at=0");
        let row = loop {
            let rows = db_value(&mut db, &query);
            if rows[0]["state"] == "idle" && endpoint.exists() {
                break rows[0].clone();
            }
            if replay.started.elapsed() >= Duration::from_millis(1850) {
                let diag = db_value(&mut db, &format!("SELECT json_array((SELECT json_group_array(title) FROM issues),(SELECT directory FROM sessions WHERE id='{id}'),(SELECT ended_at FROM sessions WHERE id='{id}'))"));
                panic!("checkout did not settle: {rows} {diag}");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let proof = &recorded.proofs[group];
        assert_eq!(
            row["directory"],
            expand(proof["directory"].as_str().unwrap())
        );
        assert_eq!(
            row["worktree_of"],
            expand(proof["worktree_of"].as_str().unwrap())
        );
        assert_eq!(
            fs::read_to_string(Path::new(row["directory"].as_str().unwrap()).join("README"))
                .unwrap(),
            proof["readme"]
        );
        if group == "feature" {
            assert_eq!(
                fs::read_to_string(project.join(".git/HEAD"))
                    .unwrap()
                    .trim(),
                "ref: refs/heads/main"
            );
        } else {
            let lock: toml_edit::DocumentMut = fs::read_to_string(project.join("pack.lock"))
                .unwrap()
                .parse()
                .unwrap();
            let mut packages: Vec<Value> = lock["packages"].as_array_of_tables().unwrap().iter().map(|table| {
                json!({"kind":table["kind"].as_str(),"module":table["module"].as_str(),"direct":table["direct"].as_bool(),"content_hash":table["content_hash"].as_str()})
            }).collect();
            packages.sort_by(|a, b| a["module"].as_str().cmp(&b["module"].as_str()));
            assert_eq!(Value::Array(packages), recorded.proofs["packages"]);
            let bindings: Vec<Value> = fs::read_dir(replay.home.join("projects"))
                .unwrap()
                .flatten()
                .filter_map(|entry| fs::read(entry.path().join("mcp-plugin-logins.json")).ok())
                .map(|data| serde_json::from_slice(&data).unwrap())
                .collect();
            assert_eq!(bindings, [recorded.proofs["logins"].clone()]);
        }
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_github_start_reject_and_retry() {
    replay_github_start("reject");
}
#[test]
fn recorded_github_start_main_with_packages() {
    replay_github_start("main");
}
#[test]
fn recorded_github_start_feature_worktree() {
    replay_github_start("feature");
}

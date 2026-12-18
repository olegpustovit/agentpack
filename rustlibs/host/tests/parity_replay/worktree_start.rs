use super::{fixture, fs, json, Command, Deserialize, Duration, Path, Replay, Sha256};
use crate::{
    db::{db_value, sql},
    http::{gateway_state, serve, HttpObservation},
    worker::StopWorkers,
};
use base64::prelude::*;
use serde_json::Value;
use sha2::Digest;
use std::{
    collections::BTreeMap,
    os::unix::fs::{symlink, MetadataExt},
};

#[derive(Deserialize)]
struct WorktreeStart {
    files: BTreeMap<String, File>,
    parked_files: BTreeMap<String, File>,
    setup: Vec<String>,
    retry: Vec<String>,
    retry_plan: String,
    parked: Vec<String>,
    http: BTreeMap<String, Vec<HttpObservation>>,
    proofs: Value,
    events: String,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    bytes: String,
    #[serde(default)]
    link: String,
}

const SELECTED: &str = "session-0123456789abcdef0123456789abcdef";
const CREATED: &str = "session-1123456789abcdef0123456789abcdef";

fn replay_worktree_start(group: &str) {
    let name = "TestRustWorktreeStartGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: WorktreeStart =
        serde_json::from_slice(&fs::read(fixture(name).join("worktree-start.json")).unwrap())
            .unwrap();
    let root = replay.root().canonicalize().unwrap();
    let root_text = root.to_str().unwrap();
    let repo = root.join("repo");
    let origin = repo.join("subfolder");
    let worktree = root.join("workspace/worktrees");
    let key: String = Sha256::digest(repo.to_str().unwrap())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let selected = worktree.join(&key).join("selected");
    let created = worktree.join(&key).join("fixture-new-lane");
    let resolve = |text: &str| text.replace("$ROOT", root_text).replace("$KEY", &key);
    let files = if group == "parked" {
        &recorded.parked_files
    } else {
        &recorded.files
    };
    for (name, data) in files {
        let name = name.replace("$KEY", &key);
        let relative = Path::new(&name);
        assert!(relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if data.link.is_empty() {
            let bytes = BASE64_STANDARD.decode(&data.bytes).unwrap();
            let bytes = match String::from_utf8(bytes) {
                Ok(text) => resolve(&text).into_bytes(),
                Err(error) => error.into_bytes(),
            };
            fs::write(path, bytes).unwrap();
        } else {
            symlink(resolve(&data.link), path).unwrap();
        }
    }
    let inode = format!("{:x}", fs::metadata(&origin).unwrap().ino());
    let mut db = gateway_state(&replay, &library, "worktree-start-fixture");
    sql(
        &mut db,
        &format!(
            r#"INSERT INTO node_settings(node_id,key,value) VALUES ('worktree-start-fixture','sharing','{{"enabled":false}}'),('worktree-start-fixture','workspace_folder','{root_text}/workspace')"#
        ),
    );
    for query in &recorded.setup {
        sql(&mut db, &resolve(query).replace("$FOLDER_ID", &inode));
    }
    let prior: &[String] = match group {
        "parked" => &recorded.parked,
        "retry" => &recorded.retry,
        _ => &[],
    };
    for query in prior {
        sql(
            &mut db,
            &resolve(query).replace("$FOLDER_ID", "stale-inode"),
        );
    }
    if group == "retry" {
        let plan: String = resolve(&recorded.retry_plan)
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert!(!plan.is_empty());
        sql(&mut db, &format!("UPDATE session_start_requests SET fingerprint=CAST(fingerprint || X'{plan}' AS BLOB) WHERE session_id='{SELECTED}'"));
    }
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git is required for worktree start replay");
    let git_at = |directory: &Path, args: &[&str]| {
        let output = Command::new(&git)
            .env_clear()
            .envs(replay.env.iter().map(|(key, value)| (*key, value)))
            .env("AGENTPACK_HOME", &replay.home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(directory)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    symlink(git.canonicalize().unwrap(), bin.join("git")).unwrap();
    let events = root.join("replay.jsonl");
    fs::write(&events, recorded.events).unwrap();
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("PATH", &bin)
        .env("AGENTPACK_TEST_ACP", "2")
        .env("AGENTPACK_TEST_ACP_FIXTURE", &events)
        .env("TS_SOCKET", root.join("offline.sock"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let (gateway, address) = serve(command);
    let workers = StopWorkers(&replay.home);
    let wait = |db: &mut crate::libraries::Handle, id: &str| {
        let endpoint = replay
            .home
            .join("network/sessions")
            .join(id)
            .join("worker.json");
        let query = format!("SELECT json_group_array(json_array(directory,definition_root,worktree_of,project_key,folder_id,conversation_state)) FROM sessions WHERE id='{id}' AND coalesce(ended_at,0)=0");
        loop {
            let rows = db_value(db, &query);
            let row = &rows[0];
            if row[5] == "idle" && endpoint.exists() {
                return (row.clone(), fs::read(&endpoint).unwrap());
            }
            assert!(
                replay.started.elapsed() < Duration::from_millis(1850),
                "start did not settle: {rows}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let mut saved = None;
    for (index, step) in recorded.http.get_mut(group).unwrap().iter_mut().enumerate() {
        if group == "retry" && index == 2 {
            saved = Some(wait(&mut db, SELECTED));
        }
        step.input = resolve(&step.input);
        let reply = step.request(address);
        assert_eq!(
            reply.status,
            step.status,
            "{}: {}",
            step.path,
            String::from_utf8_lossy(&reply.body)
        );
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        let expected = resolve(&step.body.as_ref().unwrap()[0]);
        let body = String::from_utf8(reply.body).unwrap();
        if step.status == 200 {
            let row: Value = serde_json::from_str(&body).unwrap();
            let expected: Value = serde_json::from_str(&expected).unwrap();
            {
                for (field, value) in expected.as_object().unwrap() {
                    let got = row.get(field).cloned().unwrap_or(json!(""));
                    if field == "ended" {
                        assert_eq!(
                            row.get("ended_at")
                                .is_some_and(|stamp| stamp != "0001-01-01T00:00:00Z"),
                            *value
                        );
                    } else {
                        assert_eq!(got, *value, "{group} {field}");
                    }
                }
            }
        } else if let Ok(expected) = serde_json::from_str::<Value>(&expected) {
            assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), expected);
        } else {
            assert_eq!(body, expected);
        }
    }
    let (row, endpoint) = wait(&mut db, if group == "create" { CREATED } else { SELECTED });
    let folder = row[0].as_str().unwrap();
    assert_eq!(row[4], format!("{:x}", fs::metadata(folder).unwrap().ino()));
    match group {
        "select" | "create" => {
            let expected = if group == "select" {
                &recorded.proofs["select"]
            } else {
                &recorded.proofs["create"]["session"]
            };
            for (index, value) in expected.as_array().unwrap().iter().enumerate() {
                assert_eq!(row[index], resolve(value.as_str().unwrap()));
            }
            if group == "create" {
                for (path, want) in recorded.proofs["create"]["files"].as_object().unwrap() {
                    assert_eq!(fs::read_to_string(created.join(path)).unwrap(), *want);
                }
                assert!(!created.join("cache/outside-link").exists());
                assert_eq!(git_at(&repo, &["stash", "list"]), "");
                assert_eq!(
                    git_at(&created, &["branch", "--show-current"]),
                    recorded.proofs["create"]["branch"]
                );
            }
        }
        "retry" => assert_eq!(endpoint, saved.unwrap().1),
        "parked" => {
            assert_eq!(
                fs::read_to_string(selected.join("subfolder/parked.txt")).unwrap(),
                recorded.proofs["parked"]["readme"]
            );
            assert_eq!(
                git_at(&selected, &["rev-parse", "HEAD"]),
                recorded.proofs["parked"]["base"]
            );
            assert_eq!(
                git_at(
                    &repo,
                    &[
                        "for-each-ref",
                        "--format=%(refname)",
                        "refs/agentpack/park/selected"
                    ]
                ),
                ""
            );
        }
        _ => unreachable!(),
    }
    drop(workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worktree_start_select() {
    replay_worktree_start("select");
}
#[test]
fn recorded_worktree_start_create_with_carry() {
    replay_worktree_start("create");
}
#[test]
fn recorded_worktree_start_retry() {
    replay_worktree_start("retry");
}
#[test]
fn recorded_worktree_start_reopen_parked() {
    replay_worktree_start("parked");
}

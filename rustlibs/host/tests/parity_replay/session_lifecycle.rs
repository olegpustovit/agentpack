use crate::{
    db::{db_value, sql},
    fixture, fs,
    http::{announce, gateway_state, serve, HttpObservation},
    json, Command, Deserialize, Duration, Replay,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    path::Path,
};

#[derive(Deserialize)]
struct Lifecycle {
    sql: Vec<String>,
    snapshots: Vec<String>,
    events: String,
    http: BTreeMap<String, Vec<HttpObservation>>,
}

#[test]
fn warm_project_listing_reuses_git_reads() {
    const RECENTS: usize = 3;
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut db = gateway_state(&replay, &library, "project-node");
    sql(
        &mut db,
        r#"INSERT INTO node_settings(node_id,key,value) VALUES ('project-node','sharing','{"enabled":false}')"#,
    );
    let root = replay.root().canonicalize().unwrap();
    let bin = root.join("bin");
    let log = root.join("git.log");
    fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
printf '%s\n' "$3" >> "$GIT_READ_LOG"
[ -e .git ] || exit 128
case "$3 $4" in
  'rev-parse --path-format=absolute') printf '%s/.git\n' "$PWD" ;;
  'rev-parse --verify') printf 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n' ;;
  'symbolic-ref --quiet') printf 'trunk\n' ;;
  'remote get-url') printf 'https://github.com/example/%s.git\n' "${PWD##*/}" ;;
  'worktree list') printf 'worktree %s\0branch refs/heads/trunk\0\0' "$PWD" ;;
  'status --porcelain=v2') printf '# branch.oid aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\0# branch.head trunk\0? fixture\0' ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let user = root.join("user");
    for i in 0..=RECENTS {
        let dir = user.join(format!("projects/repo-{i}"));
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/config"), format!("[remote \"origin\"]\nurl = git@github.com:example/repo-{i}.git\n")).unwrap();
    }
    fs::create_dir(user.join("projects/notes")).unwrap();
    let used = root.join("used");
    fs::create_dir(&used).unwrap();
    let used_id = format!("{:x}", fs::metadata(&used).unwrap().ino());
    sql(&mut db, &format!("INSERT INTO sessions(id,node_id,directory,harness,transport,folder_id) VALUES('session-used','project-node','{}','codex','acp','{used_id}')", used.display()));
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("HOME", &user)
        .env("PATH", &bin)
        .env("GIT_READ_LOG", &log)
        .env("TS_SOCKET", root.join("offline.sock"));
    let (_gateway, address) = serve(command);
    for i in 0..RECENTS {
        let dir = user.join(format!("projects/repo-{i}"));
        let folder_id = format!("{:x}", fs::metadata(&dir).unwrap().ino());
        sql(&mut db, &format!("INSERT INTO sessions(id,node_id,directory,harness,transport,folder_id) VALUES('session-{i}','project-node','{}','codex','acp','{folder_id}')", dir.display()));
    }
    let get = |path: &str| {
        let start = std::time::Instant::now();
        let reply = HttpObservation {
            method: "GET".into(),
            path: path.into(),
            request: BTreeMap::from([("Cookie".into(), "agentpack_session=owner".into())]),
            ..Default::default()
        }
        .request_with_timeout(address, Duration::from_secs(3));
        eprintln!("{path}: {:?}", start.elapsed());
        assert_eq!(reply.status, 200);
        serde_json::from_slice::<Value>(&reply.body).unwrap()
    };
    let before = fs::read(&log).unwrap_or_default().len();
    let summaries = get("/api/projects?view=summary");
    assert_eq!(summaries.as_array().unwrap().len(), RECENTS);
    assert!(summaries[0].get("checkouts").is_none());
    let page = get(&format!("/api/folders?path={}&view=summary", user.join("projects").display()));
    assert_eq!(page["entries"].as_array().unwrap().len(), RECENTS + 2);
    assert!(page["row"].is_null());
    assert!(page["entries"].as_array().unwrap().iter().all(|entry| entry.get("git").is_none()));
    let found = get("/api/folders/found?view=summary");
    let names: Vec<_> = found.as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["notes", &*format!("repo-{RECENTS}"), "used"]);
    assert_eq!(found[1]["project_origin"], format!("github.com/example/repo-{RECENTS}"));
    assert_eq!(fs::read(&log).unwrap_or_default().len(), before);

    let projects = get("/api/projects");
    assert_eq!(projects.as_array().unwrap().len(), RECENTS);
    assert_eq!(projects[0]["checkouts"][0]["dirty"], 1);
    let found = get("/api/folders/found");
    // Plain folders too: one among the projects, and one a chat ran in, which the project list leaves out.
    let names: Vec<_> = found.as_array().unwrap().iter().map(|row| (row["name"].as_str().unwrap(), row["available"].as_bool().unwrap())).collect();
    assert_eq!(names, [("notes", true), (&*format!("repo-{RECENTS}"), true), ("used", true)]);
    let cold_reads = fs::read(&log).unwrap().len();
    assert_eq!(get("/api/projects"), projects);
    assert_eq!(get("/api/folders/found"), found);
    assert_eq!(fs::read(&log).unwrap().len(), cold_reads);
}

fn replay_lifecycle(group: &str) {
    let name = "TestRustSessionLifecycleGoParity";
    let mut replay = Replay::new();
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: Lifecycle =
        serde_json::from_slice(&fs::read(fixture(name).join("lifecycle.json")).unwrap()).unwrap();
    let root = replay.root().canonicalize().unwrap();
    let root_text = root.to_str().unwrap();
    replay.home = root.join("gateway");
    let replay_home = replay.home.to_str().unwrap();
    let user = root.join("user");
    let discovered = user.join("projects/a-discovered-project");
    let app = root.join("projects/app");
    let browse = root.join("browse");
    for path in [
        &app,
        &browse.join("repo"),
        &browse.join("pack"),
        &browse.join(".hidden"),
        &browse.join("plain"),
        &discovered,
        &root.join("projects/changed"),
        &root.join("new/go/taken"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(browse.join("pack/agentpack.toml"), b"").unwrap();
    fs::write(browse.join("file.txt"), b"").unwrap();
    fs::write(root.join("blocked-file"), b"").unwrap();
    symlink(browse.join("plain"), browse.join("link")).unwrap();
    let fixture_path = root.join("replay.jsonl");
    fs::write(&fixture_path, &recorded.events).unwrap();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let git = if matches!(group, "browse" | "discovery" | "worktree") {
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join("git"))
            .find(|path| path.is_file())
            .expect("git is required for folder discovery replay");
        symlink(git.canonicalize().unwrap(), bin.join("git")).unwrap();
        Some(git)
    } else {
        None
    };
    let run_git = |directory: &Path, args: &[&str]| {
        let output = Command::new(git.as_ref().unwrap())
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
    };
    if matches!(group, "discovery" | "worktree") {
        run_git(&discovered, &["init", "-q", "-b", "trunk"]);
    }
    if group == "browse" {
        run_git(&browse.join("repo"), &["init", "-q", "-b", "trunk"]);
    }
    let identity = |path| format!("{:x}", fs::metadata(path).unwrap().ino());
    let (app_id, browse_id, discovered_id) =
        (identity(&app), identity(&browse), identity(&discovered));
    let resolve = |text: &str| {
        text.replace("$HOME", replay_home)
            .replace("$ROOT", root_text)
            .replace(
                "$QUERYROOT",
                &url::form_urlencoded::byte_serialize(root_text.as_bytes()).collect::<String>(),
            )
            .replace("$FOLDER_ID", &app_id)
            .replace("$BROWSE_ID", &browse_id)
            .replace("$DISCOVERED_ID", &discovered_id)
    };
    let mut db = gateway_state(&replay, &library, "fixture-cancel-node");
    sql(
        &mut db,
        r#"INSERT INTO node_settings(node_id,key,value) VALUES ('fixture-cancel-node','sharing','{"enabled":false}')"#,
    );
    for seed in &recorded.sql {
        sql(&mut db, &resolve(seed));
    }
    if group == "snapshots" {
        for seed in &recorded.snapshots {
            sql(&mut db, seed);
        }
    }
    let mut command = replay.command();
    command
        .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .env("PATH", &bin)
        .env("TS_SOCKET", root.join("offline.sock"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if group == "snapshots" {
        command.env("AGENTPACK_TEST_ACP", "3");
    }
    let (gateway, address) = serve(command);
    // A served request means startup's cleanup of leftover starts is over, so it cannot end the
    // chat seeded below.
    let health = HttpObservation {
        method: "GET".into(),
        path: "/healthz".into(),
        ..Default::default()
    };
    assert_eq!(health.request(address).status, 200);
    let stop_workers = crate::worker::StopWorkers(&replay.home);
    if matches!(group, "browse" | "discovery" | "snapshots") {
        let step = &mut recorded.http.get_mut("navigation").unwrap()[7];
        step.input = resolve(&step.input);
        assert_eq!(step.method, "DELETE");
        assert_eq!(step.request(address).status, step.status);
    }
    let worker_id = match group {
        "stop" => "session-lifecycle-live",
        "close-live" => "session-lifecycle-close",
        "stop-all" => "session-lifecycle-agents",
        _ => "",
    };
    let endpoint = replay
        .home
        .join("network/sessions")
        .join(worker_id)
        .join("worker.json");
    let mut worker = if worker_id.is_empty() {
        None
    } else {
        let owner = json!({"kind":"browser","incarnation":"owner-fixture","user":"owner@example.com","account":true});
        sql(&mut db, &format!("INSERT INTO sessions(id,node_id,directory,harness,transport,started_by,state,conversation_state) VALUES ('{worker_id}','fixture-cancel-node','{root_text}','codex','acp','{owner}','{{}}','starting')"));
        let launch = json!({
            "transport":"acp","directory":root,"program":root.join("fixture"),
            "session":{"id":worker_id,"harness":"codex","transport":"acp","directory":root,"mode":"default","conversation_state":"starting",
                "started_by":owner}
        });
        let mut command = replay.command();
        command
            .arg("session-worker")
            .env("AGENTPACK_TEST_ACP", "2")
            .env("AGENTPACK_TEST_ACP_FIXTURE", &fixture_path);
        let (worker, announced) = announce(command, Some(launch.to_string().as_bytes()));
        assert_eq!(announced.trim(), worker_id);
        Some(worker)
    };
    let prior = (group == "stop").then(|| fs::read(&endpoint).unwrap());
    let mut closed_at = Value::Null;
    let (steps, start) = match group {
        "folders" => (&mut recorded.http.get_mut("folders").unwrap()[..7], 0),
        "browse" => (&mut recorded.http.get_mut("folders").unwrap()[7..12], 7),
        "discovery" => (&mut recorded.http.get_mut("folders").unwrap()[12..], 12),
        _ => (recorded.http.get_mut(group).unwrap().as_mut_slice(), 0),
    };
    for (index, step) in steps.iter_mut().enumerate() {
        match (group, index + start) {
            ("discovery", 13) => {
                let later = user.join("projects/a-later-project");
                fs::create_dir(&later).unwrap();
                fs::write(later.join("agentpack.toml"), b"").unwrap();
            }
            ("worktree", 10) => fs::create_dir_all(root.join("ws/projects/current")).unwrap(),
            ("worktree", 11) => run_git(
                &discovered,
                &[
                    "remote",
                    "add",
                    "origin",
                    "https://github.com/fixture/current.git",
                ],
            ),
            ("stop", 4) => {
                assert!(worker
                    .as_mut()
                    .unwrap()
                    .wait_for_exit(Duration::from_millis(300))
                    .success());
                assert!(!endpoint.exists());
                fs::write(&endpoint, prior.as_ref().unwrap()).unwrap();
                fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600)).unwrap();
            }
            _ => (),
        }
        step.path = resolve(&step.path);
        step.input = resolve(&step.input);
        let reply = step.request(address);
        assert_eq!(reply.status, step.status, "{} {}", step.method, step.path);
        assert_eq!(reply.header("Content-Type"), step.headers[0]);
        let want = resolve(&step.body.as_ref().unwrap()[0]);
        let body = String::from_utf8(reply.body).unwrap();
        if let Ok(expected) = serde_json::from_str::<Value>(&want) {
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                expected,
                "{} {}",
                step.method,
                step.path
            );
        } else {
            assert_eq!(body, want, "{} {}", step.method, step.path);
        }
        if group == "rename" && step.status == 200 && step.input.contains("closed") {
            let stamp = db_value(
                &mut db,
                "SELECT json_quote(closed_at) FROM sessions WHERE id='session-cancel-fixture'",
            );
            if step.input.contains("false") {
                assert_eq!(stamp, 0);
            } else if closed_at.is_null() {
                assert!(stamp.as_i64().unwrap() > 0);
                closed_at = stamp;
            } else {
                assert_eq!(stamp, closed_at);
            }
        }
    }
    if group == "stop" {
        fs::remove_file(endpoint).unwrap();
    } else if let Some(worker) = &mut worker {
        let remaining = Duration::from_millis(1900).saturating_sub(replay.started.elapsed());
        assert!(worker.wait_for_exit(remaining).success());
    }
    if group == "folders" {
        assert_eq!(
            fs::metadata(root.join("new/go/made <x>"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    if group == "worktree" {
        assert!(root.join("ws/worktrees").is_dir());
    }
    drop(stop_workers);
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_session_lifecycle_recent() {
    replay_lifecycle("navigation");
}
#[test]
fn recorded_session_lifecycle_folders() {
    replay_lifecycle("folders");
}
#[test]
fn recorded_session_lifecycle_browse() {
    replay_lifecycle("browse");
}

#[test]
fn recorded_session_lifecycle_discovery() {
    replay_lifecycle("discovery");
}
#[test]
fn recorded_session_lifecycle_snapshots() {
    replay_lifecycle("snapshots");
}
#[test]
fn recorded_session_lifecycle_worktree_settings() {
    replay_lifecycle("worktree");
}
#[test]
fn recorded_session_lifecycle_rename() {
    replay_lifecycle("rename");
}
#[test]
fn recorded_session_lifecycle_stop() {
    replay_lifecycle("stop");
}
#[test]
fn recorded_session_lifecycle_close_live() {
    replay_lifecycle("close-live");
}
#[test]
fn recorded_session_lifecycle_stop_all() {
    replay_lifecycle("stop-all");
}

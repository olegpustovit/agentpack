use super::{
    db::sql,
    fixture, fs,
    http::{gateway_state, serve, HttpObservation},
    Command, Deserialize, Duration, Path, Replay, Sha256,
};
use base64::prelude::*;
use serde_json::Value;
use sha2::Digest;
use std::{collections::BTreeMap, os::unix::fs::symlink, time::SystemTime};

#[derive(Deserialize)]
struct Cleanup {
    startup_files: BTreeMap<String, String>,
    manual_files: BTreeMap<String, String>,
    startup: Parked,
    manual: Parked,
    settings: HttpObservation,
    clean: HttpObservation,
    parked: usize,
    removed: usize,
    file_bytes: [u64; 2],
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Parked {
    tracked: String,
    untracked: String,
    dirty_branch: bool,
    removed: [bool; 2],
}

fn replay_cleanup(startup: bool, is_dirty: bool) {
    let name = "TestRustWorktreeCleanupGoParity";
    let mut replay = Replay::new();
    replay.home = replay.root().canonicalize().unwrap().join("rust");
    let Some((library, _)) = replay.pin("db") else {
        return;
    };
    let mut recorded: Cleanup =
        serde_json::from_slice(&fs::read(fixture(name).join("Go/cleanup.json")).unwrap()).unwrap();
    let workspace = replay.home.join("workspace");
    let mut db = gateway_state(&replay, &library, "cleanup-node");
    sql(
        &mut db,
        &format!(
            "INSERT INTO node_settings(node_id,key,value) VALUES ('cleanup-node','workspace_folder','{}')",
            workspace.to_str().unwrap().replace('\'', "''")
        ),
    );
    drop(db);
    let main = workspace.join("repo");
    fs::create_dir_all(&main).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .expect("git is required for worktree cleanup replay");
    let bin = replay.root().join("bin");
    fs::create_dir(&bin).unwrap();
    symlink(git.canonicalize().unwrap(), bin.join("git")).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(&git)
            .env_clear()
            .envs(replay.env.iter().map(|(key, value)| (*key, value)))
            .env("AGENTPACK_HOME", &replay.home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&main)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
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
    let digest = Sha256::digest(main.to_str().unwrap());
    let key: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let parent = workspace.join("worktrees").join(&key);
    let prefix = if startup { "startup" } else { "manual" };
    let (selected, other) = if is_dirty {
        ("dirty", "clean")
    } else {
        ("clean", "dirty")
    };
    let selected = format!("{prefix}-{selected}");
    let other = format!("{prefix}-{other}");
    let tree = parent.join(&selected);
    let skipped = parent.join(&other);
    let skipped_git = main.join(".git/worktrees").join(other);
    let files = if startup {
        &recorded.startup_files
    } else {
        &recorded.manual_files
    };
    for (name, data) in files {
        let name = name.replace("$PROJECT", &key);
        assert!(Path::new(&name)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = workspace.join(name);
        if path.starts_with(&skipped) || path.starts_with(&skipped_git) {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data = BASE64_STANDARD.decode(data).unwrap();
        let data = match String::from_utf8(data) {
            Ok(text) => text
                .replace("$WORKSPACE", workspace.to_str().unwrap())
                .replace("$PROJECT", &key)
                .into_bytes(),
            Err(binary) => binary.into_bytes(),
        };
        fs::write(path, data).unwrap();
    }
    if startup {
        let time =
            fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(8 * 86400));
        fs::File::open(&tree).unwrap().set_times(time).unwrap();
    }
    let mut command = replay.command();
    if startup {
        command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    } else {
        command.arg("serve-browser");
    }
    command
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap(),
        )
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let (gateway, address) = serve(command);
    let expected = if startup {
        while tree.exists() {
            assert!(
                replay.started.elapsed() < Duration::from_millis(1850),
                "startup clean-up did not remove the worktree"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        recorded.startup
    } else {
        recorded
            .settings
            .request
            .insert("Origin".into(), "$ORIGIN".into());
        recorded
            .settings
            .request
            .insert("Cookie".into(), "agentpack_session=owner".into());
        let settings = recorded.settings.request(address);
        assert_eq!(settings.status, recorded.settings.status);
        assert_eq!(
            settings.header("Content-Type"),
            recorded.settings.headers[0]
        );
        assert_eq!(
            [String::from_utf8(settings.body)
                .unwrap()
                .replace(replay.home.to_str().unwrap(), "$HOME")],
            recorded.settings.body.unwrap().as_slice()
        );
        let marker_bytes = fs::metadata(tree.join(".git")).unwrap().len();
        let timeout = Duration::from_millis(1850).saturating_sub(replay.started.elapsed());
        let client: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(timeout))
            .build()
            .into();
        let origin = format!("http://{address}");
        let mut response = client
            .post(format!("{origin}{}", recorded.clean.path))
            .header("Origin", &origin)
            .header("Cookie", "agentpack_session=owner")
            .send_empty()
            .unwrap();
        assert_eq!(response.status().as_u16(), recorded.clean.status);
        assert_eq!(
            response.headers()["Content-Type"],
            recorded.clean.headers[0]
        );
        let result: Value =
            serde_json::from_slice(&response.body_mut().read_to_vec().unwrap()).unwrap();
        assert_eq!(result["parked"], usize::from(is_dirty) * recorded.parked);
        assert_eq!(result["removed"], usize::from(!is_dirty) * recorded.removed);
        assert_eq!(
            result["freed"],
            recorded.file_bytes[usize::from(!is_dirty)] + marker_bytes
        );
        recorded.manual
    };
    assert_eq!(!tree.exists(), expected.removed[usize::from(!is_dirty)]);
    if is_dirty {
        let parked = format!("refs/agentpack/park/{selected}");
        let tracked = format!("{parked}:tracked");
        let untracked = format!("{parked}:untracked");
        assert_eq!(
            run(&["show", &tracked, &untracked]),
            expected.tracked + &expected.untracked
        );
        assert_eq!(
            main.join(".git/refs/heads/ap").join(selected).is_file(),
            expected.dirty_branch
        );
    }
    drop(gateway);
    replay.check_budget(name);
}

#[test]
fn recorded_worktree_cleanup_startup_clean() {
    replay_cleanup(true, false);
}

#[test]
fn recorded_worktree_cleanup_startup_dirty() {
    replay_cleanup(true, true);
}

#[test]
fn recorded_worktree_cleanup_manual_clean() {
    replay_cleanup(false, false);
}

#[test]
fn recorded_worktree_cleanup_manual_dirty() {
    replay_cleanup(false, true);
}

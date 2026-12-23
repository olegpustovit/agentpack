use super::super::{fs, recording, Deserialize, Replay};
use super::pin_home;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) struct TreeFile {
    path: PathBuf,
    mode: u32,
    body: String,
    #[serde(default)]
    link: String,
}

pub(super) fn unpack(root: &Path, files: &[TreeFile]) {
    for file in files {
        assert!(file
            .path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
        let path = root.join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if file.link.is_empty() {
            fs::write(&path, file.body.replace("$ROOT", root.to_str().unwrap())).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(file.mode)).unwrap();
        } else {
            std::os::unix::fs::symlink(&file.link, path).unwrap();
        }
    }
}

fn find(root: &Path, file: &str) -> Option<PathBuf> {
    fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| {
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                find(&entry.path(), file)
            } else if kind.is_file() && entry.file_name() == file {
                Some(entry.path())
            } else {
                None
            }
        })
}

#[test]
fn recorded_integration_mcp_staging() {
    let name = "TestRustMCPStagingGoParity";
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_claude") else {
        return;
    };
    unpack(&root, &recording(name, "files.json"));
    let fake = root.join("claude");
    fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let stage = root.join("AGENTPACK_STAGING_ROOT");
    let output = replay
        .command()
        .env("CLAUDE_CODE_PATH", fake)
        .env("AGENTPACK_STAGING_ROOT", &stage)
        .args(["claude", "--workspace"])
        .arg(root.join("workspace"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let catalogue = find(&stage, "mcp-code-servers.json").unwrap();
    let mut actual: Value = serde_json::from_slice(&fs::read(catalogue).unwrap()).unwrap();
    // Go compares the decoded CodeServer fields. Rust also retains the owning module.
    for (name, server) in actual["claude"].as_object_mut().unwrap() {
        let module = server.as_object_mut().unwrap().remove("module");
        let plugin = matches!(name.as_str(), "inline" | "local" | "plugin");
        assert_eq!(
            module.as_ref().and_then(Value::as_str),
            plugin.then_some("local/plugin")
        );
    }
    assert_eq!(
        actual["claude"],
        recording::<Value>(name, "catalogue.json")[0]
    );
    replay.check_budget(name);
}

const FROZEN_PLUGIN: &str = "TestRustFrozenPluginGoParity";

#[derive(Deserialize)]
struct PluginOverlay {
    digests: std::collections::BTreeMap<String, String>,
    warm: String,
    restore: String,
    content_hash: String,
}

#[derive(Deserialize)]
struct Refusal {
    status: i32,
    diagnostic: String,
}

fn frozen_inputs(replay: &mut Replay, name: &str) -> Option<PathBuf> {
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    pin_home(&replay.home, "pm")?;
    unpack(&root, &recording(name, "files.json"));
    Some(root)
}

fn frozen_command(replay: &Replay, root: &Path) -> std::process::Command {
    let mut command = replay.command();
    command
        .args(["pm", "frozen-sync"])
        .arg(root.join("project"))
        .arg(root.join("output/published"));
    command
}

fn tree_digest(replay: &Replay, path: &Path) -> String {
    let output = replay
        .command()
        .args(["pm", "digest"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn recorded_integration_frozen_plugin_overlay() {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay, FROZEN_PLUGIN) else {
        return;
    };
    let lock = root.join("project/pack.lock");
    let original = fs::read(&lock).unwrap();
    fs::create_dir(root.join("output")).unwrap();
    let output = frozen_command(&replay, &root).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["stagedSkills"], 8);
    assert_eq!(receipt["stagedPlugins"], 2);
    assert_eq!(receipt["localRestores"], 1);
    let published = root.join("output/published");
    let want = recording::<PluginOverlay>(FROZEN_PLUGIN, "details.json")
        .pop()
        .unwrap();
    for (directory, digest) in want.digests {
        assert_eq!(tree_digest(&replay, &published.join(directory)), digest);
    }
    for file in recording::<TreeFile>(FROZEN_PLUGIN, "overlay.json") {
        let path = published.join(&file.path);
        if file.link.is_empty() {
            assert_eq!(fs::read_to_string(&path).unwrap(), file.body);
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                file.mode,
                "{}",
                file.path.display()
            );
        } else {
            assert_eq!(fs::read_link(path).unwrap(), Path::new(&file.link));
        }
    }
    assert_eq!(
        tree_digest(&replay, &published),
        receipt["stageDigest"].as_str().unwrap()
    );
    assert_eq!(
        tree_digest(&replay, &replay.home.join("cache").join(want.warm)),
        want.content_hash
    );
    assert!(!replay.home.join("cache").join(&want.restore).exists());
    assert!(!root
        .join("sources")
        .join(want.restore)
        .join(".cursor-plugin")
        .exists());
    for absent in [
        ".claude-plugin",
        "skills/disabled",
        "commands/disabled",
        "agents/review-disabled.md",
    ] {
        assert!(!published.join(absent).exists());
    }
    assert_eq!(fs::read(lock).unwrap(), original);
    replay.check_budget(FROZEN_PLUGIN);
}

#[test]
fn recorded_integration_frozen_plugin_integrity() {
    plugin_refusals(["changed_local_plugin", "tampered_disabled_plugin"]);
}

#[test]
fn recorded_integration_frozen_plugin_declared_components() {
    replay_frozen_projection("declared_components");
}

#[test]
fn recorded_integration_frozen_plugin_rule_glob_array() {
    replay_frozen_projection("rule_glob_array");
}

#[test]
fn recorded_integration_frozen_plugin_linked_package_artifacts() {
    replay_frozen_projection("linked_package_artifacts");
}

#[test]
fn recorded_integration_frozen_plugin_rich_agent() {
    replay_frozen_projection("rich_agent");
}

#[test]
fn recorded_integration_frozen_plugin_rich_command() {
    replay_frozen_projection("rich_command");
}

fn replay_frozen_projection(case: &str) {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay, FROZEN_PLUGIN) else {
        return;
    };
    unpack(
        &root,
        &recording(FROZEN_PLUGIN, &format!("{case}/files.json")),
    );
    fs::create_dir(root.join("output")).unwrap();
    let output = frozen_command(&replay, &root).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let digests = recording::<std::collections::BTreeMap<String, String>>(
        FROZEN_PLUGIN,
        &format!("{case}/digests.json"),
    );
    let published = root.join("output/published");
    for (directory, want) in &digests[0] {
        assert_eq!(&tree_digest(&replay, &published.join(directory)), want);
    }
    if case == "declared_components" {
        assert!(!published.join("rules").exists());
    }
    replay.check_budget(FROZEN_PLUGIN);
}

#[test]
fn recorded_integration_frozen_plugin_conflicts() {
    plugin_refusals([
        "ownership_conflict",
        "command_subtree_ownership_conflict",
        "flattened_agent_ownership_conflict",
        "converted_rule_ownership_conflict",
    ]);
}

fn plugin_refusals<const N: usize>(cases: [&str; N]) {
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    if pin_home(&replay.home, "pm").is_none() {
        return;
    }
    let base = recording(FROZEN_PLUGIN, "files.json");
    fs::create_dir(root.join("output")).unwrap();
    for case in cases {
        unpack(&root, &base);
        unpack(
            &root,
            &recording(FROZEN_PLUGIN, &format!("{case}/files.json")),
        );
        let expected = recording::<Refusal>(FROZEN_PLUGIN, &format!("{case}/refusal.json"))
            .pop()
            .unwrap();
        let output = frozen_command(&replay, &root).output().unwrap();
        let status = output.status.code().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(status, expected.status, "{case}: {stderr}");
        assert!(stderr.contains(&expected.diagnostic), "{case}: {stderr}");
        assert_eq!(fs::read_dir(root.join("output")).unwrap().count(), 0);
    }
    replay.check_budget(FROZEN_PLUGIN);
}

#[test]
fn recorded_integration_frozen_plugin_competing_publishers() {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay, FROZEN_PLUGIN) else {
        return;
    };
    fs::create_dir(root.join("output")).unwrap();
    let first = frozen_command(&replay, &root)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let second = frozen_command(&replay, &root).output();
    let first = first.wait_with_output().unwrap();
    let second = second.unwrap();
    let mut outcomes = [first, second];
    outcomes.sort_by_key(|out| out.status.code());
    assert!(outcomes[0].status.success());
    assert_eq!(outcomes[1].status.code(), Some(1));
    assert_eq!(fs::read_dir(root.join("output")).unwrap().count(), 1);
    let receipt: Value = serde_json::from_slice(&outcomes[0].stdout).unwrap();
    assert_eq!(
        tree_digest(&replay, &root.join("output/published")),
        receipt["stageDigest"].as_str().unwrap()
    );
    replay.check_budget(FROZEN_PLUGIN);
}

#[derive(Deserialize)]
struct NativeFork {
    adapter: String,
    source: String,
    source_native: String,
    fork: String,
    native: String,
    calls: String,
}

#[test]
fn recorded_integration_native_fork() {
    use super::replication::WorkerCleanup;
    use super::{db_value, gateway_db, seed_mesh_owner, sql};
    use crate::http::announce;
    use serde_json::json;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::time::Duration;

    let name = "TestRustNativeForkGoParity";
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay, name) else {
        return;
    };
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_opencode") else {
        return;
    };
    let test = recording::<NativeFork>(name, "go/fork.json").pop().unwrap();
    let project = root.join("project");
    let fake = root.join("opencode");
    fs::write(&fake, &test.adapter).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    symlink("/usr/bin/sed", root.join("sed")).unwrap();

    // Replay the worker launch from the gateway's claimed child row. The Go/Rust
    // comparison also exercises the HTTP route that claims the child.
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let owner = json!({"kind":"browser","node":"rust-node","user":"owner@example.com","incarnation":"mesh-owner"});
    let folder = format!("{:x}", fs::metadata(&project).unwrap().ino());
    let directory = project.to_str().unwrap().replace('\'', "''");
    let source = test.source.replace('\'', "''");
    let native = test.source_native.replace('\'', "''");
    let id = test.fork.replace('\'', "''");
    sql(
        &mut db,
        &format!(
            "INSERT INTO sessions(id,node_id,directory,folder_id,harness,mode,transport,started_by,agent_session_id,conversation_state,ended_at,state)
             VALUES ('{source}','rust-node','{directory}','{folder}','opencode','default','acp','{owner}','{native}','idle',1,'{{}}'),
                    ('{id}','rust-node','{directory}','{folder}','opencode','default','acp','{owner}','','starting',0,'{{}}')",
        ),
    );
    let launch = json!({
        "transport":"acp","directory":project,"program":fake,"fork_session_id":test.source_native,
        "session":{"id":test.fork,"harness":"opencode","mode":"default","transport":"acp",
            "directory":project,"folder_id":folder,"started_by":owner,"conversation_state":"starting"}
    });
    let mut command = replay.command();
    command
        .arg("session-worker")
        .env("OPENCODE_PATH", &fake)
        .env("PATH", &root);
    let (mut worker, announced) = announce(command, Some(launch.to_string().as_bytes()));
    let record = replay
        .home
        .join("network/sessions")
        .join(&test.fork)
        .join("worker.json");
    let stop = WorkerCleanup(record.clone());
    assert_eq!(announced.trim(), test.fork);
    assert_eq!(
        db_value(
            &mut db,
            &format!("SELECT json_array(agent_session_id,conversation_state,ended_at) FROM sessions WHERE id='{id}'"),
        ),
        json!([test.native, "idle", 0])
    );
    assert_eq!(
        fs::read_to_string(project.join("fork-calls")).unwrap(),
        test.calls,
    );
    drop(stop);
    assert!(worker.wait_for_exit(Duration::from_secs(1)).success());
    assert!(!record.exists());
    replay.check_budget(name);
}

const SELECTED: &str = "TestRustWorkerSelectedEnvironmentGoParity";

#[derive(Deserialize)]
struct Selection {
    digest: String,
    items: Vec<String>,
}

#[derive(Deserialize)]
struct SelectedLaunch {
    #[serde(flatten)]
    selection: Selection,
    adapter: String,
    empty_lock: String,
    mcp_index: Value,
    mcp_logins: Value,
}

fn selected_environment(target: &str, change_pack: bool) {
    use super::super::{http::announce, Duration, Instant};
    use super::integration_service::Node;
    use super::{gateway_db, peer_http, sql};
    use serde_json::json;
    use std::{net::SocketAddr, os::unix::fs::symlink};

    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay, SELECTED) else {
        return;
    };
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, &format!("harness_{target}")) else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    sql(
        &mut db,
        r#"INSERT INTO local_node(id,node_id,account_email) VALUES (1,'fixture-cancel-node','owner@example.com')
        ON CONFLICT(id) DO UPDATE SET node_id=excluded.node_id,account_email=excluded.account_email;
        INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','owner-fixture');
        INSERT INTO node_settings(node_id,key,value) VALUES ('fixture-cancel-node','sharing','{"enabled":false}')"#,
    );
    drop(db);
    let fixture = recording::<SelectedLaunch>(SELECTED, "launch.json")
        .pop()
        .unwrap();
    unpack(&root, &recording(SELECTED, "adapters.json"));
    let program = root.join("node");
    fs::write(&program, &fixture.adapter).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    symlink("/usr/bin/sed", root.join("sed")).unwrap();
    let auth = replay.home.join("shared/grok");
    fs::create_dir_all(&auth).unwrap();
    fs::write(auth.join("auth.json"), "{}").unwrap();
    let stage = root.join("AGENTPACK_STAGING_ROOT");
    let command = || {
        let mut command = replay.command();
        command
            .env("AGENTPACK_STAGING_ROOT", &stage)
            .env("TS_SOCKET", root.join("no-tailscale"))
            .env("PATH", &root);
        for key in [
            "OPENCODE_PATH",
            "OMP_PATH",
            "CURSOR_AGENT_PATH",
            "GROK_PATH",
            "AGY_PATH",
            "CODEX_PATH",
            "CLAUDE_CODE_PATH",
        ] {
            command.env(key, &program);
        }
        command
    };
    let project = root.join("project");
    use sha2::{Digest, Sha256};
    let project_key: String = Sha256::digest(project.as_os_str().as_encoded_bytes())[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let state = replay.home.join("projects").join(project_key);
    fs::create_dir_all(&state).unwrap();
    fs::write(
        replay.home.join("mcp-credentials.json"),
        fixture.mcp_index.to_string(),
    )
    .unwrap();
    fs::write(
        state.join("mcp-plugin-logins.json"),
        fixture.mcp_logins.to_string(),
    )
    .unwrap();
    let launch = json!({
        "program": if change_pack { program.clone() } else { project.join("fixture") },
        "directory": project, "transport": "acp", "stage_in_worker": change_pack,
        "session": {"harness": target, "transport": "acp", "directory": project,
            "started_by": {"kind": "browser", "node": "fixture-cancel-node", "user":"owner@example.com", "incarnation":"owner-fixture"}}
    });
    let mut worker = command();
    worker.arg("session-worker");
    let (worker, id) = announce(worker, Some(launch.to_string().as_bytes()));
    let directory = replay.home.join("network/sessions").join(id.trim());
    let environment = directory.join("environment");
    let deadline = Instant::now() + Duration::from_millis(350);
    let actual: Value = loop {
        if let Ok(bytes) = fs::read(&environment) {
            if let Ok(parsed) = serde_json::from_slice(&bytes) {
                break parsed;
            }
        }
        assert!(
            Instant::now() < deadline,
            "worker environment was never saved"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let want = if change_pack {
        fixture.selection
    } else {
        recording::<Selection>(SELECTED, &format!("{target}/selected.json"))
            .pop()
            .unwrap()
    };
    assert_eq!(actual["digest"], want.digest);
    assert_eq!(actual["items"], json!(want.items));
    if change_pack {
        let captured: Value =
            serde_json::from_slice(&fs::read(project.join("captured-session.json")).unwrap())
                .unwrap();
        let plugins = captured["params"]["_meta"]["claudeCode"]["options"]["plugins"]
            .as_array()
            .unwrap();
        assert_eq!(
            plugins.len(),
            recording::<String>(SELECTED, "Go/plugins.json").len()
        );
        assert!(Path::new(plugins[0]["path"].as_str().unwrap()).starts_with(&stage));
        assert!(!actual["stamp"].as_str().unwrap().is_empty());
        fs::write(project.join("pack.lock"), fixture.empty_lock).unwrap();
    }
    let worker_path = directory.join("worker.json");
    let node: Node = serde_json::from_slice(&fs::read(&worker_path).unwrap()).unwrap();
    let address: SocketAddr = node.address;
    assert!(address.ip().is_loopback());
    let call = |method, path, input| {
        peer_http(
            method,
            path,
            json!({"Authorization":format!("Bearer {}",node.secret)}),
            input,
        )
        .request(address)
    };
    if change_pack {
        let reply = call(
            "POST",
            "/conversation/prompt",
            r#"{"text":"after pack change"}"#,
        );
        assert_eq!(
            reply.status,
            200,
            "{}",
            String::from_utf8_lossy(&reply.body)
        );
        let after: Value = serde_json::from_slice(&fs::read(&environment).unwrap()).unwrap();
        let want = recording::<Value>(SELECTED, "Go/reload.json")
            .pop()
            .unwrap();
        assert!(!after["stamp"].as_str().unwrap().is_empty());
        assert_ne!(after["stamp"], actual["stamp"]);
        assert_eq!(after["digest"], want["digest"]);
        assert!(after["items"].as_array().is_none_or(Vec::is_empty));
        let history = call("GET", "/conversation", "");
        assert!(String::from_utf8_lossy(&history.body).contains(want["notice"].as_str().unwrap()));

        // Files a temp cleaner took come back with the next prompt.
        let inventories = || {
            fn find(path: &Path, found: &mut Vec<PathBuf>) {
                for entry in fs::read_dir(path).into_iter().flatten().flatten() {
                    if entry.file_type().unwrap().is_dir() {
                        find(&entry.path(), found);
                    } else if entry.file_name() == ".staged.json" {
                        found.push(entry.path());
                    }
                }
            }
            let mut found = Vec::new();
            find(&stage, &mut found);
            found
        };
        let deadline = Instant::now() + Duration::from_millis(300);
        while !String::from_utf8_lossy(&call("GET", "/conversation", "").body).contains("turn_end") {
            assert!(Instant::now() < deadline, "the first turn never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!inventories().is_empty());
        for path in inventories() {
            fs::remove_file(path).unwrap();
        }
        let reply = call("POST", "/conversation/prompt", r#"{"text":"after cleanup"}"#);
        assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
        assert_eq!(inventories().len(), 1);
    }
    assert_eq!(call("POST", "/stop", "").status, 200);
    let deadline = Instant::now() + Duration::from_millis(300);
    while worker_path.exists() {
        assert!(Instant::now() < deadline, "worker record survived stop");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(worker);
    replay.check_budget(SELECTED);
}

#[test]
fn recorded_integration_worker_selected_environment_claude() {
    selected_environment("claude", true);
}
#[test]
fn recorded_integration_worker_selected_environment_codex() {
    selected_environment("codex", false);
}
#[test]
fn recorded_integration_worker_selected_environment_opencode() {
    selected_environment("opencode", false);
}
#[test]
fn recorded_integration_worker_selected_environment_cursor() {
    selected_environment("cursor", false);
}
#[test]
fn recorded_integration_worker_selected_environment_grok() {
    selected_environment("grok", false);
}
#[test]
fn recorded_integration_worker_selected_environment_omp() {
    selected_environment("omp", false);
}
#[test]
fn recorded_integration_worker_selected_environment_agy() {
    selected_environment("agy", false);
}

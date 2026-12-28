use super::pin::pin_home;
use crate::{fs, recording, Deserialize, Replay};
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

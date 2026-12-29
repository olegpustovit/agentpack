use super::pin::pin_home;
use super::Replay;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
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

fn input_tree(case: &str) -> Vec<TreeFile> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/inputs")
        .join(case)
        .join("files.json");
    let files: Vec<TreeFile> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(!files.is_empty(), "empty input tree at {}", path.display());
    files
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
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    let Some(_) = pin_home(&replay.home, "pm") else {
        return;
    };
    let Some(_) = pin_home(&replay.home, "harness_claude") else {
        return;
    };
    unpack(&root, &input_tree("mcp-staging"));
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
    let actual: Value = serde_json::from_slice(&fs::read(catalogue).unwrap()).unwrap();
    let claude = actual["claude"].as_object().unwrap();
    assert_eq!(claude.len(), 5);
    assert_eq!(
        claude["direct"],
        json!({"url":"http://127.0.0.1:8080/direct", "sse":true, "headers":{"x-test":"fixture"}})
    );
    assert_eq!(
        claude["override"],
        json!({"url":"http://127.0.0.1:8080/authored"})
    );
    assert_eq!(
        claude["local"],
        json!({"command":"fixture-program", "module":"local/plugin"})
    );
    for server in ["inline", "plugin"] {
        assert_eq!(
            claude[server],
            json!({"url":format!("http://127.0.0.1:8080/{server}"), "module":"local/plugin"}),
            "{server}"
        );
    }
    replay.check_budget("MCP staging");
}

fn frozen_inputs(replay: &mut Replay) -> Option<PathBuf> {
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    pin_home(&replay.home, "pm")?;
    unpack(&root, &input_tree("frozen-plugin"));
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

fn assert_tree_digests(replay: &Replay, published: &Path, digests: &[(&str, &str)]) {
    for (directory, digest) in digests {
        let path = published.join(directory);
        assert_eq!(
            tree_digest(replay, &path),
            format!("sha256-tree-v2:{digest}"),
            "{}",
            path.display()
        );
    }
}

#[test]
fn recorded_integration_frozen_plugin_overlay() {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay) else {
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
    assert_tree_digests(
        &replay,
        &published,
        &[
            (
                "agents",
                "14910a09115f0e31a23e1f4534235a634e18d2b989e4bd72fb7aa41ee78286ad",
            ),
            (
                "commands",
                "686c3e922775195d41eb2ad1da90e0a9e6b3886856c360bd78188a2cc97001ae",
            ),
            (
                "rules",
                "d06dc4e3bbc89ce932ccf5785ba2a430bcb50bfea21cd18cc30c6a7763b977ff",
            ),
            (
                "skills",
                "1a0d03fb210b52cd2ffdc1b45aedfb9c1b2684de1eb7f9f86d4838808cf86cb7",
            ),
            (
                "utils",
                "a0c05c97d7b0b24c8c8773a0ef90db72ad581c2e3c587a2ed2eecf4e1aff32aa",
            ),
        ],
    );
    let cache = replay.home.join("cache");
    let warm = "9971e58114b5499a8ed101468ef494542835220223d2208270ad131b429ce770";
    let restore = "ea1101b453a14756770e133bb3fe0d1f624a884c41aa2b01b008499e4371f324";
    let restore_source = root.join("sources").join(restore);
    for (plugin, source) in [("restore", &restore_source), ("warm", &cache.join(warm))] {
        let copied = [
            (format!("agents/{plugin}-a/README.md"), 0o644),
            (format!("agents/{plugin}-a/review-{plugin}.md"), 0o755),
            (format!("commands/{plugin}/README.md"), 0o755),
            (format!("commands/{plugin}/assets/template.txt"), 0o644),
            (format!("rules/{plugin}-a/{plugin}.mdc"), 0o755),
            (format!("rules/{plugin}-z/{plugin}.mdc"), 0o644),
            (format!("skills/{plugin}/refs/SKILL.md"), 0o644),
            (format!("utils/{plugin}"), 0o755),
        ];
        for (file, mode) in copied {
            let path = published.join(&file);
            assert_eq!(
                fs::read(&path).unwrap(),
                fs::read(source.join(&file)).unwrap(),
                "{file}"
            );
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                mode,
                "{file}"
            );
        }
        // The subtree digests pin the rendered bytes. Check full permissions as well.
        for file in [
            format!("agents/{plugin}-check.md"),
            format!("agents/{plugin}-z/review-{plugin}.md"),
            format!("agents/review-{plugin}.md"),
            format!("commands/{plugin}-check.md"),
            format!("commands/{plugin}/review.MDC"),
            format!("rules/{plugin}-check.md"),
            format!("skills/{plugin}/SKILL.md"),
            format!("skills/{plugin}-check/SKILL.md"),
            format!("skills/{plugin}-rule/SKILL.md"),
            format!("skills/{plugin}-rule-2/SKILL.md"),
        ] {
            assert_eq!(
                fs::metadata(published.join(&file))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o644,
                "{file}"
            );
        }
    }
    for (plugin, body) in [
        ("restore", "Body top level\n"),
        ("warm", "Body first nested\n"),
    ] {
        let agent =
            fs::read_to_string(published.join(format!("agents/review-{plugin}.md"))).unwrap();
        assert!(agent.ends_with(body), "{agent}");
    }
    assert_eq!(
        tree_digest(&replay, &published),
        receipt["stageDigest"].as_str().unwrap()
    );
    assert_tree_digests(
        &replay,
        &cache,
        &[(
            warm,
            "58cecd03cbcd648f2fe9a8fc87f6e6ec57445ba2c95923d8dcf4632b73314adf",
        )],
    );
    assert!(!cache.join(restore).exists());
    assert!(!restore_source.join(".cursor-plugin").exists());
    for absent in [
        ".claude-plugin",
        "skills/disabled",
        "commands/disabled",
        "agents/review-disabled.md",
    ] {
        assert!(!published.join(absent).exists());
    }
    assert_eq!(fs::read(lock).unwrap(), original);
    replay.check_budget("frozen plugin overlay");
}

#[test]
fn recorded_integration_frozen_plugin_integrity() {
    plugin_refusals(
        1,
        [
            (
                "changed_local_plugin",
                "sha256-tree-v2:fb19baf9d1438552598e84b60d334a9fdd07310f63d30f53ef18018136fa26c2",
            ),
            (
                "tampered_disabled_plugin",
                "sha256-tree-v2:822f7409dfec65b9a959c3aad61fe0c7f947c1d50bd0a8859c1b1be6fe8a4286",
            ),
        ],
    );
}

#[test]
fn recorded_integration_frozen_plugin_declared_components() {
    replay_frozen_projection(
        "declared_components",
        &[
            (
                "agents",
                "52dc43e1710786f506996b6dd330894c382c469182e7062dbb0219da22042b13",
            ),
            (
                "commands",
                "2df7d523c92285803a7e70e08863c048c1742de066c2bc83500bd317872f3b33",
            ),
            (
                "skills",
                "568b5f14d6e10205e0512142ba81df11518f74382300497a3841e577a6f0d4ed",
            ),
        ],
    );
}

#[test]
fn recorded_integration_frozen_plugin_rule_glob_array() {
    replay_frozen_projection(
        "rule_glob_array",
        &[
            (
                "rules",
                "bdd54244c42f79fe610990a085fd9d6b6ac48910bce65cb7c72d0e4d5d8aca2a",
            ),
            (
                "skills",
                "d40a796eeeaf9154e05fb74216bc1194db8cff7a8d5e9e09d41103b95974df35",
            ),
        ],
    );
}

#[test]
fn recorded_integration_frozen_plugin_linked_package_artifacts() {
    replay_frozen_projection(
        "linked_package_artifacts",
        &[(
            "skills",
            "28a2fd005f9cb28f2e9b18920ba98442c1ba68750db907d7c3128a10f7780402",
        )],
    );
}

#[test]
fn recorded_integration_frozen_plugin_rich_agent() {
    replay_frozen_projection(
        "rich_agent",
        &[(
            "agents",
            "6d1d2fd85f81252ee453b8091e7fad1b10d7e9d1ce9116b0398463a6c6c30486",
        )],
    );
}

#[test]
fn recorded_integration_frozen_plugin_rich_command() {
    replay_frozen_projection(
        "rich_command",
        &[(
            "commands",
            "dd6f612ee8d6ad4e0578decf91374864e55d5f765ab2c8d7b2d00145a0ac3511",
        )],
    );
}

fn replay_frozen_projection(case: &str, digests: &[(&str, &str)]) {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay) else {
        return;
    };
    unpack(&root, &input_tree(&format!("frozen-plugin/{case}")));
    fs::create_dir(root.join("output")).unwrap();
    let output = frozen_command(&replay, &root).output().unwrap();
    assert!(
        output.status.success(),
        "{case}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let published = root.join("output/published");
    assert_tree_digests(&replay, &published, digests);
    if case == "declared_components" {
        assert!(!published.join("rules").exists());
    }
    replay.check_budget(case);
}

#[test]
fn recorded_integration_frozen_plugin_conflicts() {
    let cases = [
        "ownership_conflict",
        "command_subtree_ownership_conflict",
        "flattened_agent_ownership_conflict",
        "converted_rule_ownership_conflict",
    ];
    plugin_refusals(2, cases.map(|case| (case, "multiple packages own output")));
}

fn plugin_refusals<const N: usize>(code: i32, cases: [(&str, &str); N]) {
    let mut replay = Replay::new();
    let root = replay.root().canonicalize().unwrap();
    replay.home = root.join("home");
    if pin_home(&replay.home, "pm").is_none() {
        return;
    }
    let base = input_tree("frozen-plugin");
    fs::create_dir(root.join("output")).unwrap();
    for (case, diagnostic) in cases {
        unpack(&root, &base);
        unpack(&root, &input_tree(&format!("frozen-plugin/{case}")));
        let output = frozen_command(&replay, &root).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{case}: {stderr}");
        assert!(stderr.contains(diagnostic), "{case}: {stderr}");
        assert_eq!(fs::read_dir(root.join("output")).unwrap().count(), 0);
    }
    replay.check_budget("frozen plugin refusals");
}

#[test]
fn recorded_integration_frozen_plugin_competing_publishers() {
    let mut replay = Replay::new();
    let Some(root) = frozen_inputs(&mut replay) else {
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
    replay.check_budget("competing frozen plugin publishers");
}

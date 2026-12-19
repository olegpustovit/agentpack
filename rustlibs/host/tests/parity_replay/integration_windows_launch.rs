use super::{Replay, pin_home, recording};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const NAME: &str = "TestRustLaunchGoParity";
const SKILL: &str =
    "---\nname: Fixture\ndescription: Tests Windows staging\n---\nTest the staged fixture.\n";

#[derive(Deserialize)]
struct Launch {
    args: Vec<String>,
    warm: bool,
    root: bool,
    skills: Vec<String>,
    exit: i32,
}

fn current(stage: &Path, project: &Path) -> PathBuf {
    let project_hash = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let hash: String = project_hash[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let modes = stage.join("projects").join(hash).join("modes");
    let pointer = fs::read_to_string(modes.join("default.current")).unwrap();
    modes.join(pointer.trim())
}

fn short_temp() -> tempfile::TempDir {
    // Codex needs room for its generation path and AF_UNIX socket under TEMP.
    tempfile::Builder::new()
        .prefix("w")
        .rand_bytes(4)
        .tempdir()
        .unwrap()
}

#[test]
fn recorded_integration_windows_launches() {
    let Some(shim) = std::env::var_os("AGENTPACK_RUST_WINDOWS_LAUNCH_SHIM") else {
        assert!(
            std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
            "missing Windows launcher fixture"
        );
        return;
    };
    let temp = short_temp();
    for (target, key) in [
        ("agy", "AGY_PATH"),
        ("claude", "CLAUDE_CODE_PATH"),
        ("codex", "CODEX_PATH"),
        ("cursor", "CURSOR_AGENT_PATH"),
        ("grok", "GROK_PATH"),
        ("omp", "OMP_PATH"),
        ("opencode", "OPENCODE_PATH"),
    ] {
        let want = recording::<Launch>(NAME, &format!("windows/{target}/launch.json"))
            .pop()
            .unwrap();
        let replay = Replay::new();
        if pin_home(&replay.home, "pm").is_none()
            || pin_home(&replay.home, &format!("harness_{target}")).is_none()
        {
            return;
        }
        if target == "cursor" && pin_home(&replay.home, "harness_claude").is_none() {
            return;
        }
        let home = replay.root().join("HOME");
        let skill = home.join(".claude/skills/résumé");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: native-resume\ndescription: Tests Windows Unicode paths\n---\nNative fixture.\n").unwrap();
        let native = home.join(".codex");
        fs::create_dir_all(&native).unwrap();
        fs::write(
            native.join("auth.json"),
            br#"{"OPENAI_API_KEY":"synthetic-windows-fixture"}"#,
        )
        .unwrap();
        let project = replay.root().join("fixture project");
        let skill = project.join(".agents/skills/fixture");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), SKILL).unwrap();
        fs::write(
            project.join("agentpack.toml"),
            "name = 'fixture'\nversion = '1.0.0'\n",
        )
        .unwrap();
        let project = crate::platform::staging::without_verbatim(project.canonicalize().unwrap());
        let stage = replay.root().join("AGENTPACK_STAGING_ROOT");
        let command = if target == "cursor" { "agent" } else { target };
        let child = || {
            let mut child = replay.command();
            child
                .current_dir(&project)
                .env("USERPROFILE", replay.root().join("home"))
                .env("CODEX_HOME", &native)
                .env("PI_CONFIG_DIR", ".omp")
                .env("TMP", temp.path())
                .env("TEMP", temp.path())
                .env(key, &shim)
                .arg("--workspace")
                .arg(&project)
                .arg("--no-progress")
                .arg(command);
            child
        };
        let launch = || {
            let out = child().args(&want.args).output().unwrap();
            assert!(
                out.status.success(),
                "{target}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let stdout = std::str::from_utf8(&out.stdout).unwrap();
            let argv: Vec<_> = stdout.strip_suffix('\0').unwrap().split('\0').collect();
            assert!(argv.len() > want.args.len(), "{target}: {argv:?}");
            assert!(
                argv[0].eq_ignore_ascii_case(project.to_str().unwrap()),
                "{target}: {argv:?}"
            );
            assert_eq!(argv[argv.len() - want.args.len()..], want.args, "{target}");
            current(&stage, &project)
        };
        let cold = launch();
        let warm = launch();
        assert_eq!(cold == warm, want.warm, "{target} warm generation");
        let record: Value =
            serde_json::from_slice(&fs::read(warm.join(".staged.json")).unwrap()).unwrap();
        assert_eq!(
            record.get(target).is_some(),
            want.root,
            "{target} stage root"
        );
        let skills: Vec<_> = record[target]
            .as_object()
            .unwrap()
            .keys()
            .filter(|path| path.ends_with("/fixture/SKILL.md"))
            .cloned()
            .collect();
        assert_eq!(skills, want.skills, "{target} staged fixture skill");
        let exit = child().arg("--fixture-exit-37").output().unwrap();
        assert_eq!(
            exit.status.code(),
            Some(want.exit),
            "{target}: {}",
            String::from_utf8_lossy(&exit.stderr)
        );
        replay.check_budget(NAME);
    }
}

#[derive(Deserialize)]
struct SyncReceipt {
    lock: String,
    skill: String,
    execute: bool,
    drift: bool,
}

#[test]
fn recorded_integration_windows_frozen_sync() {
    let mut replay = Replay::new();
    if replay.pin("pm").is_none() || replay.pin("db").is_none() {
        return;
    }
    for target in [
        "agy", "claude", "codex", "cursor", "grok", "omp", "opencode",
    ] {
        if replay.pin(&format!("harness_{target}")).is_none() {
            return;
        }
    }
    let temp = short_temp();
    let want = recording::<SyncReceipt>("TestRustFrozenSyncGoParity", "windows/sync.json")
        .pop()
        .unwrap();
    let source = replay.root().join("source");
    fs::create_dir_all(source.join("bin")).unwrap();
    let project = replay.root().join("project");
    fs::create_dir(&project).unwrap();
    let project = crate::platform::staging::without_verbatim(project.canonicalize().unwrap());
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::write(source.join("SKILL.md"), SKILL).unwrap();
    let executable = source.join("bin/fixture.cmd");
    fs::write(&executable, b"@echo fixture\n").unwrap();
    crate::platform::staging::set_executable(&executable, true).unwrap();
    let source = crate::platform::staging::without_verbatim(source.canonicalize().unwrap());
    let lock = want.lock.replace(
        "$SOURCE_URL",
        url::Url::from_file_path(source).unwrap().as_str(),
    );
    fs::write(project.join("pack.lock"), &lock).unwrap();
    let run = |args: &[&str]| {
        let output = replay
            .command()
            .current_dir(&project)
            .env("PI_CONFIG_DIR", ".omp")
            .env("TMP", temp.path())
            .env("TEMP", temp.path())
            .arg("--workspace")
            .arg(&project)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run(&["--quiet", "sync"]);
    run(&["sync", "--verify-only"]);
    let stage = replay.root().join("AGENTPACK_STAGING_ROOT");
    let generation = current(&stage, &project);
    let skill = generation.join("plugins/agentpack-bundle/skills/fixture");
    assert_eq!(
        fs::read_to_string(skill.join("SKILL.md")).unwrap(),
        want.skill
    );
    assert_eq!(
        crate::platform::staging::executable(&skill.join("bin/fixture.cmd")).unwrap(),
        want.execute
    );
    let path = project.join("pack.lock");
    assert_eq!(fs::read_to_string(&path).unwrap(), lock);
    fs::create_dir(project.join("source")).unwrap();
    fs::write(project.join("source/SKILL.md"), SKILL).unwrap();
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\n[dependencies]\nfixture = { path = 'source' }\n",
    )
    .unwrap();
    fs::remove_file(&path).unwrap();
    run(&["sync", "--verify-only"]);
    let rebuilt = fs::read_to_string(&path).unwrap();
    let rebuilt: serde_json::Value = toml_edit::de::from_str(&rebuilt).unwrap();
    assert_eq!(rebuilt["packages"][0]["module"], "fixture");
    assert!(rebuilt["packages"][0]["content_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256-tree-v2:"));
    assert_eq!(current(&stage, &project), generation);
    fs::write(skill.join("SKILL.md"), "modified fixture\n").unwrap();
    let output = replay
        .command()
        .current_dir(&project)
        .arg("--workspace")
        .arg(&project)
        .args(["sync", "--verify-only"])
        .output()
        .unwrap();
    let detected = !output.status.success()
        && String::from_utf8_lossy(&output.stderr)
            .contains("staged tree does not match the last sync");
    assert_eq!(
        detected,
        want.drift,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    replay.check_budget("TestRustFrozenSyncGoParity");
}

fn replay_windows_process(name: &str, path: &str, mode: &str, extra: &[&str], libraries: &[&str]) {
    let Some(shim) = std::env::var_os("AGENTPACK_RUST_WINDOWS_LAUNCH_SHIM") else {
        assert!(
            std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
            "missing Windows process fixture"
        );
        return;
    };
    let mut replay = Replay::new();
    for library in libraries {
        if replay.pin(library).is_none() {
            return;
        }
    }
    let project = replay.root().join("process fixture");
    fs::create_dir(&project).unwrap();
    fs::write(
        project.join("agentpack.toml"),
        "name = 'fixture'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let host = replay.command();
    let mut command = std::process::Command::new(&shim);
    command.env_clear().envs(
        host.get_envs()
            .filter_map(|(name, value)| value.map(|value| (name, value))),
    );
    let output = command
        .current_dir(&project)
        .env("OPENCODE_PATH", &shim)
        .arg(mode)
        .arg(host.get_program())
        .args(extra)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{path}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = recording::<Value>(name, path).pop().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        expected
    );
    replay.check_budget(path);
}

fn replay_windows_interrupt(event: &str, code: &str) {
    replay_windows_process(
        NAME,
        &format!("windows/{event}/process.json"),
        "--fixture-console",
        &[code],
        &["pm", "harness_opencode"],
    );
}

#[test]
fn recorded_integration_windows_ctrl_c() {
    replay_windows_interrupt("ctrl-c", "0");
}

#[test]
fn recorded_integration_windows_ctrl_break() {
    replay_windows_interrupt("ctrl-break", "1");
}

#[test]
fn recorded_integration_windows_acp_job_teardown() {
    replay_windows_process(
        "TestRustWindowsACPJobGoParity",
        "windows/process.json",
        "--fixture-worker",
        &[],
        &["db", "pm", "harness_opencode"],
    );
}

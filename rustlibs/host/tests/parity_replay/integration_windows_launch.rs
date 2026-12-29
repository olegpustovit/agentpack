use super::{Replay, pin::pin_home};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const LAUNCH_ARGS: [&str; 3] = ["fixture arg \", quoted", "", "résumé"];
const SKILL: &str =
    "---\nname: Fixture\ndescription: Tests Windows staging\n---\nTest the staged fixture.\n";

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
            let out = child().args(LAUNCH_ARGS).output().unwrap();
            assert!(
                out.status.success(),
                "{target}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let stdout = std::str::from_utf8(&out.stdout).unwrap();
            let argv: Vec<_> = stdout.strip_suffix('\0').unwrap().split('\0').collect();
            assert!(argv.len() > LAUNCH_ARGS.len(), "{target}: {argv:?}");
            assert!(
                argv[0].eq_ignore_ascii_case(project.to_str().unwrap()),
                "{target}: {argv:?}"
            );
            assert_eq!(
                argv[argv.len() - LAUNCH_ARGS.len()..],
                LAUNCH_ARGS,
                "{target}"
            );
            current(&stage, &project)
        };
        let cold = launch();
        let warm = launch();
        assert_eq!(cold, warm, "{target} warm generation");
        let record: Value =
            serde_json::from_slice(&fs::read(warm.join(".staged.json")).unwrap()).unwrap();
        let skills: Vec<_> = record
            .get(target)
            .unwrap_or_else(|| panic!("missing {target} stage root"))
            .as_object()
            .unwrap()
            .keys()
            .filter(|path| path.ends_with("/fixture/SKILL.md"))
            .map(String::as_str)
            .collect();
        if target == "claude" {
            assert_eq!(skills, ["skills/fixture/SKILL.md"]);
        } else {
            assert!(skills.is_empty(), "{target}: {skills:?}");
        }
        let exit = child().arg("--fixture-exit-37").output().unwrap();
        assert_eq!(
            exit.status.code(),
            Some(37),
            "{target}: {}",
            String::from_utf8_lossy(&exit.stderr)
        );
        replay.check_budget(target);
    }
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
    let url = url::Url::from_file_path(source).unwrap();
    let lock = format!(
        "lockfile_version = 3

[meta]
name = 'fixture'
version = '0.0.1'

[[packages]]
module = 'local/fixture'
kind = 'skill'
url = '{url}'
owner = 'path'
repo = 'fixture'
commit = '5d4cf8074c3afbdb8e2a70321fac1387e70e2170'
cache_key = '97132dd6e5046b8f910a3837fae92d52a02735bd75ef30e275d0d6de94cf54d0'
content_hash = 'sha256-tree-v2:0a2f072a290f4500e6f3c050ce8730b85ac927eb105f384c65c246e0870658dd'
"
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
        SKILL.replace("\n---\n", "\n---\n\n")
    );
    let staged_executable = skill.join("bin/fixture.cmd");
    assert!(crate::platform::staging::executable(&staged_executable).unwrap());
    assert_eq!(fs::read(staged_executable).unwrap(), b"@echo fixture\n");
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
    assert!(
        rebuilt["packages"][0]["content_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256-tree-v2:")
    );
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
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("staged tree does not match the last sync"),
        "{stderr}"
    );
    replay.check_budget("TestRustFrozenSyncGoParity");
}

fn replay_windows_interrupt(event: &str, control: u32, exit: u32) {
    let Some(shim) = std::env::var_os("AGENTPACK_RUST_WINDOWS_LAUNCH_SHIM") else {
        assert!(
            std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
            "missing Windows process fixture"
        );
        return;
    };
    let mut replay = Replay::new();
    for library in ["pm", "harness_opencode"] {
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
        .arg("--fixture-console")
        .arg(host.get_program())
        .arg(control.to_string())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{event}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({"control": control, "exit": exit})
    );
    replay.check_budget(event);
}

#[test]
fn recorded_integration_windows_ctrl_c() {
    replay_windows_interrupt("ctrl-c", 0, 40);
}

#[test]
fn recorded_integration_windows_ctrl_break() {
    replay_windows_interrupt("ctrl-break", 1, 41);
}

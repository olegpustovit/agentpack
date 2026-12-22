use super::{fs, json, recording, Observation, Path, Replay, Sha256};
use sha2::Digest;

fn replay(name: &str, library: &str, setup: impl Fn(&Path, &Path, &str)) {
    let mut replay = Replay::new();
    if replay.pin(library).is_none() {
        return;
    }
    let package = replay.root().join("package");
    fs::create_dir(&package).unwrap();
    for expected in recording::<Observation>(name, "commands.json") {
        setup(&replay.home, &package, &expected.state);
        let state = replay.home.join("state.db");
        let before = (state.is_dir(), fs::read(&state).ok());
        let mut command = replay.command();
        command.args(expected.args.iter().map(|arg| {
            if arg == "$PACKAGE" {
                package.as_os_str()
            } else {
                arg.as_ref()
            }
        }));
        let stderr = expected.check(name, command);
        assert_eq!(
            stderr.is_empty(),
            expected.exit_code == 0,
            "{name}: {stderr}"
        );
        assert_eq!((state.is_dir(), fs::read(&state).ok()), before, "{name}");
    }
    replay.check_budget(name);
}

#[test]
fn recorded_pm() {
    replay("TestRustPMGoParity", "pm", |_, package, state| {
        let body = if state == "changed" {
            "changed"
        } else {
            "alpha"
        };
        fs::write(package.join("a.txt"), body).unwrap();
    });
}

#[test]
fn recorded_pm_tree_and_pins() {
    let name = "TestRustPMGoParity";
    let mut replay = Replay::new();
    let Some((library, mut pin)) = replay.pin("pm") else {
        return;
    };
    fs::create_dir(&replay.home).unwrap();
    let package = replay.root().join("package");
    fs::create_dir_all(package.join("b/empty")).unwrap();
    fs::write(package.join("a.txt"), b"alpha\0").unwrap();
    fs::write(package.join("b/é.txt"), b"unicode").unwrap();
    fs::write(package.join("b/run"), b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        fs::set_permissions(package.join("b/run"), fs::Permissions::from_mode(0o700)).unwrap();
        symlink("../a.txt", package.join("b/link")).unwrap();
    }
    let file = if cfg!(windows) {
        "tree-windows.json"
    } else {
        "tree-unix.json"
    };
    let observations = recording::<Observation>(name, file);
    for obs in &observations {
        if obs.state == "changed" {
            fs::write(package.join("a.txt"), b"changed").unwrap();
        }
        let mut command = replay.command();
        command.args(obs.args.iter().map(|arg| {
            if arg == "$PACKAGE" {
                package.as_os_str()
            } else {
                arg.as_ref()
            }
        }));
        let stderr = obs.check(name, command);
        assert_eq!(stderr.is_empty(), obs.exit_code == 0, "{stderr}");
    }
    let bad_digest = replay
        .command()
        .args(["pm", "verify"])
        .arg(&package)
        .arg("bad")
        .output()
        .unwrap();
    assert!(!bad_digest.status.success());
    assert!(String::from_utf8_lossy(&bad_digest.stderr).contains("sha256-tree-v2"));
    let run_digest = || {
        replay
            .command()
            .args(["pm", "digest"])
            .arg(&package)
            .output()
            .unwrap()
    };
    let actual_digest = observations.last().unwrap().stderr_contains.last().unwrap();
    let check_digest = || {
        let out = run_digest();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), actual_digest);
    };
    let lock = replay.home.join("libs.lock");
    fs::write(&lock, r#"{"abi_major":0,"libraries":[],"pins":{}}"#).unwrap();
    check_digest();
    fs::write(&lock, r#"{"abi_major":"1","libraries":null}"#).unwrap();
    let fail = run_digest();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("manifest ABI"));

    let digest = Sha256::digest(fs::read(&library).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let pinned = replay
        .home
        .join("agentpack-libs/pm/1.2.3")
        .join(digest)
        .join(library.file_name().unwrap());
    fs::create_dir_all(pinned.parent().unwrap()).unwrap();
    fs::copy(&library, &pinned).unwrap();
    pin["pins"] = json!({});
    fs::write(&lock, pin.to_string()).unwrap();
    // The pinned file is a link to the built library.
    fs::remove_file(&library).unwrap();
    fs::write(&library, b"changed library").unwrap();
    check_digest();
    fs::write(&pinned, b"changed pinned library").unwrap();
    let fail = run_digest();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("SHA-256"));
    replay.check_budget(name);
}

#[cfg(unix)]
#[test]
fn recorded_stage_inventory() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::{Duration, UNIX_EPOCH};

    #[derive(serde::Deserialize)]
    struct File {
        text: String,
        mode: u32,
    }
    #[derive(serde::Deserialize)]
    struct Stage {
        bundle: std::path::PathBuf,
        inventory: String,
        drift: String,
        files: std::collections::BTreeMap<std::path::PathBuf, File>,
    }
    let name = "TestRustStageInventoryGoParity";
    let replay = Replay::new();
    let stage: Stage =
        serde_json::from_slice(&fs::read(super::fixture(name).join("stage.json")).unwrap())
            .unwrap();
    let relative = |path: &Path| {
        assert!(path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))));
    };
    relative(&stage.bundle);
    let generation = replay.root().join("generation");
    let bundle = generation.join(stage.bundle);
    for (name, entry) in stage.files {
        relative(&name);
        let destination = bundle.join(name);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::write(&destination, entry.text).unwrap();
        fs::set_permissions(destination, fs::Permissions::from_mode(entry.mode)).unwrap();
    }
    let record = generation.join(".staged.json");
    let mtime = regex::Regex::new(r#""mtime":-?[0-9]+"#).unwrap();
    let snapshot = || fs::read_to_string(&record).unwrap();
    let run = |operation: &str| {
        let out = replay
            .command()
            .args(["pm", "stage-inventory", operation])
            .arg(&generation)
            .output()
            .unwrap();
        assert!(out.stdout.is_empty());
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    fs::write(&record, &stage.inventory).unwrap();
    assert_eq!(run("verify"), (0, String::new()));
    let (code, error) = run("write");
    assert_eq!(code, 1);
    assert!(error.contains("File exists"));
    assert_eq!(snapshot(), stage.inventory);
    fs::remove_file(&record).unwrap();
    assert_eq!(run("write"), (0, String::new()));
    let expected = snapshot();
    assert_eq!(
        mtime.replace_all(&expected, r#""mtime":0"#),
        stage.inventory
    );

    let skill = bundle.join("skills/fixture/SKILL.md");
    let script = bundle.join("skills/fixture/run<&>.sh");
    let times = fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000));
    let set_time = || fs::File::open(&skill).unwrap().set_times(times).unwrap();
    set_time();
    fs::write(bundle.join("unrecorded-history.json"), "irrelevant").unwrap();
    assert_eq!(run("verify"), (0, String::new()));
    let mut edit = fs::read(&skill).unwrap();
    let offset = edit.len() - 2;
    edit[offset] = b'Z';
    fs::write(&skill, edit).unwrap();
    set_time();
    fs::remove_file(script).unwrap();
    symlink("outside-the-bundle", skill.with_file_name("added.link")).unwrap();
    assert_eq!(
        run("verify"),
        (
            1,
            stage
                .drift
                .replace("$GENERATION", generation.to_str().unwrap())
        )
    );
    assert_eq!(snapshot(), expected);

    fs::remove_file(&record).unwrap();
    assert_eq!(run("write"), (0, String::new()));
    assert_eq!(run("verify"), (0, String::new()));
    fs::set_permissions(&skill, fs::Permissions::from_mode(0o755)).unwrap();
    let (code, error) = run("verify");
    assert_eq!(code, 1);
    assert!(error.contains(&format!("modified  {}", skill.display())));
    fs::write(&record, json!({"claude":{"skills/link":{"kind":"f","digest":"0".repeat(64),"size":0,"mtime":0,"project":true}}}).to_string()).unwrap();
    let (code, error) = run("verify");
    assert_eq!(code, 2);
    assert!(error.contains("project hard links"));
    fs::remove_file(&record).unwrap();
    fs::hard_link(&skill, skill.with_file_name("hardlink")).unwrap();
    let (code, error) = run("write");
    assert_eq!(code, 2);
    assert!(error.contains("hard link"));
    assert!(!record.exists());
    replay.check_budget(name);
}

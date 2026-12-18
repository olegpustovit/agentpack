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
    fs::write(&library, b"changed library").unwrap();
    check_digest();
    fs::write(&pinned, b"changed pinned library").unwrap();
    let fail = run_digest();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("SHA-256"));
    replay.check_budget(name);
}

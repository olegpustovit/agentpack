use super::Replay;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

fn sha256_hex(bytes: impl AsRef<[u8]>) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn check_package(replay: &Replay, package: &Path, digest: &str, changed: &str) {
    let run = |operation: &str, expected: Option<&str>| {
        let state = replay.home.join("state.db");
        let before = (state.is_dir(), fs::read(&state).ok());
        let output = replay
            .command()
            .args(["pm", operation])
            .arg(package)
            .args(expected)
            .output()
            .unwrap();
        assert_eq!((state.is_dir(), fs::read(&state).ok()), before);
        output
    };
    for (operation, expected) in [("digest", None), ("verify", Some(digest))] {
        let output = run(operation, expected);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "pm {operation}: {stderr}");
        assert!(stderr.is_empty(), "pm {operation}: {stderr}");
        assert_eq!(output.stdout, format!("{digest}\n").as_bytes());
    }

    fs::write(package.join("a.txt"), b"changed").unwrap();
    let output = run("verify", Some(digest));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(output.stdout.is_empty());
    assert!(stderr.contains(digest), "{stderr}");
    assert!(stderr.contains(changed), "{stderr}");
}

#[test]
fn recorded_pm() {
    let mut replay = Replay::new();
    if replay.pin("pm").is_none() {
        return;
    }
    let package = replay.root().join("package");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("a.txt"), b"alpha").unwrap();
    check_package(
        &replay,
        &package,
        "sha256-tree-v2:24a2de910c7739b7710600ba1e3e98bb6bf07240a0f2d92ab6a0c10178308419",
        "sha256-tree-v2:66c2bde26aa3814df448eb3106a19aaa260d145060a99d85c2db2fef059f4ab1",
    );
    replay.check_budget("pm digest and verify");
}

#[test]
fn recorded_pm_tree_and_pins() {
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
    let (digest, changed) = if cfg!(windows) {
        (
            "sha256-tree-v2:db2c03311e913fc521b3e8a172124bd96e0fb6533a4c9fa8cc4d68c2acbd8847",
            "sha256-tree-v2:724e2841df7aa6b573d5cc3bbd042d3e8c1e4c0f9cd7116ad97c561f747b8016",
        )
    } else {
        (
            "sha256-tree-v2:d6e83aff772ea1c486e1a8b13cfbac69a00ad500ea9ee6b2ecaa2e657446689d",
            "sha256-tree-v2:9d023efe3f7d8192ede6917f8fbd48bd7a6b3807f7d4ffbd53cb611afa357adb",
        )
    };
    check_package(&replay, &package, digest, changed);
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
    let check_digest = || {
        let out = run_digest();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, format!("{changed}\n").as_bytes());
    };
    let lock = replay.home.join("libs.lock");
    fs::write(&lock, r#"{"abi_major":0,"libraries":[],"pins":{}}"#).unwrap();
    check_digest();
    fs::write(&lock, r#"{"abi_major":"1","libraries":null}"#).unwrap();
    let fail = run_digest();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("manifest ABI"));

    let digest = sha256_hex(fs::read(&library).unwrap());
    let pinned = replay
        .home
        .join("agentpack-libs/pm/1.2.3")
        .join(digest)
        .join(library.file_name().unwrap());
    fs::create_dir_all(pinned.parent().unwrap()).unwrap();
    fs::copy(&library, &pinned).unwrap();
    pin["pins"] = json!({});
    fs::write(&lock, pin.to_string()).unwrap();
    // The adjacent library may be a hard link to the build artifact.
    fs::remove_file(&library).unwrap();
    fs::write(&library, b"changed library").unwrap();
    check_digest();
    fs::write(&pinned, b"changed pinned library").unwrap();
    let fail = run_digest();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("SHA-256"));
    replay.check_budget("pm tree and library pins");
}

#[cfg(unix)]
#[test]
fn recorded_stage_inventory() {
    use std::collections::BTreeMap;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::time::{Duration, UNIX_EPOCH};

    #[derive(serde::Serialize)]
    struct Entry {
        kind: &'static str,
        digest: String,
        size: usize,
        mtime: u64,
    }

    let replay = Replay::new();
    let generation = replay.root().join("generation");
    let bundle = generation.join("plugins/agentpack-bundle");
    let manifest = ".claude-plugin/plugin.json";
    let skill = "skills/fixture/SKILL.md";
    let script = "skills/fixture/run<&>.sh";
    let files = [
        (
            manifest,
            r#"{"name":"agentpack-bundle","version":"1.0.0","description":"Merged pack.lock plugins/skills; optional user settings.json and .claude.json"}"#,
            0o644,
            "f",
        ),
        (
            skill,
            "---\nname: Fixture\ndescription: Tests the record\n---\n\nBody\n",
            0o644,
            "f",
        ),
        (script, "#!/bin/sh\nexit 0\n", 0o755, "x"),
    ];
    let mut entries = BTreeMap::new();
    for (name, body, mode, kind) in files {
        let path = bundle.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        entries.insert(
            name,
            Entry {
                kind,
                digest: sha256_hex(body),
                size: body.len(),
                mtime: 0,
            },
        );
    }
    let seed = serde_json::to_string(&BTreeMap::from([("claude", entries)]))
        .unwrap()
        .replace(script, r"skills/fixture/run\u003c\u0026\u003e.sh");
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
    fs::write(&record, &seed).unwrap();
    assert_eq!(run("verify"), (0, String::new()));
    let (code, error) = run("write");
    assert_eq!(code, 1);
    assert!(error.contains("File exists"));
    assert_eq!(snapshot(), seed);
    fs::remove_file(&record).unwrap();
    assert_eq!(run("write"), (0, String::new()));
    let expected = snapshot();
    assert_eq!(mtime.replace_all(&expected, r#""mtime":0"#), seed);
    assert_eq!(
        fs::metadata(&record).unwrap().permissions().mode() & 0o777,
        0o644
    );

    let skill = bundle.join(skill);
    let script = bundle.join(script);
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
    fs::remove_file(&script).unwrap();
    let added = skill.with_file_name("added.link");
    symlink("outside-the-bundle", &added).unwrap();
    assert_eq!(
        run("verify"),
        (
            1,
            format!(
                "staged tree does not match the last sync\n  added     {}\n  missing   {}\n  modified  {}\n  fix       agentpack sync   (rebuilds staging from the verified cache and reports what it replaced)\n",
                added.display(), script.display(), skill.display()
            )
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
    replay.check_budget("stage inventory");
}

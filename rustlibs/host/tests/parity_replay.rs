use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/parity")
        .join(name)
}

#[derive(Deserialize)]
struct Observation {
    args: Vec<String>,
    exit_code: i32,
    stdout: String,
    #[serde(default)]
    stderr_contains: Vec<String>,
    #[serde(default)]
    state: String,
}

fn replay(name: &str, library: &str, setup: impl Fn(&Path, &Path, &str)) {
    let variable = format!("AGENTPACK_RUST_{}", library.to_ascii_uppercase());
    let Some(source) = std::env::var_os(&variable) else {
        assert!(
            std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
            "{variable} must point to a native library"
        );
        eprintln!("set {variable} to enable {name} replay");
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let binary = root.join(format!("ap{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_ap-host"), &binary).unwrap();
    let home = root.join("state é");
    let package = root.join("package");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&package).unwrap();
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin/arm64",
        ("macos", "x86_64") => "darwin/amd64",
        ("linux", "x86_64") => "linux/amd64",
        ("linux", "aarch64") => "linux/arm64",
        ("windows", "x86_64") => "windows/amd64",
        target => panic!("unsupported release target {target:?}"),
    };
    let directory = root.join("agentpack-libs").join(library).join("1.2.3");
    fs::create_dir_all(&directory).unwrap();
    let contents = fs::read(source).unwrap();
    fs::write(
        directory.join(format!("libap_{library}{}", std::env::consts::DLL_SUFFIX)),
        &contents,
    )
    .unwrap();
    let digest: String = Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let manifest = json!({
        "abi_major": 1,
        "libraries": [{
            "name": library,
            "version": "1.2.3",
            "sha256": {target: digest},
        }],
    });
    fs::write(root.join("release-manifest.json"), manifest.to_string()).unwrap();
    let mut env = Vec::new();
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "GROK_HOME",
        "OPENCODE_DATA_DIR",
        "TMPDIR",
        "TMP",
        "TEMP",
    ] {
        let path = root.join(key);
        fs::create_dir(&path).unwrap();
        env.push((key, path));
    }
    let observations: Vec<Observation> =
        serde_json::from_slice(&fs::read(fixture(name).join("commands.json")).unwrap()).unwrap();
    assert!(!observations.is_empty(), "empty recording for {name}");
    for expected in observations {
        setup(&home, &package, &expected.state);
        let state = home.join("state.db");
        let before = (state.is_dir(), fs::read(&state).ok());
        let mut command = Command::new(&binary);
        command
            .env_clear()
            .envs(env.iter().map(|(key, path)| (*key, path)))
            .env("AGENTPACK_HOME", &home)
            .current_dir(root)
            .args(expected.args.iter().map(|arg| {
                if arg == "$PACKAGE" {
                    package.as_os_str()
                } else {
                    arg.as_ref()
                }
            }));
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        let actual = command.output().unwrap();
        let label = format!("{name} {:?} {}", expected.args, expected.state);
        let stderr = String::from_utf8_lossy(&actual.stderr);
        assert_eq!(
            actual.status.code(),
            Some(expected.exit_code),
            "{label}: {stderr}"
        );
        assert_eq!(actual.stdout, expected.stdout.as_bytes(), "{label}");
        if expected.exit_code == 0 {
            assert!(stderr.is_empty(), "{label}: {stderr}");
        } else {
            assert!(!stderr.is_empty(), "{label} must report failure");
        }
        for fragment in expected.stderr_contains {
            assert!(stderr.contains(&fragment), "{label}: {stderr}");
        }
        assert_eq!((state.is_dir(), fs::read(&state).ok()), before, "{label}");
    }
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
fn recorded_state_selfcheck() {
    replay("TestRustStateSelfcheckGoParity", "db", |home, _, _| {
        fs::write(home.join("state.db"), "keep existing state").unwrap();
    });
}

#[test]
fn recorded_state_cutover_status() {
    let name = "TestRustStateCutoverStatusGoParity";
    replay(name, "db", |home, _, state| {
        let db = home.join("state.db");
        match state {
            "empty" => assert!(!db.exists()),
            "malformed" => fs::write(db, "not a database").unwrap(),
            "directory" => {
                fs::remove_file(&db).unwrap();
                fs::create_dir(db).unwrap();
            }
            "current" | "view" | "legacy" => {
                fs::copy(fixture(name).join(format!("{state}.sqlite")), db).unwrap();
            }
            _ => panic!("unknown recorded state {state}"),
        }
    });
}

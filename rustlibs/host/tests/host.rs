#![cfg(any(unix, windows))]

use std::process::Command;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("agentpack-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(root: &Path) -> PathBuf {
    let source = root.join("fixture.rs");
    let library = root.join(format!("fixture{}", std::env::consts::DLL_SUFFIX));
    fs::write(
        &source,
        r#"
#[repr(C)]
pub struct Abi { size: u32, major: u16, minor: u16, capabilities: u64 }
#[no_mangle]
pub extern "C" fn ap_pm_abi(info: &mut Abi) -> i32 {
    *info = Abi { size: 16, major: 1, minor: 0, capabilities: 0 };
    0
}
#[no_mangle] pub extern "C" fn ap_pm_open() {}
#[no_mangle] pub extern "C" fn ap_pm_call() {}
#[no_mangle] pub extern "C" fn ap_pm_free() {}
#[no_mangle] pub extern "C" fn ap_pm_close() {}
#[no_mangle]
pub extern "C" fn ap_db_abi(info: &mut Abi) -> i32 {
    ap_pm_abi(info);
    info.major = 2;
    0
}
#[no_mangle]
pub extern "C" fn libap_harness_agy_abi(info: &mut Abi) -> i32 { ap_pm_abi(info) }
#[no_mangle] pub extern "C" fn libap_harness_agy_open() {}
#[no_mangle] pub extern "C" fn libap_harness_agy_call() {}
#[no_mangle] pub extern "C" fn libap_harness_agy_free() {}
#[no_mangle] pub extern "C" fn libap_harness_agy_close() {}
#[no_mangle]
pub extern "C" fn ap_harness_codex_abi(info: &mut Abi) -> i32 { ap_pm_abi(info) }
"#,
    )
    .unwrap();
    let status = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition=2021", "--crate-type=cdylib", "-o"])
        .arg(&library)
        .arg(source)
        .status()
        .unwrap();
    assert!(status.success());
    library
}

fn pin(source: &Path, root: &Path, name: &str, upgraded: bool) -> (Value, PathBuf) {
    let digest: String = Sha256::digest(fs::read(source).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let version = "1.2.3";
    let mut directory = root.join("agentpack-libs").join(name).join(version);
    if upgraded {
        directory.push(&digest);
    }
    fs::create_dir_all(&directory).unwrap();
    let filename = if cfg!(windows) {
        format!("ap_{name}.dll")
    } else {
        format!("libap_{name}{}", std::env::consts::DLL_SUFFIX)
    };
    let destination = directory.join(filename);
    fs::copy(source, &destination).unwrap();
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    };
    let target = format!("{os}/{arch}");
    (
        json!({"name":name,"version":version,"sha256":{target:digest}}),
        destination,
    )
}

fn assert_failure(output: std::process::Output, message: &str) {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains(message),
        "{error}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn verified_product_and_local_layouts() {
    let root = Scratch::new();
    let source = fixture(&root.0);
    let bin = root.0.join("bin");
    fs::create_dir(&bin).unwrap();
    let host = bin.join(format!("agentpack{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_agentpack"), &host).unwrap();
    let verify = || {
        Command::new(&host)
            .arg("verify-installed")
            .output()
            .unwrap()
    };
    assert_failure(verify(), "missing release-manifest.json");

    let (pm, installed_pm) = pin(&source, &root.0, "pm", false);
    let (agy, _) = pin(&source, &root.0, "harness_agy", false);
    let manifest = root.0.join("release-manifest.json");
    let install = |libraries: Vec<Value>| {
        fs::write(
            &manifest,
            json!({"abi_major":1,"libraries":libraries}).to_string(),
        )
        .unwrap()
    };
    install(vec![pm.clone(), agy]);
    let output = verify();
    assert!(output.status.success(), "{:?}", output);
    assert_eq!(String::from_utf8_lossy(&output.stdout).lines().count(), 2);
    let adjacent = bin.join("release-manifest.json");
    fs::write(&adjacent, "{}").unwrap();
    assert_failure(verify(), "manifest ABI");
    fs::remove_file(adjacent).unwrap();

    fs::write(installed_pm, "changed").unwrap();
    assert_failure(verify(), "SHA-256");
    install(vec![pm.clone(), pm.clone()]);
    assert_failure(verify(), "duplicate library pin");
    let (db, _) = pin(&source, &root.0, "db", false);
    install(vec![db]);
    assert_failure(verify(), "incompatible ABI");
    let (codex, _) = pin(&source, &root.0, "harness_codex", false);
    install(vec![codex]);
    assert_failure(verify(), "missing ap_harness_codex_open");
    let mut escape = pm.clone();
    escape["version"] = "../bin".into();
    install(vec![escape]);
    assert_failure(verify(), "invalid library version");

    let (pm, _) = pin(&source, &root.0, "pm", true);
    let (agy, _) = pin(&source, &root.0, "harness_agy", true);
    let lock = root.0.join("libs.lock");
    let installed = json!({
        "abi_major": 1, "libraries": [pm],
        "pins": {
            "harness_agy": {"abi_major": 1, "libraries": [agy.clone()]}
        }
    });
    fs::write(&lock, installed.to_string()).unwrap();
    agentpack::libraries::verify_upgrade(&root.0).unwrap();
    fs::write(&lock, json!({"abi_major":0,"libraries":null,"pins":{"harness_agy":{"abi_major":1,"libraries":[agy]}}}).to_string()).unwrap();
    agentpack::libraries::verify_upgrade(&root.0).unwrap();
}

#[test]
fn standalone_command_catalog() {
    use std::collections::{BTreeMap, BTreeSet};

    let mut catalog: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for command in include_str!("commands.txt").lines() {
        let (parent, name) = command.rsplit_once(' ').unwrap();
        catalog.entry(parent).or_default().insert(name);
    }
    let scratch = tempfile::tempdir().unwrap();
    for (parent, expected) in catalog {
        let output = Command::new(env!("CARGO_BIN_EXE_agentpack"))
            .env("AGENTPACK_HOME", scratch.path())
            .current_dir(scratch.path())
            .arg("__completeNoDesc")
            .args(parent.split_whitespace().skip(1))
            .arg("")
            .output()
            .unwrap();
        assert!(output.status.success(), "{parent}: {output:?}");
        let stdout = std::str::from_utf8(&output.stdout).unwrap();
        let names = stdout
            .strip_suffix(
                ":4
",
            )
            .unwrap();
        assert_eq!(names.lines().collect::<BTreeSet<_>>(), expected, "{parent}");
    }
}

#[test]
fn standalone_help_version_and_alias() {
    let scratch = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_agentpack"))
            .env("AGENTPACK_HOME", scratch.path())
            .current_dir(scratch.path())
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["--help"]);
    assert!(help.status.success());
    assert_eq!(run(&[]).stdout, help.stdout);
    assert!(std::str::from_utf8(&help.stdout)
        .unwrap()
        .contains("agentpack [command]"));

    let agent = run(&["agent", "--help"]);
    assert!(agent.status.success());
    assert_eq!(run(&["cursor-agent", "--help"]).stdout, agent.stdout);
    assert!(std::str::from_utf8(&agent.stdout)
        .unwrap()
        .contains("agentpack agent"));

    let version = run(&["--version"]);
    assert!(version.status.success() && version.stdout.starts_with(b"agentpack "));
    assert_eq!(run(&["-V"]).stdout, version.stdout);

    for (args, diagnostic) in [
        (&["--bogus"][..], "unknown flag: --bogus"),
        (&["--project-root"][..], "needs an argument"),
        (&["--quiet=maybe"][..], "invalid argument"),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let stderr = std::str::from_utf8(&output.stderr)
            .unwrap()
            .to_ascii_lowercase();
        assert!(stderr.contains(diagnostic), "{args:?}: {stderr}");
    }
}

#[test]
fn standalone_shell_completions_invoke_agentpack() {
    let scratch = tempfile::tempdir().unwrap();
    for (shell, registration) in [
        ("bash", "-F __start_ap agentpack"),
        ("fish", "for program in agentpack"),
        ("powershell", "Register-ArgumentCompleter -CommandName 'agentpack'"),
        ("zsh", "#compdef agentpack"),
    ] {
        for (flags, entrypoint) in [
            (&[][..], " __complete "),
            (&["--no-descriptions"][..], " __completeNoDesc "),
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_agentpack"))
                .env("AGENTPACK_HOME", scratch.path())
                .current_dir(scratch.path())
                .args(["completion", shell])
                .args(flags)
                .output()
                .unwrap();
            assert!(output.status.success(), "{shell}: {output:?}");
            let script = std::str::from_utf8(&output.stdout).unwrap();
            assert!(script.contains(registration), "{shell}");
            assert!(script.contains(entrypoint), "{shell}");
        }
    }
}

#[test]
fn directory_probe_reports_all_standalone_libraries() {
    use std::collections::BTreeSet;

    let scratch = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_agentpack"))
        .env("AGENTPACK_HOME", scratch.path())
        .arg(scratch.path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let names = stdout
        .lines()
        .map(|line| line.split_once(" abi_major=- error=").unwrap().0)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        names,
        BTreeSet::from([
            "libap_pm",
            "libap_db",
            "libap_harness_agy",
            "libap_harness_claude",
            "libap_harness_codex",
            "libap_harness_cursor",
            "libap_harness_grok",
            "libap_harness_omp",
            "libap_harness_opencode",
        ])
    );
    assert_eq!(stdout.lines().count(), names.len());
}

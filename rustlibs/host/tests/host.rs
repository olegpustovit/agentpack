#![cfg(any(unix, windows))]

use std::path::Path;
use std::process::Command;

#[test]
fn reports_every_missing_library() {
    // The probe takes a directory; the crate's own holds no libraries.
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_ap-host"))
        .arg(directory)
        .output()
        .unwrap();
    assert!(!output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    let names = [
        "libap_pm",
        "libap_db",
        "libap_secrets",
        "libap_harness_agy",
        "libap_codemode",
    ];
    assert_eq!(stdout.lines().count(), names.len());
    for (line, name) in stdout.lines().zip(names) {
        assert!(
            line.starts_with(&format!("{name} abi_major=- error=")),
            "{line}"
        );
    }
}

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ap-host-{}-{nonce}", std::process::id()));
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
pub extern "C" fn ap_secrets_abi(info: &mut Abi) -> i32 { ap_pm_abi(info) }
#[no_mangle]
pub extern "C" fn libap_codemode_abi(info: &mut Abi) -> i32 {
    ap_pm_abi(info);
    info.capabilities = 1;
    0
}
#[no_mangle] pub extern "C" fn libap_codemode_guest_open() {}
#[no_mangle] pub extern "C" fn libap_codemode_guest_call() {}
#[no_mangle] pub extern "C" fn libap_codemode_guest_memory() {}
#[no_mangle] pub extern "C" fn libap_codemode_guest_cancel() {}
#[no_mangle] pub extern "C" fn libap_codemode_guest_close() {}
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
    let host = bin.join(format!("ap-host{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_ap-host"), &host).unwrap();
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
    let (secrets, _) = pin(&source, &root.0, "secrets", false);
    install(vec![secrets]);
    assert_failure(verify(), "missing ap_secrets_open");
    let mut escape = pm.clone();
    escape["version"] = "../bin".into();
    install(vec![escape]);
    assert_failure(verify(), "invalid library version");

    let (pm, _) = pin(&source, &root.0, "pm", true);
    let (agy, _) = pin(&source, &root.0, "harness_agy", true);
    let (codemode, _) = pin(&source, &root.0, "codemode", true);
    let lock = root.0.join("libs.lock");
    let installed = json!({
        "abi_major": 1, "libraries": [pm],
        "pins": {
            "harness_agy": {"abi_major": 1, "libraries": [agy.clone()]},
            "codemode": {"abi_major": 1, "libraries": [codemode]}
        }
    });
    fs::write(&lock, installed.to_string()).unwrap();
    let upgraded = || {
        Command::new(&host)
            .arg("verify-upgrade")
            .arg(&root.0)
            .output()
            .unwrap()
    };
    assert!(upgraded().status.success());
    fs::write(&lock, json!({"abi_major":0,"libraries":null,"pins":{"harness_agy":{"abi_major":1,"libraries":[agy]}}}).to_string()).unwrap();
    assert!(upgraded().status.success());
}

#[cfg(unix)]
#[test]
fn claude_acp_dispatches_pinned_library_and_verified_adapter() {
    use std::io::Write;
    use std::process::Stdio;

    let Some(library) = std::env::var_os("AGENTPACK_RUST_CLAUDE") else {
        return;
    };
    let scratch = Scratch::new();
    let home = &scratch.0;
    let (entry, _) = pin(Path::new(&library), home, "harness_claude", true);
    let active = |entry| json!({"pins":{"harness_claude":{"abi_major":1,"libraries":[entry]}}});
    fs::write(home.join("libs.lock"), active(entry).to_string()).unwrap();

    let name = "@agentclientprotocol/claude-agent-acp";
    let version = "0.100.0";
    let package = format!("node_modules/{name}");
    let integrity = "sha512-fixture";
    let sha256 = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    let key = sha256(format!("{package}\0{version}\0{integrity}\n").as_bytes());
    let tree_digest = format!("sha256-npm-tree-v1:{key}");
    let slot = home.join("adapters/_agentclientprotocol_claude-agent-acp@0.100.0");
    let tree = slot.join(&key);
    let script_path = format!("{package}/index.cjs");
    let script = br#"
const readline = require('node:readline');
for (const event of ['SIGINT', 'SIGTERM']) process.on(event, () => process.exit(1));
if (process.env.AP_CLAUDE_FIXTURE_EARLY_EXIT) process.exit(0);
readline.createInterface({input: process.stdin}).on('line', line => {
    console.log(JSON.stringify({executable: process.env.CLAUDE_CODE_EXECUTABLE,
        workflows: process.env.CLAUDE_CODE_DISABLE_WORKFLOWS, frame: JSON.parse(line)}));
});
"#;
    fs::create_dir_all(tree.join(&package)).unwrap();
    fs::write(tree.join(&script_path), script).unwrap();
    let files_digest = sha256(format!("{script_path}\0false\0{}\n", sha256(script)).as_bytes());
    fs::write(
        tree.join(".agentpack-tree-complete"),
        format!("{tree_digest}\nfiles-sha256:{files_digest}\n"),
    )
    .unwrap();
    fs::write(slot.join(format!("{key}.lock")), "").unwrap();
    fs::write(slot.join("adapter.json"), json!({
        "server": format!("{name}@{version}"), "package": name, "version": version,
        "registry": "https://registry.npmjs.org", "bin": "index.cjs", "tree_digest": tree_digest,
        "tree": [{ "Path": package, "Version": version, "Integrity": integrity }],
    }).to_string()).unwrap();

    let plugins = home.join("staged plugins");
    let bundle = plugins.join("agentpack-bundle");
    let extra = plugins.join("other plugin");
    for plugin in [&bundle, &extra] {
        fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        fs::write(plugin.join(".claude-plugin/plugin.json"), "{}").unwrap();
    }
    let settings = bundle.join("agentpack-settings.json");
    fs::write(&settings, "{}").unwrap();
    fs::write(
        bundle.join("mcp-code-servers.json"),
        r#"{"claude":{"test.server":{"command":"fixture"}}}"#,
    )
    .unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_ap-host"))
        .canonicalize()
        .unwrap();
    let command = || {
        let mut cmd = Command::new(&binary);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("AGENTPACK_HOME", home)
            .env("HOME", home)
            .current_dir(home)
            .arg("claude-acp")
            .arg(&binary)
            .arg(&plugins);
        cmd
    };
    let resume = json!({"jsonrpc":"2.0","id":1,"method":"session/resume","params":{"sessionId":"fixture",
        "_meta":{"claudeCode":{"options":{"plugins":[{"type":"local","path":extra,"keep":true}], "disallowedTools":["Existing"]}}}}});
    let steering = json!({"jsonrpc":"2.0","id":2,"method":"_session/steering","params":{"sessionId":"fixture"}});
    let launch = |with_code_mode| {
        let mut command = command();
        if with_code_mode {
            command.args(["--code-mode", "--replace-subagents"]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{resume}\n{steering}").unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    };
    for with_code_mode in [false, true] {
        let output = launch(with_code_mode);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let rows: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["executable"], json!(binary));
        assert_eq!(
            rows[0]["workflows"],
            if with_code_mode {
                json!("1")
            } else {
                Value::Null
            }
        );
        assert_eq!(rows[1]["frame"], steering);
        let frame = &rows[0]["frame"];
        assert_eq!(frame["params"]["sessionId"], "fixture");
        assert_eq!(frame["id"], 1);
        let options = &frame["params"]["_meta"]["claudeCode"]["options"];
        assert_eq!(options["settings"], json!(settings));
        assert_eq!(
            options["plugins"],
            json!([
                {"type":"local","path":extra,"keep":true}, {"type":"local","path":bundle},
            ])
        );
        assert_eq!(
            options["disallowedTools"],
            if with_code_mode {
                json!([
                    "Existing",
                    "Agent",
                    "Task",
                    "Bash",
                    "PowerShell",
                    "Monitor",
                    "Read",
                    "Write",
                    "Edit",
                    "MultiEdit",
                    "NotebookEdit",
                    "Glob",
                    "Grep",
                    "mcp__plugin_agentpack-bundle_test_server",
                ])
            } else {
                json!(["Existing"])
            }
        );
    }

    let mut exited = command()
        .env("AP_CLAUDE_FIXTURE_EARLY_EXIT", "1")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    // Keep parent input open to prove the relay can finish when the adapter exits first.
    let stdin = exited.stdin.take().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(status) = exited.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if std::time::Instant::now() >= deadline {
            let _ = exited.kill();
            let _ = exited.wait();
            panic!("the dispatcher remained alive after its adapter exited");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    drop(stdin);

    fs::write(tree.join(&script_path), "throw 'changed adapter file'").unwrap();
    assert_failure(command().output().unwrap(), "cached adapter files differ");
    if let Some(legacy) = std::env::var_os("AGENTPACK_RUST_CLAUDE_LEGACY") {
        let (entry, _) = pin(Path::new(&legacy), home, "harness_claude", true);
        fs::write(home.join("libs.lock"), active(entry).to_string()).unwrap();
        assert_failure(
            command().output().unwrap(),
            "requires a verified ABI 1.3 library",
        );
    }
}

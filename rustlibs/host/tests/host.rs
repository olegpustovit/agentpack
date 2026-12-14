#![cfg(any(unix, windows))]

use std::path::Path;
use std::process::Command;

#[test]
fn reports_every_missing_library() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let output = Command::new(env!("CARGO_BIN_EXE_ap-host"))
        .arg(file)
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
    let target = format!("{}/{arch}", std::env::consts::OS);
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
    let lock = root.0.join("libs.lock");
    fs::write(&lock, json!({"abi_major":1,"libraries":[pm],"pins":{"harness_agy":{"abi_major":1,"libraries":[agy.clone()]}}}).to_string()).unwrap();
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

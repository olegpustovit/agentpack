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

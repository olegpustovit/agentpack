use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(super) fn target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin/arm64",
        ("macos", "x86_64") => "darwin/amd64",
        ("linux", "x86_64") => "linux/amd64",
        ("linux", "aarch64") => "linux/arm64",
        ("windows", "x86_64") => "windows/amd64",
        target => panic!("unsupported target {target:?}"),
    }
}

// Pin only the libraries the case needs, leaving the Cargo-built executable in place.
pub(super) fn pin_home(home: &Path, library: &str) -> Option<PathBuf> {
    let environment_name = library.strip_prefix("harness_").unwrap_or(library);
    let variable = format!("AGENTPACK_RUST_{}", environment_name.to_ascii_uppercase());
    let Some(source) = std::env::var_os(&variable) else {
        assert!(
            std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
            "{variable} must point to a native library"
        );
        return None;
    };
    Some(pin_home_file(home, library, Path::new(&source)))
}

pub(super) fn pin_home_file(home: &Path, library: &str, source: &Path) -> PathBuf {
    let target = target();
    let source = fs::canonicalize(source).unwrap();
    let contents = fs::read(&source).unwrap();
    let digest: String = Sha256::digest(&contents)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let directory = home
        .join("agentpack-libs")
        .join(library)
        .join("1.2.3")
        .join(&digest);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&directory).unwrap();
    let path = directory.join(format!("libap_{library}{}", std::env::consts::DLL_SUFFIX));
    if fs::hard_link(&source, &path).is_err() && !path.exists() {
        fs::write(&path, contents).unwrap();
    }
    let lock = home.join("libs.lock");
    let mut pins: Value = match fs::read(&lock) {
        Ok(data) => serde_json::from_slice(&data).unwrap(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(err) => panic!("{}: {err}", lock.display()),
    };
    let manifest = json!({"abi_major":1,"libraries":[{"name":library,"version":"1.2.3","sha256":{target:digest}}]});
    if library == "pm" {
        pins["abi_major"] = manifest["abi_major"].clone();
        pins["libraries"] = manifest["libraries"].clone();
    } else {
        pins["pins"][library] = manifest;
    }
    fs::write(lock, pins.to_string()).unwrap();
    path
}

#[cfg(unix)]
pub(super) fn all_harnesses(home: &Path) -> Option<()> {
    for name in [
        "claude", "codex", "cursor", "opencode", "omp", "grok", "agy",
    ] {
        pin_home(home, &format!("harness_{name}"))?;
    }
    Some(())
}

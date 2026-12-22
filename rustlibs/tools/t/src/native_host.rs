use super::{cargo_command, run_child, REPLAY_LIBRARIES};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn environment(
    root: &Path,
    deadline: Instant,
) -> Result<Vec<(OsString, OsString)>, String> {
    const HOST: &str = "AP_NATIVE_TEST_HOST";
    if let Some(binary) = env::var_os(HOST) {
        let binary = std::path::absolute(binary).map_err(|error| error.to_string())?;
        return Ok(vec![(HOST.into(), binary.into())]);
    }
    if env::var_os("AP_T_ALLOW_SKIP").is_some() {
        eprintln!(
            "Skipping live app_core contracts because AP_T_ALLOW_SKIP is set and {HOST} is unset"
        );
        return Ok(Vec::new());
    }
    build(&root.join("native-host"), deadline)
        .map(|binary| vec![(HOST.into(), binary.into())])
        .map_err(|error| format!("preparing the native contract host: {error}"))
}

fn build(root: &Path, deadline: Instant) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let target = match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => "linux/amd64",
        ("linux", "aarch64") => "linux/arm64",
        ("macos", "x86_64") => "darwin/amd64",
        ("macos", "aarch64") => "darwin/arm64",
        ("windows", "x86_64") => "windows/amd64",
        platform => return Err(format!("unsupported fixture platform {platform:?}").into()),
    };
    // The top-level Code Mode crate is the synthetic library used by the app contracts.
    let libraries = REPLAY_LIBRARIES
        .iter()
        .map(|(_, package)| *package)
        .chain(["ap_codemode"]);
    let mut command = cargo_command();
    command.args([
        "build",
        "--locked",
        "--message-format=json-render-diagnostics",
        "-p",
        "ap-host",
    ]);
    for package in libraries.clone() {
        command.args(["-p", package]);
    }
    let (status, output) = run_child(&mut command, deadline, true, false)?;
    if !status.success() {
        return Err(format!("cargo build failed ({status})").into());
    }
    let artifacts: Vec<Value> = output
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let artifact = |name| {
        artifacts
            .iter()
            .find(|row| row["reason"] == "compiler-artifact" && row["target"]["name"] == name)
    };
    fs::create_dir(root)?;
    let binary = root.join(format!("ap-host{}", env::consts::EXE_SUFFIX));
    let source = artifact("ap-host")
        .and_then(|row| row["executable"].as_str())
        .ok_or("cargo built no ap-host executable")?;
    fs::copy(source, &binary)?;
    let mut pins = Vec::new();
    let version = "0.0.0";
    for package in libraries {
        let name = package.trim_start_matches("ap_");
        let suffix = env::consts::DLL_SUFFIX;
        let source = artifact(package)
            .and_then(|row| row["filenames"].as_array())
            .and_then(|files| {
                files
                    .iter()
                    .filter_map(Value::as_str)
                    .find(|path| path.ends_with(suffix))
            })
            .ok_or_else(|| format!("cargo built no {package} dynamic library"))?;
        let directory = root.join("agentpack-libs").join(name).join(version);
        fs::create_dir_all(&directory)?;
        let bytes = fs::read(source)?;
        let digest: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        fs::write(directory.join(format!("lib{package}{suffix}")), bytes)?;
        pins.push(json!({"name": name, "version": version, "sha256": {target: digest}}));
    }
    fs::write(
        root.join("release-manifest.json"),
        json!({"abi_major": ap_abi::ABI_MAJOR, "libraries": pins}).to_string(),
    )?;
    Ok(binary)
}

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;

#[cfg(unix)]
#[path = "parity_replay/fake_server.rs"]
mod fake_server;
#[cfg(unix)]
#[path = "parity_replay/git.rs"]
mod git;
#[cfg(unix)]
#[path = "parity_replay/integration_cli.rs"]
mod integration_cli;
#[cfg(unix)]
#[path = "parity_replay/integration_frozen_sync.rs"]
mod integration_frozen_sync;
#[cfg(unix)]
#[path = "parity_replay/integration_hook_exec.rs"]
mod integration_hook_exec;
#[cfg(unix)]
#[path = "parity_replay/integration_launch.rs"]
mod integration_launch;
#[cfg(unix)]
#[path = "parity_replay/integration_library_upgrade.rs"]
mod integration_library_upgrade;
#[cfg(unix)]
#[path = "parity_replay/integration_mcp_exec.rs"]
mod integration_mcp_exec;
#[cfg(unix)]
#[path = "parity_replay/integration_staging.rs"]
mod integration_staging;
#[cfg(windows)]
#[path = "parity_replay/integration_windows_launch.rs"]
mod integration_windows_launch;
#[path = "parity_replay/pin.rs"]
mod pin;
#[path = "parity_replay/pm.rs"]
mod pm;
#[cfg(unix)]
#[path = "parity_replay/tls.rs"]
mod tls;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[allow(dead_code, unused_imports)]
#[path = "../src/windows.rs"]
mod platform;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/parity")
        .join(name)
}

fn recording<T: DeserializeOwned>(name: &str, file: &str) -> Vec<T> {
    let path = fixture(name).join(file);
    let items: Vec<T> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(!items.is_empty(), "empty recording at {}", path.display());
    items
}

struct Replay {
    scratch: tempfile::TempDir,
    home: PathBuf,
    binary: PathBuf,
    env: Vec<(&'static str, PathBuf)>,
    started: Instant,
}

impl Replay {
    fn new() -> Self {
        let started = Instant::now();
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("state é");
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
            "OPENCODE_CONFIG_DIR",
            "OPENCODE_DATA_DIR",
            "AGENTPACK_STAGING_ROOT",
            "TMPDIR",
            "TMP",
            "TEMP",
        ] {
            let path = scratch.path().join(key);
            fs::create_dir(&path).unwrap();
            env.push((key, path));
        }
        // A shared Cargo target can relink the default host while replays are running.
        let binary = std::env::var_os("AP_NATIVE_TEST_HOST")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_agentpack")));
        Self {
            scratch,
            home,
            binary,
            env,
            started,
        }
    }

    fn root(&self) -> &Path {
        self.scratch.path()
    }

    fn command(&self) -> Command {
        // The explicit host path and an empty PATH also isolate host subprocesses.
        let mut command = Command::new(&self.binary);
        command
            .env_clear()
            .envs(self.env.iter().map(|(key, path)| (*key, path)))
            .env("AGENTPACK_HOME", &self.home)
            .env("AGENTPACK_TEST_HOME", self.root())
            .env("AGENTPACK_ACTIVE_PROBES", "0")
            .env("PATH", self.root().join("empty-path"))
            .current_dir(self.root());
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        command
    }

    fn pin(&mut self, library: &str) -> Option<(PathBuf, serde_json::Value)> {
        let suffix = library.strip_prefix("harness_").unwrap_or(library);
        let variable = format!("AGENTPACK_RUST_{}", suffix.to_ascii_uppercase());
        let Some(source) = std::env::var_os(&variable) else {
            assert!(
                std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none(),
                "{variable} must point to a native library"
            );
            eprintln!("set {variable} to enable {library} replay");
            return None;
        };
        let binary = self
            .root()
            .join(format!("agentpack{}", std::env::consts::EXE_SUFFIX));
        if self.binary != binary && fs::hard_link(&self.binary, &binary).is_err() {
            fs::copy(&self.binary, &binary).unwrap();
        }
        let target = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "darwin/arm64",
            ("macos", "x86_64") => "darwin/amd64",
            ("linux", "x86_64") => "linux/amd64",
            ("linux", "aarch64") => "linux/arm64",
            ("windows", "x86_64") => "windows/amd64",
            target => panic!("unsupported release target {target:?}"),
        };
        let directory = self
            .root()
            .join("agentpack-libs")
            .join(library)
            .join("1.2.3");
        fs::create_dir_all(&directory).unwrap();
        let contents = fs::read(&source).unwrap();
        let path = directory.join(format!("libap_{library}{}", std::env::consts::DLL_SUFFIX));
        // macOS scans every new file before loading it. A link is scanned once for all replays.
        if fs::hard_link(fs::canonicalize(source).unwrap(), &path).is_err() {
            fs::write(&path, &contents).unwrap();
        }
        let digest: String = Sha256::digest(contents)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest_path = self.root().join("release-manifest.json");
        let mut manifest = if self.binary == binary {
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap()
        } else {
            json!({"abi_major": 1, "libraries": []})
        };
        manifest["libraries"].as_array_mut().unwrap().push(json!({
            "name": library, "version": "1.2.3", "sha256": {target: digest},
        }));
        fs::write(manifest_path, manifest.to_string()).unwrap();
        self.binary = binary;
        Some((path, manifest))
    }

    fn check_budget(&self, name: &str) {
        let elapsed = self.started.elapsed();
        assert!(elapsed < Duration::from_secs(2), "{name} took {elapsed:?}");
    }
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
    #[serde(default)]
    stdin: String,
    #[serde(default)]
    fold_whitespace: bool,
}

impl Observation {
    fn check(&self, name: &str, mut command: Command) -> String {
        command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::piped());
        let mut child = command.spawn().unwrap();
        if !self.stdin.is_empty() {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(self.stdin.as_bytes())
                .unwrap();
        }
        let actual = child.wait_with_output().unwrap();
        let label = format!("{name} {:?} {}", self.args, self.state);
        let stderr = String::from_utf8_lossy(&actual.stderr);
        assert_eq!(
            actual.status.code(),
            Some(self.exit_code),
            "{label}: {stderr}"
        );
        let stdout = String::from_utf8(actual.stdout).unwrap();
        let stdout = if self.fold_whitespace {
            stdout.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            stdout
        };
        assert_eq!(stdout, self.stdout, "{label}");
        for fragment in &self.stderr_contains {
            assert!(stderr.contains(fragment), "{label}: {stderr}");
        }
        stderr.into_owned()
    }
}

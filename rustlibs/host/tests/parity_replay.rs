use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;

#[cfg(unix)]
#[path = "parity_replay/agent_defaults.rs"]
mod agent_defaults;
#[cfg(unix)]
#[path = "parity_replay/bootstrap.rs"]
mod bootstrap;
#[cfg(unix)]
#[path = "parity_replay/claude_proxy.rs"]
mod claude_proxy;
#[cfg(unix)]
#[path = "parity_replay/conversation_resume.rs"]
mod conversation_resume;
#[cfg(unix)]
#[path = "parity_replay/crew.rs"]
mod crew;
#[path = "parity_replay/db.rs"]
mod db;
#[path = "parity_replay/gateway.rs"]
mod gateway;
#[cfg(unix)]
#[path = "parity_replay/gateway_conversation.rs"]
mod gateway_conversation;
#[cfg(unix)]
#[path = "parity_replay/github_start.rs"]
mod github_start;
#[path = "parity_replay/http.rs"]
mod http;
#[path = "parity_replay/logs.rs"]
mod logs;
#[path = "parity_replay/pm.rs"]
mod pm;
#[cfg(unix)]
#[path = "parity_replay/session_start.rs"]
mod session_start;
#[cfg(unix)]
#[path = "parity_replay/session_lifecycle.rs"]
mod session_lifecycle;
#[path = "parity_replay/state.rs"]
mod state;
#[path = "parity_replay/usage.rs"]
mod usage;
#[path = "parity_replay/worker.rs"]
mod worker;
#[cfg(unix)]
#[path = "parity_replay/worktree_cleanup.rs"]
mod worktree_cleanup;
#[cfg(unix)]
#[path = "parity_replay/worktree_start.rs"]
mod worktree_start;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[allow(dead_code)]
#[path = "../src"]
mod binary {
    pub(crate) mod libraries;
}
use binary::libraries;
#[allow(dead_code, unused_imports)]
#[cfg_attr(unix, path = "../src/unix.rs")]
#[cfg_attr(windows, path = "../src/windows.rs")]
mod platform;

fn install_roots() -> std::io::Result<Vec<PathBuf>> {
    Ok(Vec::new())
}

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
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_ap-host")));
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
            .join(format!("ap{}", std::env::consts::EXE_SUFFIX));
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

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

mod native_host;

const CASE_LIMIT: Duration = Duration::from_secs(5);
// The run limit covers the tests only; compiling after an edit can take minutes on a busy host.
const RUN_LIMIT: Duration = Duration::from_secs(60);
const BUILD_LIMIT: Duration = Duration::from_secs(30 * 60);
// Native libraries the ap-host replays pin, by their AGENTPACK_RUST_* suffix.
const REPLAY_LIBRARIES: [(&str, &str); 10] = [
    ("DB", "ap_db"),
    ("PM", "ap_pm"),
    ("SECRETS", "ap_secrets"),
    ("AGY", "ap_harness_agy"),
    ("CLAUDE", "ap_harness_claude"),
    ("CODEX", "ap_harness_codex"),
    ("CURSOR", "ap_harness_cursor"),
    ("GROK", "ap_harness_grok"),
    ("OMP", "ap_harness_omp"),
    ("OPENCODE", "ap_harness_opencode"),
];

// Kill everything a test started. A gateway or worker it leaves behind keeps this runner's
// output pipes open, so the caller (scripts/test-host.sh) would wait for it forever.
fn kill_group(pid: u32) {
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stderr(Stdio::null())
        .status();
    #[cfg(not(unix))]
    let _ = pid;
}

// reap: also kill what the child left in its process group after it exits (tests, not builds,
// whose sccache server must outlive them).
fn run_child(
    command: &mut Command,
    deadline: Instant,
    capture: bool,
    reap: bool,
) -> io::Result<(ExitStatus, String)> {
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "deadline exceeded");
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    if capture {
        command.stdout(Stdio::piped());
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let mut child = command.spawn()?;
    let output = child.stdout.take().map(|mut stdout| {
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut output = String::new();
            let result = stdout.read_to_string(&mut output).map(|_| output);
            let _ = sender.send(result);
        });
        receiver
    });
    let status = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            kill_group(child.id());
            let _ = child.kill();
            child.wait()?;
            return Err(timed_out());
        }
        if let Some(status) = child.try_wait()? {
            if reap {
                kill_group(child.id());
            }
            break status;
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    };
    let output = match output {
        Some(output) => output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                std::sync::mpsc::RecvTimeoutError::Timeout => timed_out(),
                std::sync::mpsc::RecvTimeoutError::Disconnected => io::Error::other(error),
            })??,
        None => String::new(),
    };
    Ok((status, output))
}

// Read a string field from Cargo's compact, newline-delimited artifact records.
fn artifact_path(line: &str, key: &str) -> Result<String, String> {
    let malformed = || format!("invalid Cargo artifact {key}");
    let (_, value) = line
        .split_once(&format!("\"{key}\":\""))
        .ok_or_else(malformed)?;
    json_string(&mut value.chars()).ok_or_else(malformed)
}

// Every path in an artifact record's "filenames" array.
fn artifact_files(line: &str) -> Result<Vec<String>, String> {
    let malformed = || "invalid Cargo artifact filenames".to_owned();
    let (_, value) = line.split_once("\"filenames\":[").ok_or_else(malformed)?;
    let mut chars = value.chars();
    let mut files = Vec::new();
    loop {
        match chars.next() {
            Some('"') => files.push(json_string(&mut chars).ok_or_else(malformed)?),
            Some(',') => {}
            Some(']') => return Ok(files),
            _ => return Err(malformed()),
        }
    }
}

// Decode a JSON string body after its opening quote, consuming the closing quote.
fn json_string(chars: &mut std::str::Chars) -> Option<String> {
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        path.push(match ch {
            '"' => return Some(path),
            '\\' => match chars.next() {
                Some(ch @ ('"' | '\\' | '/')) => ch,
                Some('b') => '\x08',
                Some('f') => '\x0c',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?
                }
                _ => return None,
            },
            ch => ch,
        });
    }
    None
}

fn build_codemode(deadline: Instant) -> Result<PathBuf, String> {
    // The top-level ap_codemode crate exports a zero-capability test fixture.
    let target_os = match std::env::consts::OS {
        "linux" => "unknown-linux-gnu",
        "macos" => "apple-darwin",
        "windows" => "pc-windows-msvc",
        os => return Err(format!("unsupported Code Mode replay platform: {os}")),
    };
    let target = format!("{}-{target_os}", std::env::consts::ARCH);
    let directory = std::path::absolute(PathBuf::from(
        std::env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()),
    ))
    .map_err(|error| error.to_string())?
    .join("codemode-replay");
    let aot = directory.join("aot");
    std::fs::create_dir_all(&aot).map_err(|error| error.to_string())?;
    let build = |command: &mut Command, step| {
        let (status, _) = run_child(command, deadline, false, false)
            .map_err(|error| format!("{step}: {error}"))?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| format!("{step} failed ({status})"))
    };
    build(
        cargo_command()
            .args([
                "run",
                "--locked",
                "--quiet",
                "--manifest-path",
                "codemode/qualification/Cargo.toml",
                "--target-dir",
            ])
            .arg(&directory)
            .args(["--", &target])
            .arg(&aot),
        "precompiling the Code Mode replay guest",
    )?;
    build(
        cargo_command()
            .args([
                "build",
                "--locked",
                "--quiet",
                "--lib",
                "--manifest-path",
                "codemode/runtime/Cargo.toml",
                "--target-dir",
            ])
            .arg(&directory)
            .env("AP_CODEMODE_AOT_DIR", aot),
        "building the Code Mode replay library",
    )?;
    Ok(directory.join("debug").join(format!(
        "{}ap_codemode{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )))
}

// Build the replay libraries from this workspace and point every unset AGENTPACK_RUST_* at them,
// so a replay runs instead of passing early; AP_T_ALLOW_SKIP=1 keeps the old opt-in behavior.
fn replay_environment(deadline: Instant) -> Result<Vec<(OsString, OsString)>, String> {
    if std::env::var("AP_T_ALLOW_SKIP").as_deref() == Ok("1") {
        return Ok(Vec::new());
    }
    let mut env = vec![("AGENTPACK_REQUIRE_PARITY_REPLAY".into(), "1".into())];
    if std::env::var_os("AGENTPACK_RUST_CODEMODE").is_none() {
        env.push((
            "AGENTPACK_RUST_CODEMODE".into(),
            build_codemode(deadline)?.into(),
        ));
    }
    let missing: Vec<_> = REPLAY_LIBRARIES
        .iter()
        .filter(|(suffix, _)| std::env::var_os(format!("AGENTPACK_RUST_{suffix}")).is_none())
        .collect();
    if missing.is_empty() {
        return Ok(env);
    }
    let mut command = cargo_command();
    command.args([
        "build",
        "--locked",
        "--message-format=json-render-diagnostics",
    ]);
    for (_, krate) in &missing {
        command.args(["-p", krate]);
    }
    let (status, artifacts) = run_child(&mut command, deadline, true, false)
        .map_err(|error| format!("building replay libraries: {error}"))?;
    if !status.success() {
        return Err(format!("building replay libraries failed ({status})"));
    }
    for (suffix, krate) in missing {
        let file = format!(
            "{}{krate}{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let mut path = None;
        for line in artifacts
            .lines()
            .filter(|line| line.starts_with("{\"reason\":\"compiler-artifact\","))
        {
            path = path.or(artifact_files(line)?
                .into_iter()
                .find(|candidate| Path::new(candidate).file_name() == Some(file.as_ref())));
        }
        let path = path.ok_or_else(|| format!("cargo built no {file}"))?;
        env.push((format!("AGENTPACK_RUST_{suffix}").into(), path.into()));
    }
    Ok(env)
}

fn cargo_command() -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    // Build scripts track the package metadata that cargo run sets for this runner.
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("CARGO_PKG_")
            || matches!(
                name.as_ref(),
                "CARGO_MANIFEST_DIR" | "CARGO_MANIFEST_PATH" | "OUT_DIR"
            )
        {
            command.env_remove(key);
        }
    }
    command
}

// Variables that relocate an agent's sign-in or configuration away from the user's home.
const AGENT_HOME_VARIABLES: [&str; 16] = [
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "GROK_HOME",
    "OPENCODE_CONFIG",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_DATA_DIR",
    "PI_CODING_AGENT_DIR",
    "PI_CONFIG_DIR",
    "PI_PROFILE",
    "OMP_PROFILE",
    "CURSOR_DATA_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
];

// Matches git rev-parse --local-env-vars. From a Git hook these can target the caller's repository.
const GIT_LOCAL_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// A fresh home for the test binaries, removed when the run ends.
struct TestHome(PathBuf);

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl TestHome {
    fn new() -> io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let root = std::env::temp_dir().join(format!("ap-t-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(root.join("home"))?;
        Ok(Self(root))
    }

    /// Points HOME and every agent home of a test binary at this directory, so no test can read,
    /// renew or delete the developer's real agent sign-ins. Cargo and rustup keep their homes.
    fn isolate<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        let home = self.0.join("home");
        for (key, default) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            if let Some(value) = std::env::var_os(key)
                .or_else(|| std::env::home_dir().map(|user| user.join(default).into_os_string()))
            {
                command.env(key, value);
            }
        }
        let paths: [(&str, OsString); 9] = [
            ("HOME", home.clone().into()),
            ("USERPROFILE", home.clone().into()),
            ("APPDATA", home.join("AppData").join("Roaming").into()),
            ("LOCALAPPDATA", home.join("AppData").join("Local").into()),
            ("AGENTPACK_HOME", self.0.join("agentpack").into()),
            ("AGENTPACK_TEST_HOME", self.0.join("agentpack").into()),
            ("AGENTPACK_STAGING_ROOT", self.0.join("staging").into()),
            ("TS_SOCKET", self.0.join("no-tailscale.sock").into()),
            ("AGENTPACK_ACTIVE_PROBES", "0".into()),
        ];
        command.envs(paths);
        command.env_remove("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY");
        for key in AGENT_HOME_VARIABLES.into_iter().chain(GIT_LOCAL_VARIABLES) {
            command.env_remove(key);
        }
        for (key, path) in [
            ("CODEX_HOME", ".codex"),
            ("CLAUDE_CONFIG_DIR", ".claude"),
            ("GROK_HOME", ".grok"),
            ("OPENCODE_DATA_DIR", ".local/share/opencode"),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
            ("XDG_RUNTIME_DIR", ".runtime"),
        ] {
            command.env(key, home.join(path));
        }
        command
    }
}

// One of the machine-wide compile slots of scripts/build-slot.py, so parallel agents cannot
// exhaust memory. None under a parent that already holds one.
fn build_slot() -> io::Result<Option<std::fs::File>> {
    if std::env::var_os("AP_BUILD_SLOT").is_some() {
        return Ok(None);
    }
    let count = std::env::var("AP_BUILD_SLOTS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2)
        .max(1);
    let root = std::env::home_dir()
        .unwrap_or_default()
        .join(".cache/agentpack/build-slots");
    std::fs::create_dir_all(&root)?;
    let mut waiting = false;
    loop {
        for slot in 0..count {
            let file = std::fs::File::options()
                .append(true)
                .create(true)
                .open(root.join(format!("slot-{slot}")))?;
            if file.try_lock().is_ok() {
                return Ok(Some(file));
            }
        }
        if !std::mem::replace(&mut waiting, true) {
            eprintln!("cargo t: waiting for a build slot");
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn run() -> Result<bool, String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let usage = || "usage: cargo t -p PACKAGE [--exact] [FILTER ...]".to_owned();
    let [flag, package, filters @ ..] = args.as_slice() else {
        return Err(usage());
    };
    let exact = filters.first().is_some_and(|arg| arg == "--exact");
    let filters = &filters[usize::from(exact)..];
    if flag != "-p" || package.starts_with('-') || package.contains(['*', '?', '[', ']'])
        || filters.iter().any(|arg| arg.starts_with('-'))
    {
        return Err(usage());
    }
    let slot = build_slot().map_err(|error| format!("taking a build slot: {error}"))?;
    let build_deadline = Instant::now() + BUILD_LIMIT;
    let mut command = cargo_command();
    // shortcut: --no-run discovers libtest binaries; doctests need separate rustdoc support.
    let (status, artifacts) = run_child(
        command.args([
            "test",
            "--locked",
            "--no-run",
            "--message-format=json-render-diagnostics",
            "-p",
            package,
        ]),
        build_deadline,
        true,
        false,
    )
    .map_err(|error| format!("building tests: {error}"))?;
    if !status.success() {
        return Err(format!("building tests failed ({status})"));
    }
    let home = TestHome::new().map_err(|error| format!("creating the test home: {error}"))?;
    let replay = match package.as_str() {
        "ap-host" => replay_environment(build_deadline)?,
        "app_core" => native_host::environment(&home.0, build_deadline)?,
        _ => Vec::new(),
    };
    drop(slot);
    let deadline = Instant::now() + RUN_LIMIT;
    let mut slowest = Vec::new();
    let mut passed = true;
    for artifact in artifacts.lines().filter(|line| {
        line.starts_with("{\"reason\":\"compiler-artifact\",")
            && line.contains("\"executable\":\"")
            && line
                .split_once("\"profile\":{")
                .and_then(|(_, profile)| profile.split_once('}'))
                .is_some_and(|(profile, _)| profile.contains("\"test\":true"))
    }) {
        let executable = artifact_path(artifact, "executable")?;
        let manifest = artifact_path(artifact, "manifest_path")?;
        let directory = Path::new(&manifest)
            .parent()
            .ok_or("invalid manifest path")?;
        let mut command = Command::new(&executable);
        home.isolate(&mut command)
            .current_dir(directory)
            .args(["--list", "--test"]);
        if exact {
            command.arg("--exact");
        }
        command.arg("--").args(filters);
        let (status, cases) = run_child(&mut command, deadline, true, true)
            .map_err(|error| format!("listing {executable}: {error}"))?;
        if !status.success() {
            return Err(format!("listing {executable} failed ({status})"));
        }
        for name in cases.lines().filter_map(|line| line.strip_suffix(": test")) {
            let start = Instant::now();
            if start >= deadline {
                eprintln!("60-second run deadline exceeded before {name}");
                passed = false;
                break;
            }
            let case_deadline = start + CASE_LIMIT;
            let result = run_child(
                home.isolate(&mut Command::new(&executable))
                    .envs(replay.iter().map(|(key, value)| (key, value)))
                    .current_dir(directory)
                    .args(["--exact", "--", name]),
                deadline.min(case_deadline),
                false,
                true,
            );
            slowest.push((start.elapsed(), name.to_owned()));
            match result {
                Ok((status, _)) if status.success() => {}
                Ok((status, _)) => {
                    eprintln!("{name} failed ({status})");
                    passed = false;
                }
                Err(error) => {
                    eprintln!("{name}: {error}");
                    passed = false;
                }
            }
            if Instant::now() >= deadline {
                eprintln!("60-second run deadline exceeded");
                break;
            }
        }
        if Instant::now() >= deadline {
            passed = false;
            break;
        }
    }
    if slowest.is_empty() {
        println!("No tests matched");
        return Ok(passed);
    }
    slowest.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    println!("\nSlowest cases");
    for (duration, name) in slowest.iter().take(10) {
        println!("  {:>8.3?}  {name}", duration);
    }
    Ok(passed)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("cargo t: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_artifact_filename() {
        let line = r#"{"reason":"compiler-artifact","target":{"name":"ap_db"},"filenames":["/t/debug/libap_db.dylib","C:\\t\\ap_db.dll","/t/\u00e9.rlib"],"executable":null}"#;
        assert_eq!(
            artifact_files(line).unwrap(),
            ["/t/debug/libap_db.dylib", "C:\\t\\ap_db.dll", "/t/é.rlib"]
        );
        assert!(artifact_files(r#"{"filenames":["/t/x"#).is_err());
    }

    #[test]
    fn kills_and_reaps_timed_out_child() {
        const CHILD: &str = "AP_T_TIMEOUT_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            loop {
                thread::park();
            }
        }
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .env(CHILD, "1")
            .args(["--exact", "tests::kills_and_reaps_timed_out_child"]);
        child.stdout(Stdio::null());
        let result = run_child(
            &mut child,
            Instant::now() + Duration::from_millis(25),
            false,
            true,
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[cfg(unix)]
    #[test]
    fn kills_what_a_finished_case_left_behind() {
        // A surviving grandchild keeps stdout open. EOF also works when a container's
        // PID 1 leaves the dead process as a zombie that still answers kill -0.
        let mut child = Command::new("sh");
        child.args(["-c", "sleep 30 & echo started"]);
        let (status, output) = run_child(
            &mut child,
            Instant::now() + Duration::from_secs(2),
            true,
            true,
        )
        .unwrap();
        assert!(status.success());
        assert_eq!(output, "started\n");
    }

    #[test]
    fn test_binaries_get_a_fresh_home() {
        let home = TestHome::new().unwrap();
        let root = home.0.clone();
        let mut command = Command::new("env");
        home.isolate(&mut command);
        let env: Vec<_> = command.get_envs().collect();
        let value = |key: &str| env.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        assert_eq!(value("HOME"), Some(Some(root.join("home").as_os_str())));
        assert_eq!(
            value("AGENTPACK_HOME"),
            Some(Some(root.join("agentpack").as_os_str()))
        );
        assert_eq!(value("AGENTPACK_TEST_HOME"), value("AGENTPACK_HOME"));
        assert_eq!(
            value("AGENTPACK_STAGING_ROOT"),
            Some(Some(root.join("staging").as_os_str()))
        );
        assert_eq!(
            value("TS_SOCKET"),
            Some(Some(root.join("no-tailscale.sock").as_os_str()))
        );
        assert_eq!(value("AGENTPACK_ACTIVE_PROBES"), Some(Some("0".as_ref())));
        assert_eq!(
            value("CLAUDE_CONFIG_DIR"),
            Some(Some(root.join("home/.claude").as_os_str()))
        );
        assert_eq!(
            value("OPENCODE_DATA_DIR"),
            Some(Some(root.join("home/.local/share/opencode").as_os_str()))
        );
        assert_eq!(value("GIT_DIR"), Some(None));
        assert_eq!(value("GIT_WORK_TREE"), Some(None));
        assert!(value("RUSTUP_HOME").is_some_and(|v| {
            v.is_some_and(|v| !v.to_string_lossy().starts_with(&*root.to_string_lossy()))
        }));
        drop(home);
        assert!(!root.exists());
    }
}

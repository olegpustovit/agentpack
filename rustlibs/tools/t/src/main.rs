use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const CASE_LIMIT: Duration = Duration::from_secs(5);
const RUN_LIMIT: Duration = Duration::from_secs(60);

fn run_child(
    command: &mut Command,
    deadline: Instant,
    capture: bool,
) -> io::Result<(ExitStatus, String)> {
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "deadline exceeded");
    if Instant::now() >= deadline {
        return Err(timed_out());
    }
    if capture {
        command.stdout(Stdio::piped());
    }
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
            let _ = child.kill();
            child.wait()?;
            return Err(timed_out());
        }
        if let Some(status) = child.try_wait()? {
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
    let mut chars = value.chars();
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        path.push(match ch {
            '"' => return Ok(path),
            '\\' => match chars.next() {
                Some(ch @ ('"' | '\\' | '/')) => ch,
                Some('b') => '\x08',
                Some('f') => '\x0c',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| malformed())?;
                    char::from_u32(code).ok_or_else(malformed)?
                }
                _ => return Err(malformed()),
            },
            ch => ch,
        });
    }
    Err(malformed())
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

fn run() -> Result<bool, String> {
    let deadline = Instant::now() + RUN_LIMIT;
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !matches!(args.as_slice(), [flag, package, ..]
        if flag == "-p" && !package.starts_with('-') && !package.contains(['*', '?', '[', ']'])
            && args[2..].iter().all(|arg| !arg.starts_with('-')))
    {
        return Err("usage: cargo t -p PACKAGE [FILTER ...]".into());
    }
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
    // shortcut: --no-run discovers libtest binaries; doctests need separate rustdoc support.
    let (status, artifacts) = run_child(
        command.args([
            "test",
            "--locked",
            "--no-run",
            "--message-format=json-render-diagnostics",
            "-p",
            &args[1],
        ]),
        deadline,
        true,
    )
    .map_err(|error| format!("building tests: {error}"))?;
    if !status.success() {
        return Err(format!("building tests failed ({status})"));
    }

    let home = TestHome::new().map_err(|error| format!("creating the test home: {error}"))?;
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
            .args(["--list", "--test", "--"]);
        command.args(&args[2..]);
        let (status, cases) = run_child(&mut command, deadline, true)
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
                    .current_dir(directory)
                    .args(["--exact", "--", name]),
                deadline.min(case_deadline),
                false,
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
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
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

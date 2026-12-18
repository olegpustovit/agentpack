use super::super::{fixture, fs, recording, Deserialize, Duration, Instant, Replay};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ENTRYPOINT: &str = "TestRustGatewayEntrypointWindowsGoParity";
const SCHEDULER: &str = "TestRustGatewayTaskSchedulerGoParity";
const OWNERSHIP_ERROR: &str = "different or unverifiable home";

#[derive(Deserialize)]
struct Entrypoint {
    cold: String,
    warm: String,
    claimed: bool,
    joining: bool,
    pipe_closed: bool,
}

#[derive(Deserialize)]
struct Scheduler {
    steps: Vec<Step>,
    calls: Vec<String>,
}

#[derive(Deserialize)]
struct Step {
    action: String,
    output: String,
    exit_code: i32,
    error: String,
}

#[derive(Deserialize)]
struct Node {
    address: SocketAddr,
    secret: String,
}

struct WindowsGateway {
    replay: Replay,
    script: PathBuf,
    definition: PathBuf,
    client: ureq::Agent,
}

impl WindowsGateway {
    fn new() -> Option<Self> {
        let Some(shim) = std::env::var_os("AGENTPACK_RUST_WINDOWS_SCHEDULER_SHIM") else {
            assert!(std::env::var_os("AGENTPACK_REQUIRE_PARITY_REPLAY").is_none());
            eprintln!(
                "set AGENTPACK_RUST_WINDOWS_SCHEDULER_SHIM to the compiled scheduler fixture"
            );
            return None;
        };
        let mut replay = Replay::new();
        replay.home = replay.root().join("home & Snow's 雪");
        replay.pin("db")?;
        fs::copy(shim, replay.root().join("powershell.exe")).unwrap();
        let script = replay.root().join("scheduler.ps1");
        fs::copy(fixture("windows-scheduler.ps1"), &script).unwrap();
        let definition = replay.root().join("task.json");
        let client = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .proxy(None)
                .timeout_global(Some(Duration::from_millis(300)))
                .build(),
        );
        Some(Self {
            replay,
            script,
            definition,
            client,
        })
    }

    fn command(&self, binary: &Path) -> Command {
        let base = self.replay.command();
        let mut command = Command::new(binary);
        command
            .env_clear()
            .envs(
                base.get_envs()
                    .filter_map(|(name, value)| value.map(|value| (name, value))),
            )
            .current_dir(self.replay.root())
            .env("PATH", self.replay.root())
            .env("AGENTPACK_TEST_SCHEDULER_SCRIPT", &self.script)
            .env("TS_SOCKET", self.replay.root().join("no-tailscale"));
        command
    }

    fn action(&self, name: &str, home: &Path, offline: bool) -> Command {
        let mut command = self.command(&self.replay.binary);
        command
            .args(["gateway", name])
            .env("AGENTPACK_HOME", home)
            .env(
                "AGENTPACK_TEST_SCHEDULER_OFFLINE",
                if offline { "1" } else { "" },
            );
        command
    }

    fn node_file(&self) -> PathBuf {
        self.replay.home.join("network/node.json")
    }

    fn node(&self) -> Option<Node> {
        let node: Node = serde_json::from_slice(&fs::read(self.node_file()).ok()?).ok()?;
        assert!(node.address.ip().is_loopback());
        Some(node)
    }

    fn check(&self, step: &Step, home: &Path, offline: bool) {
        let output = self.action(&step.action, home, offline).output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(step.exit_code),
            "{}: {err}",
            step.action
        );
        if step.error.is_empty() {
            let mut out = stdout(&output);
            if let Some(node) = self.node() {
                out = out.replace(&format!("http://{}", node.address), "$ORIGIN");
            }
            assert_eq!(out, step.output.replace("\r\n", "\n"));
        } else {
            assert!(step
                .output
                .to_lowercase()
                .contains(&step.error.to_lowercase()));
            assert!(
                err.to_lowercase().contains(&step.error.to_lowercase()),
                "{err}"
            );
        }
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.replay.root().join("calls"))
            .unwrap_or_default()
            .trim_start_matches('\u{feff}')
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }

    fn seed_task(&self, valid: bool) {
        let whoami =
            PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\whoami.exe");
        let user = self
            .command(&whoami)
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        let user = stdout(&user);
        let sid = user.rsplit('"').nth(1).unwrap();
        assert!(sid.starts_with("S-"));
        let home = self.replay.home.to_str().unwrap().replace('\'', "''");
        let launch = encoded(&format!(
            "$env:AGENTPACK_HOME = '{home}'\n& 'ap.exe' service run "
        ));
        let bootstrap = encoded(&format!("$command = 'powershell.exe -EncodedCommand {launch}'\n# Win32_ProcessStartup\n# Invoke-CimMethod -ClassName Win32_Process -MethodName Create"));
        let flag = if valid { "-EncodedCommand" } else { "-Command" };
        let task = json!({
            "TaskName": format!("Agentpack Gateway-{sid}"), "TaskPath": "\\", "Enabled": true,
            "Actions": [{"Execute":"powershell.exe", "Arguments":format!("-NoProfile -NonInteractive -WindowStyle Hidden {flag} {bootstrap}")}],
        });
        fs::write(&self.definition, serde_json::to_vec(&task).unwrap()).unwrap();
    }
}

impl Drop for WindowsGateway {
    fn drop(&mut self) {
        if let Some(node) = self.node() {
            let _ = self
                .client
                .post(format!("http://{}/api/node/stop", node.address))
                .header("Authorization", format!("Bearer {}", node.secret))
                .send_empty();
            let deadline = Instant::now() + Duration::from_secs(2);
            while self.node_file().exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn encoded(script: &str) -> String {
    STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .trim()
        .replace("\r\n", "\n")
}

fn check_ownership_refusal(test: &WindowsGateway, home: &Path) {
    let output = test.action("uninstall", home, false).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains(OWNERSHIP_ERROR), "{error}");
}

fn scheduler() -> Scheduler {
    recording(SCHEDULER, "scheduler.json").pop().unwrap()
}

#[test]
fn recorded_windows_gateway_entrypoint() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want: Entrypoint = recording(ENTRYPOINT, "entrypoint.json").pop().unwrap();
    let python = PathBuf::from(std::env::var_os("AGENTPACK_PARITY_PYTHON").unwrap());
    let output = test
        .command(&python)
        .args(["-I", "-c", include_str!("windows-entrypoint-pipe.py")])
        .arg(&test.replay.binary)
        .env("AGENTPACK_TEST_SCHEDULER_OFFLINE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        fs::read_to_string(test.replay.home.join("network/gateway.log")).unwrap_or_default()
    );
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    let node = test.node().unwrap();
    let origin = format!("http://{}", node.address);
    assert_eq!(
        actual["cold"].as_str().unwrap().replace(&origin, "$ORIGIN"),
        want.cold
    );
    assert_eq!(actual["pipe_closed"], want.pipe_closed);
    let status: Value = serde_json::from_str(
        &test
            .client
            .get(format!("{origin}/api/status"))
            .header("Authorization", format!("Bearer {}", node.secret))
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status["claimed"], want.claimed);
    assert_eq!(status["joining"], want.joining);
    let warm = test
        .action("start", &test.replay.home, true)
        .output()
        .unwrap();
    assert!(
        warm.status.success(),
        "{}",
        String::from_utf8_lossy(&warm.stderr)
    );
    assert_eq!(stdout(&warm).replace(&origin, "$ORIGIN"), want.warm);
    test.replay.check_budget(ENTRYPOINT);
}

#[test]
fn recorded_windows_gateway_scheduler_offline() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.check(&want.steps[0], &test.replay.home, true);
    assert!(!test.definition.exists());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_install() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.check(&want.steps[1], &test.replay.home, false);
    assert_eq!(test.calls(), want.calls[0..3]);
    let node = test.node().unwrap();
    assert!(test
        .client
        .get(format!("http://{}/healthz", node.address))
        .call()
        .is_ok());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_stop() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.seed_task(true);
    test.check(&want.steps[2], &test.replay.home, false);
    assert_eq!(test.calls(), want.calls[3..4]);
    assert!(test.replay.home.join("network/disabled").is_file());
    assert!(!test.node_file().exists());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_foreign_uninstall() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let foreign = test.replay.root().join("other home");
    test.seed_task(true);
    let before = fs::read(&test.definition).unwrap();
    check_ownership_refusal(&test, &foreign);
    assert_eq!(fs::read(&test.definition).unwrap(), before);
    assert!(!foreign.exists());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_unrecognized_uninstall() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    test.seed_task(false);
    let before = fs::read(&test.definition).unwrap();
    check_ownership_refusal(&test, &test.replay.home);
    assert_eq!(fs::read(&test.definition).unwrap(), before);
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_start() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.check(&want.steps[5], &test.replay.home, false);
    assert_eq!(test.calls(), want.calls[8..11]);
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_uninstall() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.seed_task(true);
    test.check(&want.steps[6], &test.replay.home, false);
    assert_eq!(test.calls(), want.calls[11..]);
    assert!(!test.definition.exists());
    assert!(!test.node_file().exists());
    assert!(test.replay.home.join("network/disabled").is_file());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_windows_gateway_scheduler_uninstall_missing() {
    let Some(test) = WindowsGateway::new() else {
        return;
    };
    let want = scheduler();
    test.check(&want.steps[7], &test.replay.home, false);
    assert!(test.calls().is_empty());
    assert!(!test.definition.exists());
    test.replay.check_budget(SCHEDULER);
}

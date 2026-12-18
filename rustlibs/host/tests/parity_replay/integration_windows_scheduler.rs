use super::super::{init_db, sql};
use super::{Deserialize, WindowsGateway, fs, windows_recording};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::Duration,
};

const SCHEDULER: &str = "TestRustGatewayTaskSchedulerGoParity";

#[derive(Deserialize)]
struct ScheduledStep {
    action: String,
    #[serde(default)]
    output: String,
    error: String,
}

#[derive(Deserialize)]
struct TaskState {
    path: String,
    enabled: bool,
    argument_prefix: String,
    bootstrap: String,
    launcher: String,
}

struct Interpreter(Child);

impl Drop for Interpreter {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Scheduler {
    gateway: WindowsGateway,
    _interpreter: Interpreter,
    _running: Option<Interpreter>,
    pipe: String,
    steps: Vec<ScheduledStep>,
}

impl Scheduler {
    fn new(running: bool) -> Option<Self> {
        let gateway = WindowsGateway::new("home & Snow's 雪")?;
        let root = gateway.replay.root();
        {
            // The live scheduler scenario binds its state database before the first registration.
            let mut db = init_db(&gateway.replay, &gateway.database_library);
            sql(
                &mut db,
                "UPDATE local_node SET node_id='scheduler-fixture' WHERE id=1",
            );
        }
        let startup = running.then(|| {
            let log = fs::File::create(root.join("startup.log")).unwrap();
            let mut child = gateway
                .command()
                .args(["gateway", "serve", "--listen", "127.0.0.1:0"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::from(log))
                .spawn()
                .unwrap();
            let output = child.stdout.take().unwrap();
            let (send, ready) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut origin = String::new();
                let result = BufReader::new(output)
                    .read_line(&mut origin)
                    .map(|_| origin);
                let _ = send.send(result);
            });
            (Interpreter(child), ready)
        });
        let fixture = root.join("scheduler.ps1");
        fs::write(
            &fixture,
            &windows_recording::<String>(SCHEDULER, "scheduler-script.json")[0],
        )
        .unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let server = root.join("scheduler-server.ps1");
        fs::write(&server, include_str!("windows_scheduler_server.ps1")).unwrap();
        let pipe = format!(
            "ap-scheduler-{}-{}",
            std::process::id(),
            root.file_name().unwrap().to_string_lossy()
        );
        let powershell = system.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let log = fs::File::create(root.join("scheduler-server.log")).unwrap();
        let output = log.try_clone().unwrap();
        let child = fixture_command(&gateway, &powershell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(server)
            .arg(&pipe)
            .arg(fixture)
            .env("AGENTPACK_TEST_SCHEDULER_BINARY", &gateway.replay.binary)
            .stdin(Stdio::null())
            .stdout(Stdio::from(output))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap();
        let interpreter = Interpreter(child);
        let shim = gateway.bin.join("powershell.exe");
        if let Some(prebuilt) = std::env::var_os("AGENTPACK_RUST_WINDOWS_SCHEDULER_SHIM") {
            if fs::hard_link(&prebuilt, &shim).is_err() {
                fs::copy(prebuilt, &shim).unwrap();
            }
        } else {
            let source = root.join("scheduler-shim.cs");
            fs::write(&source, include_str!("windows_scheduler_shim.cs")).unwrap();
            let compiler = system.join("Microsoft.NET/Framework64/v4.0.30319/csc.exe");
            let built = fixture_command(&gateway, &compiler)
                .arg("/nologo")
                .arg("/optimize+")
                .arg(format!("/out:{}", shim.display()))
                .arg(source)
                .output()
                .unwrap();
            assert!(
                built.status.success(),
                "{} {}",
                String::from_utf8_lossy(&built.stdout),
                String::from_utf8_lossy(&built.stderr)
            );
        }
        if let Some((_, ready)) = &startup {
            let origin = ready.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
            assert!(
                origin.starts_with("http://127.0.0.1:"),
                "{}",
                fs::read_to_string(root.join("startup.log")).unwrap()
            );
            assert_eq!(gateway.node().request("GET", "/healthz").status(), 200);
        }
        Some(Self {
            gateway,
            _interpreter: interpreter,
            _running: startup.map(|(child, _)| child),
            pipe,
            steps: windows_recording(SCHEDULER, "observations.json"),
        })
    }

    fn task(&self) -> PathBuf {
        self.gateway.replay.root().join("task.json")
    }

    fn node(&self) -> PathBuf {
        self.gateway.replay.home.join("network/node.json")
    }

    fn disabled(&self) -> PathBuf {
        self.gateway.replay.home.join("network/disabled")
    }

    fn invoke(&self, action: &str, home: &Path, offline: bool) -> Output {
        self.gateway
            .command()
            .env("AGENTPACK_HOME", home)
            .env(
                "AGENTPACK_TEST_SCHEDULER_OFFLINE",
                if offline { "1" } else { "" },
            )
            .env("AGENTPACK_TEST_SCHEDULER_PIPE", &self.pipe)
            .args(["gateway", action])
            .output()
            .unwrap()
    }

    fn step(&self, index: usize, home: &Path, offline: bool) {
        let step = &self.steps[index];
        let actual = self.invoke(&step.action, home, offline);
        let stdout = String::from_utf8_lossy(&actual.stdout);
        let stderr = String::from_utf8_lossy(&actual.stderr);
        if step.error.is_empty() {
            assert!(
                actual.status.success(),
                "{}: {stdout}{stderr}\n{}",
                step.action,
                self.log()
            );
            let expected = if step.output.contains("$ORIGIN") {
                let node = self.gateway.node();
                assert_eq!(node.request("GET", "/healthz").status(), 200);
                step.output
                    .replace("$ORIGIN", &format!("http://{}", node.address))
            } else {
                step.output.clone()
            };
            assert_eq!(stdout.trim_end(), expected.trim_end());
        } else {
            assert!(
                !actual.status.success(),
                "{}: {stdout}{stderr}",
                step.action
            );
            let out = format!("{stdout}{stderr}").to_lowercase();
            assert!(
                out.contains(&step.error.to_lowercase()),
                "{}: {out}\n{}",
                step.action,
                self.log()
            );
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.gateway.replay.root().join("scheduler-server.log"))
            .unwrap_or_default()
    }

    fn state(&self, name: &str) -> Value {
        let state = windows_recording::<TaskState>(SCHEDULER, name)
            .pop()
            .unwrap();
        let home = &self.gateway.replay.home;
        let log = home.join("network").join("gateway-service.log");
        let mut launcher = state.launcher;
        for (symbol, path) in [
            ("$HOME", home),
            ("$BINARY", &self.gateway.replay.binary),
            ("$LOG", &log),
        ] {
            let text = path.to_str().unwrap();
            launcher = launcher
                .replace(&format!("{symbol}_UTF16"), &encode(text))
                .replace(symbol, &text.replace('\'', "''"));
        }
        let bootstrap = state.bootstrap.replace("$LAUNCH_UTF16", &encode(&launcher));
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let identity = fixture_command(&self.gateway, &system.join("System32/whoami.exe"))
            .args(["/user", "/fo", "csv", "/nh"])
            .output()
            .unwrap();
        assert!(identity.status.success());
        let text = String::from_utf8_lossy(&identity.stdout);
        let (_, sid) = text.trim().rsplit_once(',').unwrap();
        json!({
            "TaskName": format!("Agentpack Gateway-{}", sid.trim_matches('"')),
            "TaskPath": state.path,
            "Enabled": state.enabled,
            "Actions": [{"Execute": self.gateway.bin.join("powershell.exe"),
                         "Arguments": format!("{} -EncodedCommand {}", state.argument_prefix, encode(&bootstrap))}],
        })
    }

    fn seed(&self, name: &str) {
        let state = self.state(name);
        fs::write(self.task(), state.to_string()).unwrap();
        if state["Enabled"] == false {
            fs::create_dir_all(self.disabled().parent().unwrap()).unwrap();
            fs::write(self.disabled(), b"disabled\n").unwrap();
        }
    }

    fn task_state(&self) -> Value {
        let task = fs::read_to_string(self.task()).unwrap();
        serde_json::from_str(task.trim_start_matches('\u{feff}')).unwrap()
    }

    fn finish(&self, calls: std::ops::Range<usize>) {
        let observed =
            fs::read_to_string(self.gateway.replay.root().join("calls")).unwrap_or_default();
        let expected = windows_recording::<String>(SCHEDULER, "calls.json");
        assert_eq!(
            observed
                .trim_start_matches('\u{feff}')
                .split_whitespace()
                .collect::<Vec<_>>(),
            expected[calls]
        );
        self.gateway.replay.check_budget(SCHEDULER);
    }
}

fn fixture_command(gateway: &WindowsGateway, binary: &Path) -> Command {
    let mut command = Command::new(binary);
    command.env_clear().envs(
        gateway
            .command()
            .get_envs()
            .filter_map(|(key, value)| value.map(|value| (key, value))),
    );
    command.current_dir(gateway.replay.root());
    command
}

fn encode(text: &str) -> String {
    STANDARD.encode(
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

fn registered(index: usize, initial: Option<&str>, calls: std::ops::Range<usize>) {
    let Some(test) = Scheduler::new(false) else {
        return;
    };
    if let Some(fixture) = initial {
        test.seed(fixture);
    }
    test.step(index, &test.gateway.replay.home, false);
    assert_eq!(test.task_state(), test.state("rust-installed.json"));
    assert!(!test.disabled().exists());
    test.finish(calls);
}

fn stopped(index: usize, initial: &str, calls: std::ops::Range<usize>) {
    let Some(test) = Scheduler::new(true) else {
        return;
    };
    test.seed(initial);
    test.step(index, &test.gateway.replay.home, false);
    assert_eq!(test.task_state()["Enabled"], false);
    assert!(test.disabled().exists());
    assert!(!test.node().exists());
    test.finish(calls);
}

#[test]
fn recorded_integration_windows_scheduler_unavailable() {
    let Some(test) = WindowsGateway::new("offline home") else {
        return;
    };
    test.offline_scheduler();
    let steps = windows_recording::<ScheduledStep>(SCHEDULER, "observations.json");
    let result = test.run(&steps[0].action);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains(&steps[0].error));
    assert!(!test.replay.home.exists());
    test.replay.check_budget(SCHEDULER);
}

#[test]
fn recorded_integration_windows_scheduler_install() {
    registered(1, None, 0..3);
}

#[test]
fn recorded_integration_windows_scheduler_stop_go_task() {
    stopped(2, "go-installed.json", 3..4);
}

#[test]
fn recorded_integration_windows_scheduler_reinstall() {
    registered(3, Some("go-stopped.json"), 4..7);
}

#[test]
fn recorded_integration_windows_scheduler_refuses_foreign_home() {
    let Some(test) = Scheduler::new(false) else {
        return;
    };
    test.seed("rust-installed.json");
    let before = fs::read(test.task()).unwrap();
    let foreign = test.gateway.replay.root().join("other home");
    test.step(4, &foreign, false);
    assert!(!foreign.exists());
    assert_eq!(fs::read(test.task()).unwrap(), before);
    test.finish(0..0);
}

#[test]
fn recorded_integration_windows_scheduler_refuses_unknown_action() {
    let Some(test) = Scheduler::new(false) else {
        return;
    };
    let mut task = test.state("rust-installed.json");
    let args = &mut task["Actions"][0]["Arguments"];
    let before = args.as_str().unwrap();
    let unknown = before.replacen("-EncodedCommand", "-Command", 1);
    assert_ne!(unknown, before);
    *args = json!(unknown);
    fs::write(test.task(), task.to_string()).unwrap();
    test.step(5, &test.gateway.replay.home, false);
    assert_eq!(test.task_state(), task);
    test.finish(0..0);
}

#[test]
fn recorded_integration_windows_scheduler_stop_rust_task() {
    stopped(6, "rust-installed.json", 7..8);
}

#[test]
fn recorded_integration_windows_scheduler_start_again() {
    registered(7, Some("go-stopped.json"), 8..11);
}

#[test]
fn recorded_integration_windows_scheduler_uninstall() {
    let Some(test) = Scheduler::new(true) else {
        return;
    };
    test.seed("rust-installed.json");
    test.step(8, &test.gateway.replay.home, false);
    assert!(!test.task().exists());
    assert!(!test.node().exists());
    assert!(test.disabled().exists());
    test.finish(11..12);
}

#[test]
fn recorded_integration_windows_scheduler_uninstall_again() {
    let Some(test) = Scheduler::new(false) else {
        return;
    };
    test.step(9, &test.gateway.replay.home, false);
    assert!(!test.task().exists());
    assert!(!test.node().exists());
    assert!(test.disabled().exists());
    test.finish(0..0);
}

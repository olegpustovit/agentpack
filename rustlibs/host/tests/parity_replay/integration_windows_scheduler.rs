use super::super::{init_db, sql};
use super::{fs, windows_recording, Deserialize, WindowsGateway};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::OnceLock,
    thread::{self, JoinHandle},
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
    recorder: Recorder,
    _running: Option<Interpreter>,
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
        if let Some((_, ready)) = &startup {
            let origin = ready.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
            assert!(
                origin.starts_with("http://127.0.0.1:"),
                "{}",
                fs::read_to_string(root.join("startup.log")).unwrap()
            );
            assert_eq!(gateway.node().request("GET", "/healthz").status(), 200);
        }
        let recorder = Recorder::new(&gateway);
        Some(Self {
            gateway,
            recorder,
            _running: startup.map(|(child, _)| child),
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

    fn invoke(&self, action: &str, home: &Path) -> Output {
        self.gateway
            .command()
            .env("AGENTPACK_HOME", home)
            .env(
                "AGENTPACK_TEST_SCHEDULER_PORT",
                self.recorder.address.port().to_string(),
            )
            .args(["gateway", action])
            .output()
            .unwrap()
    }

    fn step(&self, index: usize, home: &Path) {
        let step = &self.steps[index];
        let actual = self.invoke(&step.action, home);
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
        self.recorder.state(&self.gateway, name)
    }

    fn seed(&self, name: &str) {
        let state = self.state(name);
        fs::write(self.task(), state.to_string()).unwrap();
        if state["Enabled"] == false {
            crate::platform::private_directory(self.disabled().parent().unwrap()).unwrap();
            crate::platform::private_file(&self.disabled(), true).unwrap();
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

struct Recorder {
    address: SocketAddr,
    thread: Option<JoinHandle<()>>,
    name: String,
}

impl Recorder {
    fn new(gateway: &WindowsGateway) -> Self {
        static NAME: OnceLock<String> = OnceLock::new();
        let name = NAME.get_or_init(|| {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let identity = fixture_command(gateway, &system.join("System32/whoami.exe"))
                .args(["/user", "/fo", "csv", "/nh"])
                .output()
                .unwrap();
            assert!(identity.status.success());
            let text = String::from_utf8_lossy(&identity.stdout);
            let (_, sid) = text.trim().rsplit_once(',').unwrap();
            format!("Agentpack Gateway-{}", sid.trim_matches('"'))
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut recorder = Self {
            address: listener.local_addr().unwrap(),
            thread: None,
            name: name.clone(),
        };
        let state = recorder.state(gateway, "rust-installed.json");
        let go = recorder.state(gateway, "go-installed.json");
        let mut command = gateway.command();
        command
            .args(["service", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut transitions = Transitions {
            root: gateway.replay.root().to_owned(),
            home: gateway.replay.home.clone(),
            state,
            go,
            command,
            service: None,
        };
        recorder.thread = Some(thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut line = String::new();
                if BufReader::new(&mut stream).read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let (args, home, input, offline): (Vec<String>, String, String, bool) =
                    serde_json::from_str(&line).unwrap();
                let result = transitions.powershell(&args, &home, &input, offline);
                if let Err(error) = &result {
                    fs::write(transitions.root.join("scheduler-server.log"), error).unwrap();
                }
                let mut response = serde_json::to_vec(&result).unwrap();
                response.push(b'\n');
                stream.write_all(&response).unwrap();
            }
        }));
        recorder
    }

    fn state(&self, gateway: &WindowsGateway, name: &str) -> Value {
        let state = windows_recording::<TaskState>(SCHEDULER, name)
            .pop()
            .unwrap();
        let home = &gateway.replay.home;
        let log = home.join("network").join("gateway-service.log");
        let mut launcher = state.launcher;
        for (symbol, path) in [
            ("$HOME", home),
            ("$BINARY", &gateway.replay.binary),
            ("$LOG", &log),
        ] {
            let text = path.to_str().unwrap();
            launcher = launcher
                .replace(&format!("{symbol}_UTF16"), &encode(text))
                .replace(symbol, &text.replace('\'', "''"));
        }
        let bootstrap = state.bootstrap.replace("$LAUNCH_UTF16", &encode(&launcher));
        json!({
            "TaskName": self.name.clone(),
            "TaskPath": state.path,
            "Enabled": state.enabled,
            "Actions": [{"Execute": "powershell.exe",
                         "Arguments": format!("{} -EncodedCommand {}", state.argument_prefix, encode(&bootstrap))}],
        })
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        drop(TcpStream::connect(self.address));
        let joined = self.thread.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
        }
    }
}

struct Transitions {
    root: PathBuf,
    home: PathBuf,
    state: Value,
    go: Value,
    command: Command,
    service: Option<Interpreter>,
}

impl Transitions {
    fn powershell(
        &mut self,
        args: &[String],
        home: &str,
        input: &str,
        offline: bool,
    ) -> Result<&'static str, &'static str> {
        let [profile, interactive, kind, value] = args else {
            return Err("unexpected scheduler arguments");
        };
        if profile != "-NoProfile" || interactive != "-NonInteractive" {
            return Err("unexpected scheduler flags");
        }
        if kind == "-Command"
            && value == "if ((Get-Service Schedule).Status -ne 'Running') { exit 1 }"
            && input.is_empty()
        {
            return if offline {
                Err("scheduler unavailable")
            } else {
                Ok("")
            };
        }
        if kind != "-EncodedCommand" || offline {
            return Err("unexpected scheduler action");
        }
        self.apply(&decode(value), home, input)
    }

    fn apply(
        &mut self,
        script: &str,
        home: &str,
        input: &str,
    ) -> Result<&'static str, &'static str> {
        const INPUT: &str =
            "$ErrorActionPreference = 'Stop'; & ([ScriptBlock]::Create([Console]::In.ReadToEnd()))";
        const OWNER: &str = include_str!("../../src/gateway/scheduler-owner.ps1");
        const GUARD: &str = "if ($relationship -eq 'other') { throw 'the Agentpack scheduled task is configured for a different or unverifiable home' }";
        let scope = format!(
            "$expectedHome = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}'))\n{OWNER}\n",
            encode(home)
        );
        let action = if script == INPUT {
            input
                .strip_prefix(&scope)
                .and_then(|input| input.strip_prefix(GUARD))
                .and_then(|input| input.strip_prefix('\n'))
        } else {
            script.strip_prefix(&scope).filter(|_| input.is_empty())
        }
        .ok_or("unexpected scheduler scope")?;
        let path = self.root.join("task.json");
        let task = fs::read_to_string(&path).ok().map(|text| {
            serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).unwrap()
        });
        let relationship = match &task {
            None => "missing",
            Some(task)
                if Path::new(home) == self.home
                    && [&self.state, &self.go].iter().any(|known| {
                        ["TaskName", "TaskPath", "Actions"]
                            .iter()
                            .all(|key| task[key] == known[key])
                    }) =>
            {
                "matching"
            }
            _ => "other",
        };
        if script != INPUT {
            return if action == "Write-Output $relationship" {
                Ok(relationship)
            } else {
                Err("unexpected scheduler query")
            };
        }
        if relationship == "other" {
            return Err("refused to mutate an unrecognized scheduled task");
        }
        let arguments = self.state["Actions"][0]["Arguments"].as_str().unwrap();
        let registration = format!(
            r#"$action = New-ScheduledTaskAction -Execute (Get-Command powershell.exe).Source -Argument '{arguments}'
$logon = New-ScheduledTaskTrigger -AtLogOn -User $user.Name
$retry = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) -RepetitionInterval (New-TimeSpan -Minutes 1)
$principal = New-ScheduledTaskPrincipal -UserId $user.Name -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName $name -TaskPath '\' -Action $action -Trigger @($logon,$retry) -Principal $principal -Settings $settings -Force | Out-Null
Start-ScheduledTask -TaskName $name -TaskPath '\'
"#
        );
        let calls = match action {
            r#"if ($task) { Unregister-ScheduledTask -TaskName $name -TaskPath '\' -Confirm:$false }"# =>
            {
                if task.is_none() {
                    return Ok("");
                }
                fs::remove_file(path).unwrap();
                "unregister\n"
            }
            r#"if ($task) { Disable-ScheduledTask -TaskName $name -TaskPath '\' | Out-Null }"# => {
                if let Some(mut task) = task {
                    task["Enabled"] = json!(false);
                    fs::write(path, task.to_string()).unwrap();
                    "disable\n"
                } else {
                    return Ok("");
                }
            }
            _ if action == registration && Path::new(home) == self.home => {
                fs::write(path, self.state.to_string()).unwrap();
                self.service = Some(Interpreter(self.command.spawn().unwrap()));
                "register\nstart\nlaunch\n"
            }
            _ => return Err("unexpected scheduler action or launcher"),
        };
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("calls"))
            .unwrap();
        log.write_all(calls.as_bytes()).unwrap();
        Ok("")
    }
}

fn decode(encoded: &str) -> String {
    let data = STANDARD.decode(encoded).unwrap();
    assert_eq!(data.len() % 2, 0);
    String::from_utf16(
        &data
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect::<Vec<_>>(),
    )
    .unwrap()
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
    test.step(index, &test.gateway.replay.home);
    assert_eq!(test.task_state(), test.state("rust-installed.json"));
    assert!(!test.disabled().exists());
    test.finish(calls);
}

fn stopped(index: usize, initial: &str, calls: std::ops::Range<usize>) {
    let Some(test) = Scheduler::new(true) else {
        return;
    };
    test.seed(initial);
    test.step(index, &test.gateway.replay.home);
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
    let recorder = Recorder::new(&test);
    let steps = windows_recording::<ScheduledStep>(SCHEDULER, "observations.json");
    let result = test
        .command()
        .env(
            "AGENTPACK_TEST_SCHEDULER_PORT",
            recorder.address.port().to_string(),
        )
        .env("AGENTPACK_TEST_SCHEDULER_OFFLINE", "1")
        .args(["gateway", &steps[0].action])
        .output()
        .unwrap();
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
    test.step(4, &foreign);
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
    test.step(5, &test.gateway.replay.home);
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
    test.step(8, &test.gateway.replay.home);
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
    test.step(9, &test.gateway.replay.home);
    assert!(!test.task().exists());
    assert!(!test.node().exists());
    assert!(test.disabled().exists());
    test.finish(0..0);
}

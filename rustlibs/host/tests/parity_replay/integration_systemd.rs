use super::super::{fs, recording, Deserialize, Duration, Replay};
use super::integration_service::Process;
use super::mesh::FakeServer;
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use tiny_http::Response;

const NAME: &str = "TestRustGatewayRegistrationGoParity";
const UNIT: &str = "agentpack-gateway.service";

#[derive(Deserialize)]
struct Recording {
    manager: String,
    login: String,
    actions: Vec<Action>,
    calls: Vec<Vec<String>>,
    unit: String,
}

#[derive(Deserialize)]
struct Action {
    action: String,
    code: i32,
    stdout: String,
    diagnostic: String,
}

struct Systemd {
    replay: Replay,
    recording: Recording,
    unit: PathBuf,
    bin: PathBuf,
    manager_log: PathBuf,
    node_record: PathBuf,
    origin: String,
    lock: Arc<Mutex<File>>,
    stopped: std::sync::mpsc::Receiver<()>,
    _gateway: FakeServer,
}

impl Systemd {
    fn new() -> Self {
        let mut replay = Replay::new();
        let root = replay.root().to_owned();
        let recording = recording::<Recording>(NAME, "go/systemd.json")
            .pop()
            .unwrap();
        replay.home = root.join("home $% 雪'\"");
        let launcher = root.join("agent $% 雪/ap-host");
        fs::create_dir(launcher.parent().unwrap()).unwrap();
        if fs::hard_link(&replay.binary, &launcher).is_err() {
            fs::copy(&replay.binary, &launcher).unwrap();
        }
        replay.binary = launcher;
        let bin = root.join("managers");
        fs::create_dir(&bin).unwrap();
        for (command, script) in [
            ("systemctl", &recording.manager),
            ("loginctl", &recording.login),
        ] {
            let path = bin.join(command);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::os::unix::fs::symlink("/usr/bin/id", bin.join("id")).unwrap();
        let network = replay.home.join("network");
        fs::create_dir_all(&network).unwrap();
        fs::set_permissions(&network, fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&replay.home, fs::Permissions::from_mode(0o700)).unwrap();
        let disabled = network.join("disabled");
        fs::write(&disabled, "").unwrap();
        let lock = Arc::new(Mutex::new(
            OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(network.join("gateway.lock"))
                .unwrap(),
        ));
        let held = lock.clone();
        let node = network.join("node.json");
        let secret = "a".repeat(64);
        let authorization = format!("Bearer {secret}");
        let (stop, stopped) = std::sync::mpsc::channel();
        let (gateway, address) = FakeServer::tcp(move |request| {
            let body = match (request.method().as_str(), request.url()) {
                ("GET", "/healthz") => "{\"ok\":true}\n",
                ("GET", "/api/status") => "{\"claimed\":false}\n",
                ("POST", "/api/node/stop") => {
                    assert!(request
                        .headers()
                        .iter()
                        .any(|header| header.field.equiv("Authorization")
                            && header.value.as_str() == authorization));
                    assert!(
                        disabled.exists(),
                        "stop requested before the disable marker"
                    );
                    fs::remove_file(&node).unwrap();
                    held.lock().unwrap().unlock().unwrap();
                    stop.send(()).unwrap();
                    "{\"stopping\":true}\n"
                }
                _ => panic!(
                    "unexpected gateway probe {} {}",
                    request.method(),
                    request.url()
                ),
            };
            request.respond(Response::from_string(body)).unwrap();
        });
        let node_record = root.join("fixture-node.json");
        fs::write(
            &node_record,
            json!({"address":address,"secret":secret}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&node_record, fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            replay,
            recording,
            unit: root.join("config/systemd/user").join(UNIT),
            bin,
            manager_log: root.join("calls"),
            node_record,
            origin: format!("http://{address}"),
            lock,
            stopped,
            _gateway: gateway,
        }
    }

    fn command(&self, action: &str) -> Command {
        let mut command = self.replay.command();
        command
            .args(["gateway", action])
            .stderr(Stdio::piped())
            .env("XDG_CONFIG_HOME", self.replay.root().join("config"))
            .env("PATH", &self.bin)
            .env("FAKE_SERVICE_CALLS", &self.manager_log)
            .env("FAKE_SERVICE_PID", std::process::id().to_string())
            .env("FAKE_SERVICE_RECORD", &self.node_record);
        command
    }

    fn verify(&self, index: usize, command: Command) {
        let step = &self.recording.actions[index];
        let output = Process::start(command).finish_within(Duration::from_millis(1300));
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(step.code),
            "{}: {error}",
            step.action
        );
        assert!(
            error
                .replace("exit status: ", "exit status ")
                .contains(&step.diagnostic),
            "{}: {error}",
            step.action
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            step.stdout.replace("$ORIGIN", &self.origin)
        );
        let actual: Vec<_> = fs::read_to_string(&self.manager_log)
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim_end().to_owned())
            .collect();
        let id = |arg| {
            String::from_utf8(
                Command::new("/usr/bin/id")
                    .arg(arg)
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim()
            .to_owned()
        };
        let (uid, user) = (id("-u"), id("-un"));
        let expected: Vec<_> = self.recording.calls[index]
            .iter()
            .map(|line| line.replace("$UID", &uid).replace("$USER", &user))
            .collect();
        assert_eq!(actual, expected);
        if self.manager_log.exists() {
            fs::remove_file(&self.manager_log).unwrap();
        }
    }

    fn unit_text(&self) -> String {
        let quote = |path: &std::path::Path| {
            serde_json::to_string(&path.to_str().unwrap().replace('%', "%%")).unwrap()
        };
        let home = quote(&self.replay.home);
        self.recording
            .unit
            .replace(
                "$EXEC",
                &format!("ExecStart=:{} service run", quote(&self.replay.binary)),
            )
            .replace("$HOME", &home[1..home.len() - 1])
    }

    fn seed_unit(&self, text: &str) {
        fs::create_dir_all(self.unit.parent().unwrap()).unwrap();
        fs::write(&self.unit, text).unwrap();
        fs::set_permissions(&self.unit, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn recorded_integration_systemd_unavailable() {
    let test = Systemd::new();
    let mut command = test.command("install");
    command.env("FAKE_SERVICE_PID", "0");
    test.verify(0, command);
    assert!(!test.unit.exists());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_systemd_install() {
    let test = Systemd::new();
    test.lock.lock().unwrap().try_lock().unwrap();
    test.verify(1, test.command("install"));
    assert!(!test.replay.home.join("network/disabled").exists());
    assert_eq!(fs::read_to_string(&test.unit).unwrap(), test.unit_text());
    assert_eq!(
        fs::metadata(&test.unit).unwrap().permissions().mode() & 0o777,
        0o600
    );
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_systemd_stop() {
    let test = Systemd::new();
    test.seed_unit(&test.unit_text());
    test.lock.lock().unwrap().try_lock().unwrap();
    let node = test.replay.home.join("network/node.json");
    fs::copy(&test.node_record, &node).unwrap();
    test.verify(2, test.command("stop"));
    test.stopped.try_recv().unwrap();
    assert!(!node.exists());
    assert!(test.replay.home.join("network/disabled").exists());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_systemd_start() {
    let test = Systemd::new();
    fs::write(test.replay.home.join("state.db"), "").unwrap();
    test.lock.lock().unwrap().try_lock().unwrap();
    test.verify(3, test.command("start"));
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_systemd_uninstall() {
    let test = Systemd::new();
    test.seed_unit(&test.unit_text());
    let mut refused = test.command("uninstall");
    refused.env("FAKE_SERVICE_FAIL_DISABLE", "1");
    test.verify(4, refused);
    assert_eq!(fs::read_to_string(&test.unit).unwrap(), test.unit_text());
    test.verify(5, test.command("uninstall"));
    assert!(!test.unit.exists());
    test.verify(6, test.command("uninstall"));
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_systemd_refuses_invalid_or_registered_paths() {
    let mut test = Systemd::new();
    let launcher = test.replay.binary.clone();
    test.replay.binary = test.replay.root().join("ap-host'quoted");
    if fs::hard_link(&launcher, &test.replay.binary).is_err() {
        fs::copy(&launcher, &test.replay.binary).unwrap();
    }
    let refusal = |command: Command, diagnostic: &str| {
        let output = Process::start(command).finish_within(Duration::from_millis(1300));
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains(diagnostic));
    };
    refusal(
        test.command("install"),
        "systemd cannot start an executable",
    );
    test.replay.binary = launcher;
    test.seed_unit(&test.unit_text());
    let lock = File::create(test.unit.with_file_name(".agentpack-gateway.lock")).unwrap();
    lock.try_lock().unwrap();
    refusal(
        test.command("uninstall"),
        "lock gateway service registration",
    );
    lock.unlock().unwrap();
    for action in ["install", "uninstall"] {
        let mut command = test.command(action);
        command.env("AGENTPACK_HOME", test.replay.root().join("other"));
        refusal(command, "configured for a different Agentpack home");
    }
    let public = test.unit_text().replacen(
        "Description=Agentpack gateway",
        "Description=Agentpack public gateway",
        1,
    );
    test.seed_unit(&public);
    for action in ["install", "start", "stop", "uninstall"] {
        refusal(test.command(action), "installed by ap deploy");
    }
    assert!(!test.manager_log.exists());
    assert_eq!(fs::read_to_string(&test.unit).unwrap(), public);
    test.replay.check_budget(NAME);
}

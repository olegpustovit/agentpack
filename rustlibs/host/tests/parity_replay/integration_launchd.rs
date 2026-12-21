use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::{managed, Process};
use super::{gateway_db, peer_http, pin_home, sql};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const NAME: &str = "TestRustGatewayLaunchAgentGoParity";
const LABEL: &str = "space.microapps.agentpack.gateway";

#[derive(Deserialize)]
struct Launchd {
    script: String,
    plist: String,
    definition: Value,
}

struct Fixture {
    replay: Replay,
    user: PathBuf,
    managers: PathBuf,
    plist: PathBuf,
    want: Launchd,
}

impl Fixture {
    fn new() -> Option<Self> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        let user = root.join("User home & 雪 <1>");
        replay.home = user.join(".local/share/agentpack");
        let library = pin_home(&replay.home, "db")?;
        let mut db = gateway_db(&replay, &library);
        sql(
            &mut db,
            "UPDATE local_node SET node_id='launchd-parity-node' WHERE id=1",
        );
        drop(db);
        let managers = root.join("managers");
        fs::create_dir(&managers).unwrap();
        let want = recording::<Launchd>(NAME, "go/launchd.json").pop().unwrap();
        let launcher = managers.join("launchctl");
        fs::write(&launcher, &want.script).unwrap();
        fs::set_permissions(launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let executable = root.join("Agent & 雪");
        fs::create_dir(&executable).unwrap();
        let binary = executable.join("ap");
        if fs::hard_link(&replay.binary, &binary).is_err() {
            fs::copy(&replay.binary, &binary).unwrap();
        }
        replay.binary = binary;
        let plist = user
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"));
        Some(Self {
            replay,
            user,
            managers,
            plist,
            want,
        })
    }

    fn command(&self, action: &str) -> Command {
        let mut command = self.replay.command();
        command
            .env("HOME", &self.user)
            .env("USERPROFILE", &self.user)
            .env("XDG_DATA_HOME", self.user.join(".local/share"))
            .env("XDG_CONFIG_HOME", self.user.join("config"))
            .env("PATH", &self.managers)
            .env("FAKE_LAUNCHD", &self.user)
            .env("FAKE_EXEC", &self.replay.binary)
            .env("TS_SOCKET", self.replay.root().join("no-tailscale"))
            .env("AGENTPACK_TEST_ALLOW_DETACHED_GATEWAY", "1")
            .args(["gateway", action]);
        command
    }

    fn run(&self, action: &str, failure: &str) -> String {
        let mut command = self.command(action);
        command.stderr(Stdio::piped());
        let output = Process::start(command).finish_within(Duration::from_secs(3));
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            output.status.success(),
            failure.is_empty(),
            "{action}: {stdout} {stderr}"
        );
        assert!(
            stderr.to_lowercase().contains(failure),
            "{action}: {stderr}"
        );
        stdout
    }

    fn disabled(&self, expected: bool) {
        assert_eq!(self.replay.home.join("network/disabled").exists(), expected);
    }

    fn save_plist(&self) {
        let escape = |value: &std::path::Path| {
            value
                .to_str()
                .unwrap()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let plist = self
            .want
            .plist
            .replace("$PROGRAM", &escape(&self.replay.binary))
            .replace("$HOME", &escape(&self.replay.home));
        fs::create_dir_all(self.plist.parent().unwrap()).unwrap();
        fs::write(&self.plist, plist).unwrap();
        fs::set_permissions(&self.plist, fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn calls(&self, range: std::ops::Range<usize>) {
        let known = recording::<String>(NAME, "go/calls.json");
        let domain = format!("gui/{}", unsafe { nix::libc::getuid() });
        let actual: Vec<_> = fs::read_to_string(self.user.join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with("print "))
            .map(|line| {
                line.replace(self.plist.to_str().unwrap(), "<plist>")
                    .replace(&domain, "$DOMAIN")
            })
            .collect();
        assert_eq!(actual.as_slice(), &known[range]);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let path = self.replay.home.join("network/node.json");
        let node: Option<super::integration_service::Node> = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(node) = node.filter(|node| node.address.ip().is_loopback()) {
            let client = ureq::Agent::new_with_config(
                ureq::Agent::config_builder()
                    .proxy(None)
                    .timeout_global(Some(Duration::from_millis(200)))
                    .build(),
            );
            let _ = client
                .post(format!("http://{}/api/node/stop", node.address))
                .header("Authorization", format!("Bearer {}", node.secret))
                .send_empty();
            let deadline = Instant::now() + Duration::from_secs(1);
            while path.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn recorded_integration_launch_agent_detached() {
    let Some(test) = Fixture::new() else { return };
    fs::write(test.user.join("no-gui"), "").unwrap();
    test.run("install", "launchd gui session unavailable");
    assert!(!test.plist.exists());
    assert!(test
        .run("start", "")
        .contains("UNCLAIMED: run ap gateway claim EMAIL or open the Agentpack app"));
    assert_eq!(test.run("stop", "").trim(), "{\"stopping\":true}");
    assert!(!test.plist.exists());
    test.disabled(true);
    test.calls(0..0);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_install() {
    let Some(test) = Fixture::new() else { return };
    fs::write(test.user.join("retry"), "").unwrap();
    let output = test.run("install", "");
    assert!(
        output.contains("Gateway starts at login")
            && output.contains("UNCLAIMED: run ap gateway claim EMAIL or open the Agentpack app")
    );
    test.disabled(false);
    let plist = Command::new("/usr/bin/plutil")
        .env_clear()
        .envs(
            test.replay
                .command()
                .get_envs()
                .filter_map(|(k, v)| v.map(|v| (k, v))),
        )
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(&test.plist)
        .output()
        .unwrap();
    assert!(plist.status.success());
    assert_eq!(
        fs::metadata(&test.plist).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut definition: Value = serde_json::from_slice(&plist.stdout).unwrap();
    assert_eq!(
        definition["ProgramArguments"],
        json!([test.replay.binary, "service", "run"])
    );
    assert_eq!(
        definition["EnvironmentVariables"],
        json!({"AGENTPACK_HOME":test.replay.home})
    );
    definition["ProgramArguments"] = json!(["ap", "service", "run"]);
    definition["EnvironmentVariables"] = json!({"AGENTPACK_HOME":"home"});
    for key in ["StandardOutPath", "StandardErrorPath"] {
        assert_eq!(
            definition[key],
            json!(test.replay.home.join("network/gateway-service.log"))
        );
        definition[key] = json!("home/network/gateway-service.log");
    }
    assert_eq!(definition, test.want.definition);
    test.calls(0..3);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_installed_stop() {
    let Some(test) = Fixture::new() else { return };
    test.save_plist();
    fs::write(test.user.join("legacy"), "").unwrap();
    let (_server, _node) = managed(&test.replay);
    test.run("stop", "");
    test.disabled(true);
    assert!(!test.user.join("legacy").exists());
    test.calls(3..5);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_uninstall() {
    let Some(test) = Fixture::new() else { return };
    test.save_plist();
    fs::write(test.user.join("legacy"), "").unwrap();
    let (server, _node) = managed(&test.replay);
    test.disabled(false);
    test.run("uninstall", "");
    assert!(server.finish().status.success());
    assert!(!test.plist.exists());
    assert!(!test.user.join("legacy").exists());
    test.disabled(true);
    test.calls(7..8);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_desktop() {
    let Some(test) = Fixture::new() else { return };
    fs::write(test.user.join("desktop"), "").unwrap();
    let cold = test.run("start", "");
    assert!(cold.contains("UNCLAIMED: run ap gateway claim EMAIL or open the Agentpack app"));
    assert_eq!(test.run("start", ""), cold);
    test.calls(8..9);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_desktop_uninstall() {
    let Some(test) = Fixture::new() else { return };
    fs::write(test.user.join("desktop"), "").unwrap();
    test.save_plist();
    fs::write(test.user.join("legacy"), "").unwrap();
    let (_server, node) = managed(&test.replay);
    test.run("uninstall", "");
    assert!(!test.plist.exists());
    assert!(!test.user.join("legacy").exists());
    test.disabled(false);
    let address = node.address;
    assert!(address.ip().is_loopback());
    assert_eq!(
        peer_http("GET", "/healthz", json!({}), "")
            .request(address)
            .status,
        200
    );
    test.calls(9..10);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_uninstall_idempotent() {
    let Some(test) = Fixture::new() else { return };
    let path = test.replay.home.join("network");
    fs::create_dir_all(&path).unwrap();
    fs::write(
        path.join("disabled"),
        "Run agentpack gateway start to enable sharing.\n",
    )
    .unwrap();
    test.run("uninstall", "");
    assert!(!test.plist.exists());
    assert!(!test.user.join("legacy").exists());
    test.disabled(true);
    test.calls(0..0);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_refusals() {
    let Some(test) = Fixture::new() else { return };
    test.save_plist();
    let initial = fs::read(&test.plist).unwrap();
    let foreign = test.user.join("other home");
    let refusal = test
        .command("uninstall")
        .env("AGENTPACK_HOME", &foreign)
        .output()
        .unwrap();
    assert!(!refusal.status.success());
    assert!(String::from_utf8_lossy(&refusal.stderr).contains("different Agentpack home"));
    assert!(!foreign.exists());
    assert_eq!(fs::read(&test.plist).unwrap(), initial);
    fs::remove_file(&test.plist).unwrap();
    fs::write(test.user.join("legacy"), "").unwrap();
    test.run("install", "cannot verify the home");
    assert!(!test.plist.exists());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_desktop_refusals() {
    let Some(test) = Fixture::new() else {
        return;
    };
    fs::write(test.user.join("desktop"), "").unwrap();
    test.run("install", "use its menu");
    test.run("uninstall", "use its menu");
    test.calls(0..0);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_launch_agent_desktop_stop() {
    let Some(test) = Fixture::new() else {
        return;
    };
    fs::write(test.user.join("desktop"), "").unwrap();
    test.run("start", "");
    test.run("stop", "");
    test.disabled(true);
    test.calls(8..9);
    test.replay.check_budget(NAME);
}

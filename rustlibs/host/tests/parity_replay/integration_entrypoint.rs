use super::super::{fs, recording, Deserialize, Duration, Instant, Replay};
use super::integration_service::{managed, node, Node, Process};
use super::{gateway_db, peer_http, pin_home, sql};
use serde_json::{json, Value};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const NAME: &str = "TestRustGatewayEntrypointGoParity";

#[derive(Deserialize)]
struct Entrypoint {
    opener: String,
    missing: String,
    claim: String,
    unclaimed: String,
    terminal: String,
    restart: String,
    claimed: String,
}

struct Fixture {
    replay: Replay,
    bin: PathBuf,
    marker: PathBuf,
    want: Entrypoint,
}

impl Fixture {
    fn new() -> Self {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("gateway-state");
        let binary = root.join("ap");
        if fs::hard_link(&replay.binary, &binary).is_err() {
            fs::copy(&replay.binary, &binary).unwrap();
        }
        replay.binary = binary;
        let bin = root.join("bin");
        fs::create_dir(&bin).unwrap();
        let marker = root.join("browser");
        let want = recording::<Entrypoint>(NAME, "go/entrypoint.json")
            .pop()
            .unwrap();
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "agentpack-app"
        };
        for (command, source) in [
            ("systemctl", "#!/bin/sh\nexit 1\n"),
            ("launchctl", "#!/bin/sh\nexit 1\n"),
            (opener, want.opener.as_str()),
        ] {
            let path = bin.join(command);
            fs::write(&path, source).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self {
            replay,
            bin,
            marker,
            want,
        }
    }

    fn seed(&self, claimed: bool) -> bool {
        let Some(library) = pin_home(&self.replay.home, "db") else {
            return false;
        };
        let mut db = gateway_db(&self.replay, &library);
        sql(
            &mut db,
            r#"INSERT INTO local_node(id,node_id) VALUES (1,'entrypoint-fixture-rust') ON CONFLICT(id) DO UPDATE SET node_id=excluded.node_id;
        INSERT INTO node_settings(node_id,key,value) VALUES ('entrypoint-fixture-rust','sharing','{"enabled":false}')"#,
        );
        if claimed {
            sql(&mut db,"INSERT INTO users(email,role,incarnation) VALUES ('entrypoint@example.com','owner','entrypoint-fixture-owner')");
        }
        true
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.replay.command();
        command
            .args(args)
            .env("PATH", &self.bin)
            .env("SHELL", "/bin/sh")
            .env("ENTRYPOINT_BROWSER", &self.marker)
            .env(
                "ENTRYPOINT_BROWSER_READY",
                self.marker.with_extension("ready"),
            )
            .env("ENTRYPOINT_FIXTURE_SECRET", "synthetic-only")
            .env("AGENTPACK_SHARED_ENV", "ENTRYPOINT_FIXTURE_SECRET")
            .env("TS_SOCKET", self.replay.root().join("no-tailscale"));
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut command = self.command(args);
        if args.is_empty() {
            return command.output().unwrap();
        }
        command.stderr(Stdio::piped());
        Process::start(command).finish_within(Duration::from_millis(1700))
    }

    fn output(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn terminal(&self, inside: bool) -> String {
        let pty = nix::pty::openpty(None, None).unwrap();
        let (mut master, slave) = (fs::File::from(pty.master), fs::File::from(pty.slave));
        let mut command = self.command(&[]);
        command
            .env("AGENTPACK_SESSION", if inside { "1" } else { "" })
            .stdin(slave.try_clone().unwrap())
            .stdout(slave)
            .stderr(Stdio::piped())
            .process_group(0);
        let process = Process(Some(command.spawn().unwrap()));
        drop(command);
        let bytes = std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let mut bytes = Vec::new();
                if let Err(error) = master.read_to_end(&mut bytes) {
                    assert_eq!(error.raw_os_error(), Some(nix::libc::EIO));
                }
                bytes
            });
            let output = process.finish_within(Duration::from_millis(1300));
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            reader.join().unwrap()
        });
        String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let record = self.replay.home.join("network/node.json");
        let info: Option<Node> = fs::read(&record)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if let Some(node) = info.filter(|node| node.address.ip().is_loopback()) {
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
            let deadline = Instant::now() + Duration::from_millis(400);
            while record.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn recorded_integration_gateway_entrypoint_empty() {
    let test = Fixture::new();
    assert!(test.output(&[]).to_lowercase().contains("usage"));
    assert!(!test.replay.home.exists());
    let missing = test.run(&["gateway", "status"]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(missing.stdout, test.want.missing.as_bytes());
    let version = test.output(&["--version"]);
    assert!(version.starts_with("agentpack "));
    assert_eq!(version.split_whitespace().count(), 2);
    assert_eq!(test.output(&["-V"]), version);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_gateway_entrypoint_concurrent_start() {
    let test = Fixture::new();
    if !test.seed(false) {
        return;
    }
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| test.output(&["gateway", "start"]));
        let b = test.output(&["gateway", "start"]);
        (a.join().unwrap(), b)
    });
    let node = node(&test.replay.home);
    let origin = format!("http://{}", node.address);
    assert_eq!(a, b);
    assert_eq!(a.replace(&origin, "$ORIGIN"), test.want.claim);
    assert!(!test.marker.exists());
    let status = test.output(&["gateway", "status"]);
    assert_eq!(status.replace(&origin, "$ORIGIN"), test.want.unclaimed);
    let identity = peer_http(
        "GET",
        "/api/identity",
        json!({"Authorization":format!("Bearer {}", node.secret)}),
        "",
    )
    .request(node.address);
    let identity: Value = serde_json::from_slice(&identity.body).unwrap();
    assert_eq!(
        test.output(&["--version"]),
        format!(
            "agentpack {}\n",
            identity["node"]["version"].as_str().unwrap()
        )
    );
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_gateway_entrypoint_app() {
    let test = Fixture::new();
    if !test.seed(false) {
        return;
    }
    let (_server, first) = managed(&test.replay);
    let origin = format!("http://{}", first.address);
    assert_eq!(
        test.terminal(false).replace(&origin, "$ORIGIN"),
        test.want.terminal
    );
    let deadline = Instant::now() + Duration::from_millis(450);
    while !test.marker.with_extension("ready").exists() {
        assert!(Instant::now() < deadline, "Agentpack app did not run");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        fs::read_to_string(&test.marker).unwrap(),
        if cfg!(target_os = "macos") {
            "-b space.microapps.agentpack|\n"
        } else {
            "|\n"
        }
    );
    let next = node(&test.replay.home);
    assert_eq!(next.address, first.address);
    assert_eq!(next.secret, first.secret);
    fs::remove_file(&test.marker).unwrap();
    assert_eq!(
        test.terminal(true).replace(&origin, "$ORIGIN"),
        test.want.terminal
    );
    assert!(!test.marker.exists());
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "agentpack-app"
    };
    fs::remove_file(test.bin.join(opener)).unwrap();
    assert_eq!(
        test.terminal(false).replace(&origin, "$ORIGIN"),
        format!(
            "{}Install the Agentpack app, or run ap gateway claim EMAIL\n",
            test.want.terminal
        )
    );
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_gateway_entrypoint_reenable() {
    let test = Fixture::new();
    if !test.seed(true) {
        return;
    }
    let network = test.replay.home.join("network");
    fs::create_dir(&network).unwrap();
    let disabled = network.join("disabled");
    fs::write(
        &disabled,
        "Run agentpack gateway start to enable sharing.\n",
    )
    .unwrap();
    assert_eq!(test.output(&["gateway", "start"]), "");
    assert!(!disabled.exists());
    test.output(&["gateway", "stop"]);
    assert!(disabled.exists());
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_gateway_entrypoint_restart() {
    let test = Fixture::new();
    if !test.seed(true) {
        return;
    }
    let (_server, first) = managed(&test.replay);
    assert_eq!(test.output(&["gateway", "restart"]), test.want.restart);
    let deadline = Instant::now() + Duration::from_millis(1250);
    let path = test.replay.home.join("network/node.json");
    loop {
        if let Some(next) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Node>(&bytes).ok())
        {
            if next.secret != first.secret {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "gateway restart did not replace listener"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(test.output(&["gateway", "status"]), test.want.claimed);
    test.replay.check_budget(NAME);
}

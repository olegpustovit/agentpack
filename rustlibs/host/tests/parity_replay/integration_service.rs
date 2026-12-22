use super::super::{fs, recording, Deserialize, Duration, Instant, Observation, Replay};
use super::mesh::FakeServer;
use super::{gateway_db, peer_http, pin_home, seed_mesh_owner};
use serde_json::json;
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use tiny_http::Response;

const SERVICE: &str = "TestRustGatewayServiceGoParity";
const DISABLED: &str = "Run agentpack gateway start to enable sharing.\n";

fn command(replay: &Replay) -> Command {
    let mut command = replay.command();
    command.env("TS_SOCKET", replay.root().join("no-tailscale"));
    command
}

fn run(name: &str, replay: &Replay, step: &Observation) {
    let mut command = command(replay);
    command.args(&step.args);
    step.check(name, command);
}

#[derive(Deserialize)]
pub(super) struct Node {
    pub(super) address: SocketAddr,
    pub(super) secret: String,
}

pub(super) fn node(home: &Path) -> Node {
    let path = home.join("network/node.json");
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Ok(bytes) = fs::read(&path) {
            return serde_json::from_slice(&bytes).unwrap();
        }
        assert!(Instant::now() < deadline, "node record was never published");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) struct Process(pub(super) Option<Child>);

impl Process {
    pub(super) fn start(mut command: Command) -> Self {
        command.stdout(Stdio::piped()).process_group(0);
        Self(Some(command.spawn().unwrap()))
    }

    pub(super) fn signal(&self, signal: nix::sys::signal::Signal) {
        let id = self.0.as_ref().unwrap().id();
        let pid = nix::unistd::Pid::from_raw(i32::try_from(id).unwrap());
        nix::sys::signal::kill(pid, signal).unwrap();
    }

    pub(super) fn stderr(&mut self) -> std::process::ChildStderr {
        self.0.as_mut().unwrap().stderr.take().unwrap()
    }

    pub(super) fn finish(self) -> Output {
        self.finish_within(Duration::from_secs(1))
    }

    pub(super) fn finish_within(mut self, timeout: Duration) -> Output {
        let deadline = Instant::now() + timeout;
        while self.0.as_mut().unwrap().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "service process failed to exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        self.0.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let group = nix::unistd::Pid::from_raw(i32::try_from(child.id()).unwrap());
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
            let _ = child.wait();
        }
    }
}

#[test]
fn recorded_integration_gateway_service_discovery() {
    let replay = Replay::new();
    let commands = recording::<Observation>(SERVICE, "go/commands.json");
    run(SERVICE, &replay, &commands[0]);
    assert!(!replay.home.exists());
    let network = replay.home.join("network");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&network)
        .unwrap();
    fs::write(network.join("disabled"), DISABLED).unwrap();
    for step in &commands[1..3] {
        run(SERVICE, &replay, step);
    }
    for file in ["state.db", "network/gateway.lock", "network/node.json"] {
        assert!(!replay.home.join(file).exists());
    }
    for step in &commands[3..6] {
        run(SERVICE, &replay, step);
    }
    let (redirect, address) = FakeServer::tcp(|request| {
        assert_eq!(request.url(), "/healthz");
        request
            .respond(
                Response::empty(302)
                    .with_header(tiny_http::Header::from_bytes("Location", "/ready").unwrap()),
            )
            .unwrap();
    });
    let path = network.join("node.json");
    for (address, step) in [
        "127.0.0.1:0",
        "127.0.0.1:http",
        "192.0.2.1:7420",
        &address.to_string(),
    ]
    .into_iter()
    .zip(&commands[6..10])
    {
        fs::write(
            &path,
            json!({"address":address,"secret":"a".repeat(64)}).to_string(),
        )
        .unwrap();
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        run(SERVICE, &replay, step);
    }
    drop(redirect);
    replay.check_budget(SERVICE);
}

#[test]
fn recorded_integration_gateway_service_run() {
    let replay = Replay::new();
    let Some(library) = pin_home(&replay.home, "db") else {
        return;
    };
    let mut db = gateway_db(&replay, &library);
    seed_mesh_owner(&mut db);
    let mut commands = recording::<Observation>(SERVICE, "go/commands.json");
    let mut start = command(&replay);
    start.args(["service", "run"]);
    let process = Process::start(start);
    let record = node(&replay.home);
    commands[10].stdout = commands[10]
        .stdout
        .replace("$ORIGIN", &format!("http://{}", record.address));
    run(SERVICE, &replay, &commands[10]);

    let mut other = command(&replay);
    other
        .env("AGENTPACK_HOME", replay.root().join("another-home"))
        .args(&commands[0].args);
    commands[0].check(SERVICE, other);
    let stop = peer_http(
        "POST",
        "/api/node/stop",
        json!({"Authorization":format!("Bearer {}", record.secret)}),
        "",
    )
    .request(record.address);
    assert_eq!(stop.status, 200);
    let output = process.finish();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    for step in &commands[11..] {
        run(SERVICE, &replay, step);
    }
    replay.check_budget(SERVICE);
}

const LIFECYCLE: &str = "TestRustGatewayLifecycleGoParity";
const STOP: &str = "/api/node/stop";
const STOPPING: &str = "{\"stopping\":true}\n";

#[derive(Deserialize)]
struct IdentityCall {
    method: String,
    path: String,
    cookie: String,
    bearer: bool,
    origin: bool,
    conditional: bool,
    member_bound: bool,
    status: u16,
    body: serde_json::Value,
    has_etag: bool,
}

pub(super) fn managed(replay: &Replay) -> (Process, Node) {
    let mut serve = command(replay);
    serve.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
    let process = Process::start(serve);
    let record = node(&replay.home);
    (process, record)
}

fn lifecycle_db(replay: &Replay) -> Option<super::super::libraries::Handle> {
    use sha2::{Digest, Sha256};
    let library = pin_home(&replay.home, "db")?;
    let mut db = gateway_db(replay, &library);
    super::sql(&mut db, "UPDATE local_node SET node_id='fixture-stable-node' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','fixture-stable-node');");
    for role in ["owner", "member"] {
        let token = Sha256::digest(role)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        super::sql(&mut db, &format!("INSERT INTO users(email,role,incarnation) VALUES ('{role}@example.com','{role}','{role}-fixture'); INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES (x'{token}','{role}@example.com',1,9000000000000);"));
    }
    Some(db)
}

fn stop_browser(record: &Node) {
    let reply = peer_http(
        "POST",
        STOP,
        json!({"Cookie":"agentpack_session=owner","Origin":"$ORIGIN"}),
        "",
    )
    .request(record.address);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, STOPPING.as_bytes());
}

fn gone(replay: &Replay, process: Process) {
    assert!(process.finish().status.success());
    assert!(!replay.home.join("network/node.json").exists());
}

#[test]
fn recorded_integration_gateway_lifecycle_identity() {
    let replay = Replay::new();
    let Some(mut db) = lifecycle_db(&replay) else {
        return;
    };
    let (process, record) = managed(&replay);
    let mut tag = String::new();
    for want in recording::<IdentityCall>(LIFECYCLE, "identity.json") {
        let mut headers = json!({});
        if !want.cookie.is_empty() {
            headers["Cookie"] = json!(format!("agentpack_session={}", want.cookie));
        }
        if want.bearer {
            headers["Authorization"] = json!(format!("Bearer {}", record.secret));
        }
        if want.origin {
            headers["Origin"] = json!("$ORIGIN");
        }
        if want.conditional {
            headers["If-None-Match"] = json!(tag);
        }
        if want.member_bound {
            super::sql(
                &mut db,
                "UPDATE local_node SET account_email='member@example.com' WHERE id=1",
            );
        }
        let reply = peer_http(&want.method, &want.path, headers, "").request(record.address);
        assert_eq!(reply.status, want.status, "{} {}", want.method, want.path);
        if want.member_bound {
            super::sql(&mut db, "UPDATE local_node SET account_email='' WHERE id=1");
        }
        if let Some(expected) = want.body.as_str() {
            assert_eq!(reply.body, expected.as_bytes());
        } else {
            let mut identity: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
            let who = &mut identity["node"];
            assert!(!who["version"].as_str().unwrap().is_empty());
            assert_eq!(
                who["name"],
                json!(hostname::get().unwrap().to_string_lossy())
            );
            assert_eq!(
                who["os"],
                if cfg!(target_os = "macos") {
                    "darwin"
                } else {
                    "linux"
                }
            );
            who["name"] = json!("$HOSTNAME");
            who["os"] = json!("$OS");
            who["version"] = json!("$VERSION");
            assert_eq!(identity, want.body);
            tag = reply.header("etag").to_owned();
            assert_eq!(!tag.is_empty(), want.has_etag);
        }
    }
    for headers in [
        json!({"Host":"evil.example"}),
        json!({"X-Forwarded-Host":"proxy.example"}),
    ] {
        let mut headers = headers;
        headers["Authorization"] = json!(format!("Bearer {}", record.secret));
        let reply = peer_http("POST", STOP, headers, "").request(record.address);
        assert_eq!(reply.status, 403);
        assert_eq!(reply.body, b"unrecognized gateway host\n");
    }
    stop_browser(&record);
    gone(&replay, process);
    assert_eq!(
        fs::read_to_string(replay.home.join("network/disabled")).unwrap(),
        recording::<String>(LIFECYCLE, "disabled.json")[0]
    );
    replay.check_budget(LIFECYCLE);
}

#[test]
fn recorded_integration_gateway_lifecycle_restart() {
    let replay = Replay::new();
    let Some(_) = lifecycle_db(&replay) else {
        return;
    };
    let (process, first) = managed(&replay);
    stop_browser(&first);
    gone(&replay, process);
    let (process, second) = managed(&replay);
    assert_ne!(first.secret, second.secret);
    assert_eq!(first.address, second.address, "apps keep the saved address across a restart");
    let reply = peer_http(
        "GET",
        "/api/identity",
        json!({"Authorization":format!("Bearer {}", second.secret)}),
        "",
    )
    .request(second.address);
    assert_eq!(reply.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(body["node"]["id"], "fixture-stable-node");
    let reply = peer_http(
        "GET",
        "/api/identity",
        json!({"Authorization":format!("Bearer {}", first.secret)}),
        "",
    )
    .request(second.address);
    assert_eq!(reply.status, 401);
    let reply = peer_http(
        "POST",
        STOP,
        json!({"Authorization":format!("Bearer {}", second.secret)}),
        "",
    )
    .request(second.address);
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, STOPPING.as_bytes());
    gone(&replay, process);
    replay.check_budget(LIFECYCLE);
}

#[test]
fn recorded_integration_gateway_lifecycle_signal() {
    let replay = Replay::new();
    let Some(_) = lifecycle_db(&replay) else {
        return;
    };
    let (process, _) = managed(&replay);
    let pid = nix::unistd::Pid::from_raw(i32::try_from(process.0.as_ref().unwrap().id()).unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();
    gone(&replay, process);
    assert!(!replay.home.join("network/disabled").exists());
    replay.check_budget(LIFECYCLE);
}

#[test]
fn recorded_integration_gateway_lifecycle_lock_and_client() {
    let replay = Replay::new();
    let Some(_) = lifecycle_db(&replay) else {
        return;
    };
    let network = replay.home.join("network");
    fs::DirBuilder::new().mode(0o700).create(&network).unwrap();
    let lock = fs::File::create(network.join("gateway.lock")).unwrap();
    lock.try_lock().unwrap();
    let lock = std::sync::Mutex::new(Some(lock));
    let secret = "a".repeat(64);
    let authorization = format!("Bearer {secret}");
    let (peer, remote) = FakeServer::tcp(move |request| {
        assert_eq!(request.method().as_str(), "POST");
        assert_eq!(request.url(), STOP);
        assert!(request
            .headers()
            .iter()
            .any(|header| header.field.equiv("Authorization")
                && header.value.as_str() == authorization));
        drop(lock.lock().unwrap().take());
        request.respond(Response::from_string(STOPPING)).unwrap();
    });
    let path = network.join("node.json");
    let contents = json!({"address":remote.to_string(),"secret":secret}).to_string();
    fs::write(&path, &contents).unwrap();
    for (listen, want) in [
        ("0.0.0.0:0", "requires 127.0.0.1"),
        ("127.0.0.1:0", "gateway already running"),
    ] {
        let fail = command(&replay)
            .args(["gateway", "serve", "--listen", listen])
            .output()
            .unwrap();
        assert!(!fail.status.success());
        assert!(String::from_utf8_lossy(&fail.stderr).contains(want));
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
    }
    let output = command(&replay).args(["gateway", "stop"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, STOPPING.as_bytes());
    let fail = command(&replay).args(["gateway", "stop"]).output().unwrap();
    assert!(!fail.status.success());
    assert!(String::from_utf8_lossy(&fail.stderr).contains("gateway is stopped"));
    drop(peer);
    replay.check_budget(LIFECYCLE);
}

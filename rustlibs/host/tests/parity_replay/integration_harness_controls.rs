use super::super::{
    Deserialize, Duration, Instant, Replay, fs,
    http::{HttpReply, Server, announce},
    recording,
};
use super::integration_staging::unpack;
use super::{db_value, gateway_db, open_db, peer_http, pin_home, serve, sql};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
};

const NAME: &str = "TestRustGatewayClaudeLaunchHarnessesGoParity";
const THREAD: &str = "01a00000-0000-7000-8000-000000000001";
const PROMPT: &str = r#"{"text":"fixture prompt"}"#;

#[derive(Deserialize)]
struct Control {
    #[serde(default)]
    method: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    input: String,
    #[serde(default)]
    status: u16,
    #[serde(default)]
    event: String,
    #[serde(default)]
    fields: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    produces: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct WorkerRecord {
    address: SocketAddr,
    secret: String,
    pid: u32,
}

struct Worker {
    process: Server,
    id: String,
    record: WorkerRecord,
}

impl Worker {
    fn request(&self, method: &str, path: &str, input: &str) -> HttpReply {
        let mut headers = json!({"Authorization":format!("Bearer {}",self.record.secret), "Content-Type":"application/json"});
        match path {
            "/restart?when=idle" => headers["Idempotency-Key"] = "wp06-deferred-restart".into(),
            "/restart" => headers["Idempotency-Key"] = "wp06-renew-agent-operation".into(),
            _ => {}
        }
        peer_http(method, path, headers, input).request(self.record.address)
    }

    fn page(&self, after: u64) -> Vec<Value> {
        let reply = self.request("GET", &format!("/conversation?since={after}"), "");
        assert_eq!(reply.status, 200);
        String::from_utf8(reply.body)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn stop(self) {
        assert_eq!(self.request("POST", "/stop", "").status, 200);
        drop(self);
    }
}

struct Harness {
    replay: Replay,
    root: PathBuf,
    db: PathBuf,
    target: &'static str,
    fake: PathBuf,
    home: PathBuf,
}

impl Harness {
    fn new(target: &'static str) -> Option<Self> {
        let mut replay = Replay::new();
        let root = replay.root().canonicalize().unwrap();
        replay.home = root.join("gateway");
        let db = pin_home(&replay.home, "db")?;
        pin_home(&replay.home, "pm")?;
        pin_home(&replay.home, &format!("harness_{target}"))?;
        let mut state = gateway_db(&replay, &db);
        let password: String = Sha256::digest(b"owner")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        sql(
            &mut state,
            &format!(
                r#"UPDATE local_node SET node_id='fixture-cancel-node',account_email='owner@example.com' WHERE id=1;
            INSERT INTO users(email,role,incarnation) VALUES ('owner@example.com','owner','owner-fixture');
            INSERT INTO auth_sessions(token_hash,email,created_at,expires_at) VALUES(x'{password}','owner@example.com',1,9000000000000);
            INSERT INTO node_settings(node_id,key,value) VALUES ('fixture-cancel-node','sharing','{{"enabled":false}}');"#
            ),
        );
        drop(state);
        unpack(&replay.home, &recording(NAME, "adapters.json"));
        let fake = root.join("fixture");
        fs::write(&fake, &recording::<String>(NAME, "adapter.json")[0]).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&fake, root.join("node")).unwrap();
        symlink("/usr/bin/sed", root.join("sed")).unwrap();
        let home = root.join("HOME");
        for path in [home.join(".grok"), replay.home.join("shared/grok")] {
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            let file = path.join("auth.json");
            fs::write(&file, "{}").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
        Some(Self {
            replay,
            root,
            db,
            target,
            fake,
            home,
        })
    }

    fn command(&self) -> Command {
        let mut command = self.replay.command();
        command
            .env("PATH", &self.root)
            .env("TS_SOCKET", self.root.join("no-tailscale"))
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("GROK_HOME", self.home.join(".grok"))
            .env("CODEX_CONFIG", json!({"sqlite_home":self.root}).to_string())
            .env("WP06_HARNESS", self.target);
        for key in [
            "OPENCODE_PATH",
            "OMP_PATH",
            "CURSOR_AGENT_PATH",
            "GROK_PATH",
            "AGY_PATH",
            "CODEX_PATH",
            "CLAUDE_CODE_PATH",
        ] {
            command.env(key, &self.fake);
        }
        command
    }

    fn gateway(&self) -> (Server, SocketAddr) {
        let mut command = self.command();
        command.args(["gateway", "serve", "--listen", "127.0.0.1:0"]);
        serve(command)
    }

    fn process(&self, resume: Option<&str>) -> Worker {
        let mut session = json!({"harness":self.target,"transport":"acp","directory":self.root,
            "started_by":{"kind":"browser","node":"fixture-cancel-node","user":"owner@example.com","incarnation":"owner-fixture"}});
        if let Some(id) = resume {
            session["id"] = id.into();
            session["conversation_state"] = "starting".into();
            session["agent_session_id"] = THREAD.into();
        }
        let launch =
            json!({"program":self.fake,"directory":self.root,"transport":"acp","session":session});
        let mut command = self.command();
        command.arg("session-worker");
        let (process, id) = announce(command, Some(launch.to_string().as_bytes()));
        let id = id.trim().to_owned();
        let record = self
            .replay
            .home
            .join("network/sessions")
            .join(&id)
            .join("worker.json");
        let record = self.wait(|| {
            fs::read(&record)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<WorkerRecord>(&bytes).ok())
        });
        Worker {
            process,
            id,
            record,
        }
    }

    fn wait<T>(&self, mut step: impl FnMut() -> Option<T>) -> T {
        let deadline = self.replay.started + Duration::from_millis(1850);
        loop {
            if let Some(value) = step() {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "worker {} missed fixture event",
                self.target
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn first_turn(&self, address: SocketAddr, worker: &Worker) {
        let reply = peer_http("POST", &format!("/api/sessions/{}/conversation/prompt", worker.id),
            json!({"Cookie":"agentpack_session=owner","Origin":"$ORIGIN", "Content-Type":"application/json"}), PROMPT).request(address);
        assert_eq!(reply.status, 200);
        let observed = self.wait(|| {
            let mut observed = Vec::new();
            for event in worker.page(0) {
                let kind = event["kind"].as_str().unwrap();
                let body = &event["payload"];
                match kind {
                    "prompt" | "agent_message_chunk" => {
                        observed.push(format!("{kind} {}", body["text"]["text"].as_str().unwrap()))
                    }
                    "turn_end" => {
                        observed.push(body["stopReason"].as_str().unwrap().to_owned());
                        return Some(observed);
                    }
                    _ => {}
                }
            }
            None
        });
        assert_eq!(
            observed,
            recording::<String>(NAME, &format!("{}/turn.json", self.target))
        );
    }

    fn check_stage(&self, worker: &Worker) {
        let file = self
            .replay
            .home
            .join("network/sessions")
            .join(&worker.id)
            .join("environment");
        let value: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert!(!value["stamp"].as_str().unwrap().is_empty());
        let binary = self.replay.binary.file_name().unwrap().to_str().unwrap();
        assert!(value["binary"].as_str().unwrap().contains(binary));
        let hash: String = Sha256::digest(b"")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(value["digest"], hash);
        if matches!(self.target, "codex" | "grok" | "cursor") {
            let path = PathBuf::from(
                fs::read_to_string(self.root.join(format!("staged-{}", self.target))).unwrap(),
            );
            assert!(path.is_absolute() && path != self.home);
            let native = self.home.join(format!(".{}", self.target));
            let shared: &[&str] = match self.target {
                "codex" => &[
                    "sessions",
                    "history.jsonl",
                    "archived_sessions",
                    "thread-writer-locks",
                ],
                "grok" => &["sessions"],
                _ => &[],
            };
            for file in shared {
                let a = fs::metadata(path.join(file)).unwrap();
                let b = fs::metadata(native.join(file)).unwrap();
                assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));
            }
        }
    }

    fn controls(&self, worker: &Worker, steps: impl IntoIterator<Item = Control>) {
        let mut through = 0;
        let mut names = Vec::<(String, String)>::new();
        for step in steps {
            let mut value = if step.event.is_empty() {
                let expand = |text: &str| {
                    names
                        .iter()
                        .rev()
                        .fold(text.to_owned(), |text, (key, value)| {
                            text.replace(key, value)
                        })
                };
                let input = expand(&step.input);
                let path = expand(&step.path);
                let reply = self.wait(|| {
                    let reply = worker.request(&step.method, &path, &input);
                    if path.ends_with("/revert")
                        && reply.status == 409
                        && String::from_utf8_lossy(&reply.body).trim() == "a turn is running"
                    {
                        None
                    } else {
                        Some(reply)
                    }
                });
                assert_eq!(
                    reply.status,
                    step.status,
                    "{} {}: {}",
                    step.method,
                    step.path,
                    String::from_utf8_lossy(&reply.body)
                );
                if path.ends_with("/revert") {
                    assert_eq!(
                        fs::read_to_string(self.root.join("wp06-edit")).unwrap(),
                        "original"
                    );
                }
                serde_json::from_slice::<Value>(&reply.body).unwrap_or_default()
            } else {
                self.wait(|| {
                    for event in worker.page(through) {
                        through = event["seq"].as_u64().unwrap();
                        if event["kind"] == step.event {
                            return Some(event["payload"].clone());
                        }
                    }
                    None
                })
            };
            if step.fields.contains_key("model") {
                value["model"] = value["configOptions"][0]["currentValue"].clone();
            }
            for (field, expected) in &step.fields {
                assert_eq!(
                    &value[field], expected,
                    "{} {} field {field}",
                    step.path, step.event
                );
            }
            for (field, symbol) in step.produces {
                let actual = value[&field].as_str().unwrap();
                assert!(!actual.is_empty());
                names.push((symbol, actual.to_owned()));
            }
        }
    }
}

fn launch(target: &'static str) {
    let Some(test) = Harness::new(target) else {
        return;
    };
    let (server, address) = test.gateway();
    let worker = test.process(None);
    test.first_turn(address, &worker);
    test.check_stage(&worker);
    if target == "codex" {
        assert!(
            worker
                .page(0)
                .iter()
                .any(|e| e["kind"] == "retry_status" && e["payload"]["title"] == "Rate limited")
        );
    }
    worker.stop();
    drop(server);
    test.replay.check_budget(NAME);
}

fn replay_controls(target: &'static str, fixture: &str) {
    let Some(test) = Harness::new(target) else {
        return;
    };
    let (server, address) = test.gateway();
    let worker = test.process(None);
    test.first_turn(address, &worker);
    test.controls(
        &worker,
        recording(NAME, &format!("{target}/{fixture}.json")),
    );
    worker.stop();
    drop(server);
    test.replay.check_budget(NAME);
}

macro_rules! launch_cases {
    ($($name:ident:$target:literal),+ $(,)?) => { $(#[test] fn $name() { launch($target); })+ };
}
launch_cases!(
    recorded_integration_harness_claude:"claude", recorded_integration_harness_codex:"codex",
    recorded_integration_harness_opencode:"opencode", recorded_integration_harness_cursor:"cursor",
    recorded_integration_harness_omps:"omp", recorded_integration_harness_grok:"grok", recorded_integration_harness_agy:"agy",
);

#[test]
fn recorded_integration_harness_controls_agy() {
    replay_controls("agy", "go-controls");
}
#[test]
fn recorded_integration_harness_controls_claude() {
    replay_controls("claude", "rust-controls");
}
#[test]
fn recorded_integration_harness_controls_cursor() {
    replay_controls("cursor", "rust-controls");
}
#[test]
fn recorded_integration_harness_controls_opencode_replay() {
    replay_controls("opencode", "go-controls");
}
#[test]
fn recorded_integration_harness_controls_opencode_restart() {
    replay_controls("opencode", "restart-controls");
}

#[test]
fn recorded_integration_harness_codex_recovery() {
    let Some(test) = Harness::new("codex") else {
        return;
    };
    let (server, address) = test.gateway();
    let worker = test.process(None);
    test.first_turn(address, &worker);
    let sessions = test.home.join(".codex/sessions/2026/12/17");
    fs::create_dir_all(&sessions).unwrap();
    let name = format!("rollout-fixture-{THREAD}.jsonl");
    let file = sessions.join(&name);
    let large = "a".repeat((1 << 20) + 1);
    let original = format!(
        r#"{{"type":"response_item","payload":{{"type":"function_call","arguments":"{large}","id":"unchanged"}}}}
{{"type":"compacted","payload":{{"replacement_history":[{{"type":"custom_tool_call","input":"{large}"}},{{"type":"function_call_output","output":"{large}"}}]}}}}
"#
    );
    fs::write(&file, &original).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let mut state = open_db(&test.db, &test.root.join("state_5.sqlite"));
    sql(
        &mut state,
        &format!(
            "CREATE TABLE threads(id TEXT,rollout_path TEXT); INSERT INTO threads VALUES ('{THREAD}','/gone/sessions/2026/12/17/{name}');"
        ),
    );
    let mut projection = open_db(&test.db, &test.root.join("thread_history_1.sqlite"));
    sql(&mut projection, &format!("CREATE TABLE thread_items(thread_id TEXT);
        CREATE TABLE thread_realtime_items(thread_id TEXT); CREATE TABLE thread_turns(thread_id TEXT);
        CREATE TABLE thread_history_projection_state(thread_id TEXT,next_rollout_byte_offset INTEGER);
        INSERT INTO thread_history_projection_state VALUES ('{THREAD}',1),('other',2);"));
    assert_eq!(
        worker
            .request(
                "POST",
                "/conversation/prompt",
                r#"{"text":"crash this adapter"}"#
            )
            .status,
        200
    );
    test.wait(|| {
        worker
            .page(0)
            .iter()
            .any(|e| {
                e.to_string()
                    .contains("Recovered Codex conversation history")
            })
            .then_some(())
    });
    let after = fs::read_to_string(&file).unwrap();
    assert_eq!(after.len(), original.len());
    assert_eq!(after.matches("Oversized tool input").count(), 2);
    assert_eq!(after.matches(large.as_str()).count(), 1);
    assert_eq!(after.find("unchanged"), original.find("unchanged"));
    let backups = fs::read_dir(sessions)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            let basename = entry.file_name();
            let basename = basename.to_str().unwrap();
            basename.starts_with(&name) && basename.ends_with(".jsonl-backup")
        })
        .collect::<Vec<_>>();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), original);
    assert_eq!(
        db_value(&mut state, "SELECT json_quote(rollout_path) FROM threads"),
        file.to_str().unwrap()
    );
    assert_eq!(
        db_value(
            &mut projection,
            "SELECT json_quote(group_concat(thread_id)) FROM thread_history_projection_state"
        ),
        "other"
    );
    worker.stop();
    drop(server);
    test.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_harness_cursor_dead_worker() {
    let Some(test) = Harness::new("cursor") else {
        return;
    };
    let (server, address) = test.gateway();
    let worker = test.process(None);
    test.first_turn(address, &worker);
    assert_eq!(
        worker
            .request(
                "POST",
                "/conversation/prompt",
                r#"{"text":"hold this prompt"}"#
            )
            .status,
        200
    );
    let mut db = open_db(&test.db, &test.replay.home.join("state.db"));
    let query = format!(
        "SELECT json_array(agent_session_id,conversation_state,last_seq) FROM sessions WHERE id='{}'",
        worker.id
    );
    let checkpoint = test.wait(|| {
        let row = db_value(&mut db, &query);
        (row[0] == THREAD && row[1] == "working").then_some(row)
    });
    let after = checkpoint[2].as_u64().unwrap();
    let Worker {
        process,
        id,
        record,
    } = worker;
    drop(process);
    let resumed = test.process(Some(&id));
    assert_eq!(resumed.id, id);
    assert_ne!(resumed.record.pid, record.pid);
    test.wait(|| {
        let page = resumed.page(after);
        let page = serde_json::to_string(&page).unwrap();
        (page.contains("Continue where you left off.") && page.contains("fixture answer"))
            .then_some(())
    });
    resumed.stop();
    drop((db, server));
    test.replay.check_budget(NAME);
}

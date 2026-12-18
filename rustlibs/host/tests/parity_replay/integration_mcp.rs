use super::super::{
    Deserialize, Duration, Instant, Replay, fs,
    http::{HttpReply, Server, announce},
    libraries, recording,
};
use super::{gateway_db, open_db, peer_http, pin_home, serve, sql};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    process::Command,
};

const NAME: &str = "TestRustMCPGoParity";

#[derive(Deserialize)]
struct Step {
    #[serde(default)]
    kind: String,
    method: String,
    path: String,
    #[serde(default)]
    request: BTreeMap<String, String>,
    #[serde(default)]
    input: String,
    reply: Reply,
    #[serde(default)]
    binds: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Reply {
    status: u16,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Deserialize)]
struct WorkerEndpoint {
    address: SocketAddr,
    secret: String,
}

struct Worker {
    _process: Server,
    endpoint: WorkerEndpoint,
}

impl Worker {
    fn history(&self) -> Vec<Value> {
        let response = peer_http(
            "GET",
            "/conversation",
            json!({"Authorization":format!("Bearer {}", self.endpoint.secret)}),
            "",
        )
        .request(self.endpoint.address);
        assert_eq!(response.status, 200);
        String::from_utf8(response.body)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

struct McpReplay {
    replay: Replay,
    _server: Server,
    db: libraries::Handle,
    address: SocketAddr,
    names: BTreeMap<String, String>,
    worker: Option<Worker>,
    stall: Option<TcpStream>,
}

fn file(path: &Path, data: &str) {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(path.parent().unwrap())
        .unwrap();
    let mut dst = fs::OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(path)
        .unwrap();
    dst.write_all(data.as_bytes()).unwrap();
}

fn command(replay: &Replay) -> Command {
    let mut child = replay.command();
    child.env("TS_SOCKET", replay.root().join("no-tailscale"));
    child
}

fn until<T>(message: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_millis(700);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "{message}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl McpReplay {
    fn new() -> Option<Self> {
        let mut replay = Replay::new();
        replay.home = replay.root().canonicalize().unwrap().join("mcp");
        let pin = pin_home(&replay.home, "db")?;
        let mut db = gateway_db(&replay, &pin);
        sql(
            &mut db,
            "UPDATE local_node SET node_id='mcp-node',account_email='owner@example.com' WHERE id=1; INSERT INTO mesh_settings(key,value) VALUES ('main_node','mcp-node')",
        );
        let recorded = recording::<String>(NAME, "seed.json");
        for statement in recorded {
            sql(&mut db, &statement);
        }
        sql(&mut db, "UPDATE auth_sessions SET expires_at=9000000000000");
        for id in [
            "session-chat",
            "session-helper",
            "session-off",
            "session-foreign",
        ] {
            file(
                &replay
                    .home
                    .join("network/sessions")
                    .join(id)
                    .join("tools.token"),
                &format!("{id}.secret"),
            );
        }
        let day = chrono::DateTime::<chrono::Utc>::from(std::time::SystemTime::now()).date_naive();
        let path = replay.home.join(format!("logs/{day}.db"));
        file(&path, "");
        let mut day_db = open_db(&pin, &path);
        sql(&mut day_db, include_str!("../../src/obs/day.sql"));
        for statement in recording::<String>(NAME, "issue.json") {
            sql(&mut day_db, &statement);
        }
        drop(day_db);
        let mut child = command(&replay);
        child.arg("serve-browser");
        let (server, address) = serve(child);
        Some(Self {
            replay,
            _server: server,
            db,
            address,
            names: BTreeMap::new(),
            worker: None,
            stall: None,
        })
    }

    fn origin(&self) -> String {
        format!("http://{}", self.address)
    }

    fn expand(&self, text: &str) -> String {
        let origin = self.origin();
        let text = text.replace("$ORIGIN", &origin).replace(
            "$ENCODED_ORIGIN",
            &url::form_urlencoded::byte_serialize(origin.as_bytes()).collect::<String>(),
        );
        self.names
            .iter()
            .rfold(text, |text, (symbol, value)| text.replace(symbol, value))
    }

    fn normalize(&self, text: &str) -> String {
        let origin = self.origin();
        let once = url::form_urlencoded::byte_serialize(origin.as_bytes()).collect::<String>();
        let twice = url::form_urlencoded::byte_serialize(once.as_bytes()).collect::<String>();
        let text = text
            .replace(&twice, "BASE")
            .replace(&once, "BASE")
            .replace(&origin, "BASE");
        self.names
            .iter()
            .fold(text, |text, (symbol, value)| text.replace(value, symbol))
    }

    fn request(&self, step: &Step) -> (String, Value, String) {
        let headers: BTreeMap<_, _> = step
            .request
            .iter()
            .map(|(key, value)| (key.clone(), self.expand(value)))
            .collect();
        (
            self.expand(&step.path),
            json!(headers),
            self.expand(&step.input),
        )
    }

    fn worker(&mut self, phase: &str) {
        if self.worker.is_some() {
            return;
        }
        let directory = self.replay.root().canonicalize().unwrap().join("workdir");
        fs::create_dir(&directory).unwrap();
        let fixture = directory.join("chat.jsonl");
        file(&fixture, &recording::<String>(NAME, "chat-events.json")[0]);
        let mut child = command(&self.replay);
        child
            .arg("session-worker")
            .env(
                "AGENTPACK_TEST_ACP",
                if phase == "cards" { "1" } else { "2" },
            )
            .env("AGENTPACK_TEST_ACP_FIXTURE", fixture);
        let launch = json!({"program":directory.join("fixture"),"directory":directory,"transport":"acp","session":{
            "harness":"opencode", "transport":"acp", "directory":directory,
            "started_by":{"kind":"browser","node":"fixture-cancel-node","user":"owner@example.com","incarnation":"owner-fixture"}
        }});
        let (process, id) = announce(child, Some(launch.to_string().as_bytes()));
        let id = id.trim();
        let session = self.replay.home.join("network/sessions").join(id);
        let endpoint = until("worker did not publish its endpoint", || {
            fs::read(session.join("worker.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<WorkerEndpoint>(&bytes).ok())
        });
        sql(
            &mut self.db,
            &format!("UPDATE sessions SET tools=1 WHERE id='{id}'"),
        );
        file(&session.join("tools.token"), &format!("{id}.secret"));
        self.names.insert("$WORKER".into(), id.to_owned());
        self.names
            .insert("$WORKDIR".into(), directory.to_str().unwrap().to_owned());
        self.worker = Some(Worker {
            _process: process,
            endpoint,
        });
    }

    fn app(&mut self) {
        let directory = self.replay.root().canonicalize().unwrap().join("appdir");
        file(&directory.join("agentpack.toml"), "");
        self.names
            .insert("$APPDIR".into(), directory.to_str().unwrap().to_owned());
        self.names.insert(
            "$APPID".into(),
            format!("{:x}", fs::metadata(&directory).unwrap().ino()),
        );
        for seed in recording::<String>(NAME, "app-seed.json") {
            let seed = self.expand(&seed);
            sql(&mut self.db, &seed);
        }
    }

    fn bind(&mut self, step: &Step, response: &HttpReply) {
        let parsed = serde_json::from_slice::<Value>(&response.body).unwrap_or_default();
        let text = String::from_utf8_lossy(&response.body);
        for (field, symbol) in &step.binds {
            let raw = match field.as_str() {
                "consent" => text
                    .split_once("name=\"consent\" value=\"")
                    .unwrap()
                    .1
                    .split_once('"')
                    .unwrap()
                    .0
                    .to_owned(),
                "code" => url::Url::parse(response.header("Location"))
                    .unwrap()
                    .query_pairs()
                    .find(|(k, _)| k == "code")
                    .unwrap()
                    .1
                    .into_owned(),
                "task" => parsed["result"]["structuredContent"]["task_id"]
                    .as_str()
                    .unwrap_or_else(|| panic!("missing task: {text}"))
                    .to_owned(),
                "trace" => response.header("X-Agentpack-Trace").to_owned(),
                key => parsed[key]
                    .as_str()
                    .unwrap_or_else(|| panic!("missing {key}: {text}"))
                    .to_owned(),
            };
            assert!(!raw.is_empty());
            assert!(
                !self.names.values().any(|other| other == &raw),
                "reused {field}"
            );
            assert!(self.names.insert(symbol.clone(), raw).is_none());
        }
    }

    fn compare(&mut self, step: &Step, reply: HttpReply) {
        let context = || {
            format!(
                "{} {} {}",
                step.method,
                step.path,
                &step.input[..step.input.len().min(160)]
            )
        };
        assert_eq!(
            reply.status,
            step.reply.status,
            "{}: {}",
            context(),
            String::from_utf8_lossy(&reply.body)
        );
        self.bind(step, &reply);
        for (name, value) in &step.reply.headers {
            assert_eq!(
                self.normalize(reply.header(name)),
                *value,
                "{} header {name}",
                context()
            );
        }
        let text = if step.kind == "trace" {
            "".into()
        } else {
            self.normalize(&String::from_utf8_lossy(&reply.body))
        };
        let canonical = |text: &str| {
            let lines: Option<Vec<_>> = text
                .trim()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).ok())
                .collect();
            match lines {
                Some(mut values) if !values.is_empty() => {
                    for value in &mut values {
                        normalize_json(value);
                    }
                    json!(values)
                }
                _ => json!(text),
            }
        };
        let actual = canonical(&text);
        let expected = canonical(&step.reply.body);
        assert!(
            actual == expected,
            "{} differs\nexpected: {}\nactual: {}",
            context(),
            difference(&expected, &actual),
            difference(&actual, &expected)
        );
    }

    fn phase(&mut self, phase: &str) {
        if phase == "cards" || phase == "tasks" {
            self.worker(phase);
        }
        if phase == "apps" {
            self.app();
        }
        if phase == "traces" {
            sql(
                &mut self.db,
                "UPDATE git_identities SET secret=json_set(secret,'$.gh_scopes','unreadable') WHERE id='gh-1'",
            );
        }
        let steps = recording::<Step>(NAME, &format!("{phase}.json"));
        let wait_step = steps
            .iter()
            .find(|step| step.input.contains("\"timeout_seconds\":10"));
        for step in &steps {
            let (path, headers, input) = self.request(step);
            let address = self.address;
            if wait_step.is_some_and(|wait| std::ptr::eq(wait, step)) {
                continue;
            }
            let wait = if input.contains("Three cards.") && input.contains("\"name\":\"reply\"") {
                let waiting = wait_step.unwrap();
                let (path, headers, input) = self.request(waiting);
                let mut stream = continue_request(address, &path, &headers, input.len());
                stream.write_all(input.as_bytes()).unwrap();
                Some((waiting, std::thread::spawn(move || finish_wait(stream))))
            } else {
                None
            };
            if step.kind == "stall" {
                self.stall = Some(continue_request(address, &path, &headers, 100));
                continue;
            }
            let response = match step.kind.as_str() {
                "subscribe" => {
                    subscribe(address, &headers, &input, step.reply.body.lines().count())
                }
                "failed_trace" | "clean_trace" => {
                    let test = || peer_http("GET", &path, headers.clone(), "").request(address);
                    let has_error = |reply: &HttpReply| {
                        String::from_utf8_lossy(&reply.body).contains("\"level\":\"error\"")
                    };
                    let reply = if step.kind == "failed_trace" {
                        until("failed tool trace was not written", || {
                            let reply = test();
                            has_error(&reply).then_some(reply)
                        })
                    } else {
                        test()
                    };
                    assert_eq!(has_error(&reply).to_string(), step.reply.body);
                    continue;
                }
                _ if step.path.contains("/conversation?since=4") => {
                    until("rich blocks did not reach gateway state", || {
                        let reply = peer_http(&step.method, &path, headers.clone(), &input)
                            .request(address);
                        String::from_utf8_lossy(&reply.body)
                            .contains("\"seq\":5")
                            .then_some(reply)
                    })
                }
                _ => peer_http(&step.method, &path, headers, &input).request(address),
            };
            self.compare(step, response);
            if step.path == "/healthz" {
                drop(self.stall.take());
            }
            if let Some((step, result)) = wait {
                self.compare(step, result.join().unwrap());
            }
        }
        if phase == "cards" {
            let actual: Vec<Value> = self
                .worker
                .as_ref()
                .unwrap()
                .history()
                .into_iter()
                .filter(|event| event["kind"] == "rich_block")
                .map(|event| event["payload"].clone())
                .collect();
            let expected: Vec<Value> = recording::<String>(NAME, "rich-blocks.json")
                .iter()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(actual, expected);
        }
    }
}

fn normalize_json(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(normalize_json),
        Value::Object(object) => {
            if object.contains_key("error") {
                if let Some(trace) = object.get_mut("trace_id") {
                    let id = trace.as_str().unwrap();
                    assert!(id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()));
                    *trace = json!("TRACE");
                }
            }
            if let Some(items) = object.get_mut("issues").and_then(Value::as_array_mut) {
                items.retain(|issue| {
                    !issue["kind"]
                        .as_str()
                        .unwrap_or_default()
                        .starts_with("gateway.tailnet")
                });
            }
            for (key, value) in object.iter_mut() {
                if matches!(
                    key.as_str(),
                    "first_seen"
                        | "last_seen"
                        | "resolved_at"
                        | "last_event_at"
                        | "updated_at"
                        | "ts"
                ) && !value.is_null()
                    && value != 0
                    && value != ""
                {
                    *value = json!("TIME");
                } else {
                    normalize_json(value);
                }
            }
        }
        Value::String(text) if text.starts_with(['{', '[']) => {
            if let Ok(mut inner) = serde_json::from_str::<Value>(text) {
                normalize_json(&mut inner);
                *text = inner.to_string();
            }
        }
        _ => {}
    }
}

fn difference(first: &Value, second: &Value) -> String {
    let first = first.to_string();
    let second = second.to_string();
    let at = first
        .bytes()
        .zip(second.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    String::from_utf8_lossy(&first.as_bytes()[at.saturating_sub(90)..first.len().min(at + 250)])
        .to_string()
}

fn continue_request(address: SocketAddr, path: &str, headers: &Value, length: usize) -> TcpStream {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(750)))
        .unwrap();
    write!(stream,"POST {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nExpect: 100-continue\r\nContent-Length: {length}\r\n").unwrap();
    for (name, value) in headers.as_object().unwrap() {
        write!(stream, "{name}: {}\r\n", value.as_str().unwrap()).unwrap();
    }
    write!(stream, "\r\n").unwrap();
    let mut reader = BufReader::new(&stream);
    let mut start = String::new();
    reader.read_line(&mut start).unwrap();
    assert!(start.starts_with("HTTP/1.1 100 "), "{start}");
    loop {
        start.clear();
        assert_ne!(reader.read_line(&mut start).unwrap(), 0);
        if start == "\r\n" {
            break;
        }
    }
    stream
}

fn finish_wait(stream: TcpStream) -> HttpReply {
    use std::io::Read;
    let mut wire = Vec::new();
    (&stream).read_to_end(&mut wire).unwrap();
    let mut fields = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut fields);
    let offset = response.parse(&wire).unwrap().unwrap();
    let headers: BTreeMap<_, _> = response
        .headers
        .iter()
        .map(|f| {
            (
                f.name.to_ascii_lowercase(),
                String::from_utf8_lossy(f.value).into_owned(),
            )
        })
        .collect();
    let encoded = &wire[offset..];
    let mut body = Vec::new();
    if headers
        .get("transfer-encoding")
        .is_some_and(|enc| enc == "chunked")
    {
        chunked_transfer::Decoder::new(encoded)
            .read_to_end(&mut body)
            .unwrap();
    } else {
        body.extend_from_slice(encoded);
    }
    HttpReply {
        status: response.code.unwrap(),
        headers,
        body,
    }
}

fn subscribe(address: SocketAddr, headers: &Value, input: &str, count: usize) -> HttpReply {
    let client = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(750)))
            .build(),
    );
    let mut request = client.post(format!("http://{address}/mcp"));
    for (name, value) in headers.as_object().unwrap() {
        request = request.header(name, value.as_str().unwrap());
    }
    let response = request.send(input).unwrap();
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_str().unwrap().to_owned()))
        .collect();
    let events: Vec<String> = BufReader::new(response.into_body().into_reader())
        .lines()
        .map(Result::unwrap)
        .filter_map(|line| line.strip_prefix("data: ").map(str::to_owned))
        .take(count)
        .collect();
    assert_eq!(events.len(), count);
    HttpReply {
        status,
        headers,
        body: events.join("\n").into_bytes(),
    }
}

fn replay(phases: &[&str]) {
    let Some(mut replay) = McpReplay::new() else {
        return;
    };
    for phase in phases {
        replay.phase(phase);
    }
    replay.replay.check_budget(NAME);
}

#[test]
fn recorded_integration_mcp_oauth_lifecycle() {
    replay(&["oauth", "revoke"]);
}
#[test]
fn recorded_integration_mcp_transport() {
    replay(&["oauth", "transport"]);
}
#[test]
fn recorded_integration_mcp_versions() {
    replay(&["oauth", "versions"]);
}
#[test]
fn recorded_integration_mcp_chat_scoping() {
    replay(&["oauth", "chat"]);
}
#[test]
fn recorded_integration_mcp_cards() {
    replay(&["cards"]);
}
#[test]
fn recorded_integration_mcp_apps() {
    replay(&["oauth", "apps"]);
}
#[test]
fn recorded_integration_mcp_tasks() {
    replay(&["oauth", "tasks"]);
}
#[test]
fn recorded_integration_mcp_traces() {
    replay(&["oauth", "traces"]);
}

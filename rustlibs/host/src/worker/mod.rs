use super::lifecycle::{load_node, local_client, private_network, publish_private};
use crate::state::obs::{self, Event};
use crate::{
    libraries::{self, Handle},
    state::{self, DB_EXEC, DB_PREPARE, bound_rows, execute, integer, take_integer, text_param},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tiny_http::{Request, Response, Server};

mod app;
pub(crate) mod conversation;
pub(super) mod routes;
use super::worker_conversation::WorkerRecord;

mod logs;
#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
pub(super) mod os;
mod output;
pub(super) mod socket;
mod terminal;
use output::{CHUNK, Output};

type Result<T, E = Box<dyn std::error::Error + Send + Sync>> = std::result::Result<T, E>;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Launch {
    app: Option<app::App>,
    session: Value,
    transport: String,
    stage_in_worker: bool,
    startup_cancel: Option<PathBuf>,
    fork_session_id: String,
    program: PathBuf,
    directory: PathBuf,
    arguments: Option<Vec<String>>,
    environment: Option<Vec<String>>,
    rows: u16,
    columns: u16,
}

// Each private worker process serves exactly one session.
static SESSION: std::sync::OnceLock<Event> = std::sync::OnceLock::new();

fn failure(name: &'static str, status: i64, parent: &str) {
    let Some(home) = libraries::agentpack_home() else {
        return;
    };
    let session = SESSION.get();
    let node = session.map_or("local", |s| s.node_id.as_str());
    let mut event = Event::new(node, "worker", "worker", name, parent);
    if let Some(session) = session {
        event.session_id.clone_from(&session.session_id);
        if obs::trace_parent(parent).is_none() {
            event.trace_id.clone_from(&session.trace_id);
        }
    }
    event.status = status;
    event.fail(&format!("{name} failed"));
    if obs::spool::write(&home, event).is_err() {
        let _ = writeln!(std::io::stderr().lock(), "worker diagnostic could not be saved");
    }
}

fn session_environment(
    home: &Path,
    id: &str,
    git_only: bool,
) -> Result<std::collections::BTreeMap<String, String>> {
    use std::collections::BTreeMap;
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Secrets {
        env: BTreeMap<String, String>,
        masked: Vec<String>,
    }
    let network = home.join("network");
    if !network.join("node.json").try_exists()? {
        return Ok(BTreeMap::new());
    }
    let (node, addr) = load_node(&network)?;
    let query = if git_only {
        "git=1&masked=1"
    } else {
        "masked=1"
    };
    let mut response = local_client(Duration::from_secs(5))
        .get(format!("http://{addr}/api/sessions/{id}/agent-env?{query}"))
        .header("Authorization", format!("Bearer {}", node.secret))
        .call()?;
    if response.status() != 200 {
        return Err("agent environment refused".into());
    }
    if git_only
        && response
            .headers()
            .get("X-Agentpack-Agent-Env")
            .and_then(|v| v.to_str().ok())
            != Some("git")
    {
        return Ok(BTreeMap::new());
    }
    let bytes = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_vec()?;
    let Secrets { mut env, masked } = serde_json::from_slice(&bytes)?;
    if !masked.is_empty() {
        env.insert("AGENTPACK_MASKED_ENV".into(), masked.join(","));
    }
    Ok(env)
}

fn token() -> Result<String> {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|_| "randomness unavailable")?;
    Ok(secret.iter().map(|b| format!("{b:02x}")).collect())
}
pub(crate) fn valid_id(id: &str) -> bool {
    id.starts_with("session-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn field<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as i64
}

pub(crate) fn run(command: &OsStr, args: &[std::ffi::OsString]) -> ExitCode {
    if command == "session-signal" {
        let [pid] = args else {
            failure("session-signal", 2, "");
            let _ = writeln!(std::io::stderr().lock(), "session-signal requires a process ID");
            return ExitCode::from(2);
        };
        let Some(pid) = pid
            .to_str()
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|p| *p > 0)
        else {
            failure("session-signal", 2, "");
            let _ = writeln!(std::io::stderr().lock(), "invalid session process ID");
            return ExitCode::from(2);
        };
        return match os::signal(pid) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                failure("session-signal", 1, "");
                let _ = writeln!(std::io::stderr().lock(), "{e}");
                ExitCode::FAILURE
            }
        };
    }
    let mut body = Vec::new();
    let mut announced = false;
    let launch = if args.is_empty()
        && io::stdin()
            .take((1 << 20) + 1)
            .read_to_end(&mut body)
            .is_ok()
        && body.len() <= 1 << 20
    {
        serde_json::from_slice::<Launch>(&body).ok()
    } else {
        None
    };
    let Some(launch) = launch else {
        failure("session-worker", 2, "");
        let _ = writeln!(std::io::stdout().lock(), "error \"invalid private worker launch specification\"");
        return ExitCode::from(2);
    };
    match start(launch, &mut announced) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            failure("session-worker", 1, "");
            if !announced {
                let reason = serde_json::Value::String(format!("worker startup failed: {e}"));
                let _ = writeln!(std::io::stdout().lock(), "error {reason}");
            }
            let _ = writeln!(std::io::stderr().lock(), "session worker failed: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Endpoint {
    _claim: Option<fs::File>,
    dir: PathBuf,
    secret: String,
    server: Server,
    id: String,
    stop: Arc<AtomicBool>,
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.dir.join("worker.json"));
        let _ = fs::remove_dir(&self.dir);
    }
}
impl Endpoint {
    fn create(db: &mut Handle, home: &Path, kind: &str, id: String) -> Result<Self> {
        if !valid_id(&id) {
            return Err("invalid session ID".into());
        }
        let mut node = String::new();
        state::statement_rows(
            db,
            DB_PREPARE,
            b"SELECT node_id FROM local_node WHERE id=1",
            1,
            |row| {
                node = state::db_string(row)?;
                Ok(())
            },
        )?;
        let mut parent = std::env::var("AGENTPACK_TRACE").unwrap_or_default();
        if parent.len() == 32 {
            parent = format!("00-{parent}-0000000000000001-01");
        }
        let mut session = Event::new(&node, "worker", "worker", "session-worker", &parent);
        session.session_id = id.clone();
        SESSION.set(session).map_err(|_| "worker already started")?;
        let reuse = kind == "acp";
        let root = private_network(home)?.join(if reuse { "sessions" } else { kind });
        let dir = root.join(&id);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(&root)?;
            state::bootstrap::ensure_private_home(&root)?;
            if reuse && dir.try_exists()? {
                state::bootstrap::ensure_private_home(&dir)?;
            } else {
                fs::DirBuilder::new().mode(0o700).create(&dir)?;
            }
        }
        #[cfg(windows)]
        {
            crate::platform::private_directory(&root)?;
            if !reuse || !dir.try_exists()? {
                crate::platform::create_directory_exclusive(&dir)?;
            } else {
                crate::platform::private_directory(&dir)?;
            }
        }
        let claim = if reuse {
            Some(conversation::claim(&dir)?)
        } else {
            None
        };
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        ctrlc::set_handler(move || signal.store(true, Ordering::Release))?;
        Ok(Self {
            _claim: claim,
            dir,
            secret: token()?,
            server: Server::http("127.0.0.1:0")?,
            id,
            stop,
        })
    }
    fn publish(&self) -> Result<()> {
        let record = json!({
            "id": self.id, "address": self.server.server_addr().to_string(),
            "pid": std::process::id(), "secret": self.secret,
            "crew_delivery": true
        });
        publish_private(&self.dir.join("worker.json"), record.to_string().as_bytes())?;
        Ok(())
    }
    fn authorized(&self, req: &Request) -> bool {
        bool::from(
            header(req, "Authorization")
                .as_bytes()
                .ct_eq(format!("Bearer {}", self.secret).as_bytes()),
        )
    }
}
fn ready(id: &str, announced: &mut bool) -> Result<()> {
    writeln!(io::stdout().lock(), "{id}")?;
    *announced = true;
    Ok(())
}
fn start(mut launch: Launch, announced: &mut bool) -> Result<i32> {
    let home = libraries::agentpack_home().ok_or("missing home")?;
    let library = libraries::load_pinned("db")?;
    let mut db = state::bootstrap::open(&home, &library)?;
    if let Some(app) = launch.app {
        return app.run(&home, &mut db, announced);
    }
    if launch.transport == "acp" {
        return conversation::run(&mut db, &home, launch, announced);
    }
    if launch.stage_in_worker
        || !launch.fork_session_id.is_empty()
        || !launch.program.is_absolute()
        || !launch.directory.is_absolute()
        || !terminal::valid_size(launch.rows, launch.columns)
        || !matches!(launch.transport.as_str(), "" | "shell" | "terminal")
    {
        return Err("invalid launch".into());
    }
    let claimed = field(&launch.session, "id");
    let id = if launch.transport == "terminal" && !claimed.is_empty() {
        claimed.to_owned()
    } else {
        format!("session-{}", &token()?[..26])
    };
    let endpoint = Endpoint::create(&mut db, &home, "sessions", id)?;
    let mut worker = terminal::Worker::new(&mut launch, &endpoint, &home)?;
    worker.register(&mut db)?;
    let result = (|| {
        worker.spawn()?;
        worker.publish(&mut db)?;
        endpoint.publish()?;
        ready(&endpoint.id, announced)?;
        worker.serve(&mut db)
    })();
    worker.finish(&mut db)?;
    result
}
fn header<'a>(req: &'a Request, name: &'static str) -> &'a str {
    super::unique_header(req, name)
        .ok()
        .flatten()
        .unwrap_or_default()
}
fn query(url: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(url.split_once('?')?.1.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}
fn respond(req: Request, status: u16, mime: &str, body: String) {
    let response = Response::from_data(body.into_bytes())
        .with_status_code(status)
        .with_header(tiny_http::Header::from_bytes("Content-Type", mime).unwrap())
        .with_header(tiny_http::Header::from_bytes("Cache-Control", "no-store").unwrap());
    if req.respond(response).is_err() {
        failure("worker.http.write", 500, "");
    }
}
fn reply(req: Request, value: Value) {
    respond(req, 200, "application/json", format!("{value}\n"))
}
fn fail(req: Request, status: u16, msg: &str) {
    if status >= 409 {
        failure("worker.http", status.into(), header(&req, "traceparent"));
    }
    respond(req, status, "text/plain; charset=utf-8", format!("{msg}\n"))
}

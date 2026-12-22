use super::*;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

const STOP: &str = "/api/node/stop";
const DISABLED_FILE: &str = "disabled";
const GATEWAY_LOCK: &str = "gateway.lock";
const PORT_FILE: &str = "port";
const DISABLED: &[u8] = b"Run agentpack gateway start to enable sharing.\n";
pub(super) const STOPPING: &str = "{\"stopping\":true}\n";
const LOCAL_ACCOUNT: Failure = (
    403,
    "local gateway account is unavailable; use gateway whoami to bind an enabled account",
);
// This number is the mesh wire version, independent of the SQLite schema.
pub(super) const REPLICATION_VERSION: u32 = 1355446320;

#[derive(Deserialize, Serialize)]
pub(super) struct NodeRecord {
    address: String,
    pub(super) secret: String,
}

pub(super) struct Lifecycle {
    directory: PathBuf,
    lock: File,
    authorization: String,
    stopped: Arc<AtomicBool>,
}

impl Lifecycle {
    pub(super) fn acquire(
        home: &Path,
        library: &libraries::VerifiedLibrary,
    ) -> Result<Self, String> {
        if !regular(&home.join("state.db")).map_err(|error| error.to_string())? {
            crate::state::bootstrap::require_bootstrap(library)?;
        }
        let directory = private_network(home)?;
        let lock = open_lock(&directory.join(GATEWAY_LOCK), true)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err("gateway already running".into()),
            Err(TryLockError::Error(error)) => return Err(error.to_string()),
        }
        Ok(Self {
            directory,
            lock,
            authorization: String::new(),
            stopped: Arc::default(),
        })
    }

    /// The port this gateway last served, so apps and agents keep a working address across restarts.
    pub(super) fn last_port(&self) -> Option<u16> {
        let port = fs::read_to_string(self.directory.join(PORT_FILE)).ok()?;
        port.parse().ok().filter(|port| *port != 0)
    }

    pub(super) fn publish(
        &mut self,
        db: &mut Handle,
        address: &str,
        server: &Arc<Server>,
    ) -> Result<(), String> {
        Some(mesh::node_id(db).map_err(|e| e.1)?)
            .filter(|id| {
                !id.is_empty()
                    && id != "local"
                    && id.len() <= 256
                    && !id.contains([' ', '/', '\\', '\t', '\r', '\n', '\0'])
            })
            .ok_or("state has no valid local node ID")?;
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|error| error.to_string())?;
        let secret: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let record = NodeRecord {
            address: address.into(),
            secret,
        };
        let stopped = Arc::clone(&self.stopped);
        let listener = Arc::downgrade(server);
        ctrlc::set_handler(move || {
            stopped.store(true, Ordering::Relaxed);
            if let Some(listener) = listener.upgrade() {
                listener.unblock();
            }
        })
        .map_err(|error| format!("install gateway shutdown handler: {error}"))?;
        let data = serde_json::to_vec(&record).map_err(|error| error.to_string())?;
        if let Some((_, port)) = address.rsplit_once(':') {
            publish_private(&self.directory.join(PORT_FILE), port.as_bytes())?;
        }
        publish_private(&self.directory.join("node.json"), &data)?;
        self.authorization = format!("Bearer {}", record.secret);
        Ok(())
    }

    pub(super) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub(super) fn stop_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stopped)
    }

    pub(super) fn trusted_bearer(&self, request: &Request) -> bool {
        unique_header(request, "Authorization")
            .ok()
            .flatten()
            .is_some_and(|auth| bool::from(auth.as_bytes().ct_eq(self.authorization.as_bytes())))
    }

    fn identity(db: &mut Handle, auth: String) -> Result<String, Failure> {
        #[derive(Serialize)]
        struct Identity<'a> {
            saved_packages: bool,
            node: Node<'a>,
            auth: String,
            tailscale_user: String,
        }
        #[derive(Serialize)]
        struct Node<'a> {
            main: bool,
            id: &'a str,
            name: String,
            os: &'static str,
            version: &'static str,
            schema_version: u32,
        }
        let id = mesh::node_id(db)?;
        let main = integer_query(
            db,
            b"SELECT EXISTS(SELECT 1 FROM mesh_settings WHERE key='main_node' AND value=?)",
            &[&text_param(&id)],
        )
        .map_err(|_| UNAVAILABLE)?
            == Some(1);
        let name = hostname::get()
            .map_err(|_| UNAVAILABLE)?
            .to_string_lossy()
            .into_owned();
        let (name, user) = mesh::local::snapshot()
            .ok()
            .filter(|s| s.me.id == id)
            .map(|s| {
                (
                    if s.me.host_name.is_empty() {
                        name.clone()
                    } else {
                        s.me.host_name.clone()
                    },
                    s.user[s.me.user.to_string()]["LoginName"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .unwrap_or((name, String::new()));
        let identity = Identity {
            saved_packages: true,
            node: Node {
                main,
                id: &id,
                name,
                os: if cfg!(target_os = "macos") {
                    "darwin"
                } else {
                    std::env::consts::OS
                },
                version: crate::VERSION,
                schema_version: REPLICATION_VERSION,
            },
            auth,
            tailscale_user: user,
        };
        serde_json::to_string(&identity)
            .map(|body| body + "\n")
            .map_err(|_| UNAVAILABLE)
    }
}

impl Drop for Lifecycle {
    fn drop(&mut self) {
        if !self.authorization.is_empty() {
            if let Err(error) = fs::remove_file(self.directory.join("node.json")) {
                eprintln!("ap-host: remove gateway record: {error}");
            }
        }
        let _ = self.lock.unlock();
    }
}

pub(super) fn identity(g: &mut Gateway, request: Request, call: &Call) {
    if g.lifecycle.is_none() {
        return call.finish(request, Err((404, "not found")));
    }
    let actor = match account(g.db, call) {
        Ok(actor) => actor,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let email = if call.caller == Caller::Browser { actor.email } else { String::new() };
    call.background(g, request, move |_, _| {
        let mut db = sessions::connection().map_err(|_| UNAVAILABLE)?;
        transaction(&mut db, false, |db| Lifecycle::identity(db, email)).map(json_response)
    });
}

pub(super) fn stop_node(g: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    let lifecycle = g.lifecycle.ok_or((404, "not found"))?;
    publish_private(&lifecycle.directory.join(DISABLED_FILE), DISABLED).map_err(|_| UNAVAILABLE)?;
    lifecycle.stopped.store(true, Ordering::Relaxed);
    Ok(json_response(STOPPING.into()))
}

pub(super) fn forwarded(request: &Request) -> bool {
    [
        "Forwarded",
        "X-Forwarded-For",
        "X-Forwarded-Host",
        "X-Forwarded-Proto",
    ]
    .into_iter()
    .any(|name| !unique_header(request, name).is_ok_and(|v| v.is_none_or(str::is_empty)))
}

pub(super) struct LocalAccount {
    pub(super) owner: bool,
    pub(super) email: String,
    pub(super) incarnation: String,
}

pub(super) fn local_account(db: &mut Handle) -> Result<Option<LocalAccount>, Failure> {
    let mut account = None;
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT u.role='owner',u.email,u.incarnation FROM local_node n
        JOIN users u ON u.disabled=0 AND ((n.account_email<>'' AND u.email=n.account_email)
            OR (n.account_email='' AND u.role='owner'))
        WHERE n.id=1 ORDER BY u.created_at,u.email LIMIT 1",
        &[],
        3,
        |row| {
            account = Some(LocalAccount {
                owner: sqlite_bool(row)?,
                email: db_string(row)?,
                incarnation: db_string(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    if account.is_some() {
        return Ok(account);
    }
    match integer_query(
        db,
        b"SELECT account_email='' AND NOT EXISTS(SELECT 1 FROM users)
        FROM local_node WHERE id=1",
        &[],
    )
    .map_err(|_| UNAVAILABLE)?
    {
        Some(1) => Ok(None),
        Some(0) => Err(LOCAL_ACCOUNT),
        _ => Err(UNAVAILABLE),
    }
}

pub(super) fn home() -> Result<PathBuf, String> {
    libraries::agentpack_home()
        .ok_or_else(|| "cannot resolve Agentpack home; set AGENTPACK_HOME".into())
}

pub(super) fn enabled(home: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(home.join("network").join(DISABLED_FILE)) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("check gateway enabled state: {error}")),
    }
}

pub(crate) fn desktop_enable() -> Result<(), String> {
    set_enabled(&home()?, true)
}

pub(super) fn set_enabled(home: &Path, enabled: bool) -> Result<(), String> {
    let marker = private_network(home)?.join(DISABLED_FILE);
    if !enabled {
        return publish_private(&marker, DISABLED);
    }
    match fs::remove_file(marker) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("enable gateway: {error}")),
    }
}

pub(crate) fn desktop_url() -> Result<ExitCode, String> {
    let home = home()?;
    if !enabled(&home)? {
        return Ok(ExitCode::from(3));
    }
    let origin = match healthy_origin(&home, Duration::from_secs(1)) {
        Ok(origin) => origin,
        Err(error) => {
            eprintln!("ap-host: {error}");
            return Ok(ExitCode::FAILURE);
        }
    };
    writeln!(io::stdout().lock(), "{origin}").map_err(|error| error.to_string())?;
    Ok(ExitCode::SUCCESS)
}

pub(super) fn healthy_origin(home: &Path, timeout: Duration) -> Result<String, String> {
    let (_, address) = load_node(&home.join("network")).map_err(|_| "gateway is stopped")?;
    let origin = format!("http://{address}");
    // Health is public on loopback. A stale record must not disclose its token to a reused port.
    let response = local_client(timeout)
        .get(format!("{origin}/healthz"))
        .call()
        .map_err(|_| "gateway is stopped")?;
    if response.status().as_u16() != 200 {
        return Err("gateway is stopped".into());
    }
    Ok(origin)
}

pub(super) fn load_node(directory: &Path) -> Result<(NodeRecord, SocketAddr), String> {
    let path = directory.join("node.json");
    if !regular(&path).map_err(|error| error.to_string())? {
        return Err("gateway is stopped".into());
    }
    let mut data = Vec::new();
    File::open(&path)
        .and_then(|file| file.take(4097).read_to_end(&mut data))
        .map_err(|error| format!("read gateway record: {error}"))?;
    if data.len() > 4096 {
        return Err("invalid gateway record".into());
    }
    let node: NodeRecord = serde_json::from_slice(&data).map_err(|_| "invalid gateway record")?;
    let address: SocketAddr = node.address.parse().map_err(|_| "invalid gateway record")?;
    if address.ip() != std::net::Ipv4Addr::LOCALHOST
        || address.port() == 0
        || node.secret.len() != 64
        || !node.secret.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("invalid gateway record".into());
    }
    Ok((node, address))
}

pub(super) fn local_client(timeout: Duration) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .build(),
    )
}

pub(crate) fn status() -> Result<bool, String> {
    let home = home()?;
    if !regular(&home.join("network").join("node.json")).map_err(|error| error.to_string())? {
        println!("{{\"running\":false}}");
        return Ok(false);
    }
    let origin = node_request("GET", "/api/sessions")?;
    entrypoint::print_claim(&origin)?;
    Ok(true)
}

// gateway stop-agents
pub(crate) fn stop_agents() -> Result<(), String> {
    node_request("POST", "/api/node/stop-agents").map(drop)
}

// Calls the running local gateway as the CLI and prints its JSON reply; returns its origin.
fn node_request(method: &str, path: &str) -> Result<String, String> {
    let home = home()?;
    let directory = home.join("network");
    let (node, address) = load_node(&directory)?;
    if !lock_is_held(&home) {
        return Err("gateway is stopped".into());
    }
    let origin = format!("http://{address}");
    let router = routes::Router::new();
    let (route, _) = router.lookup(method, path).expect("local gateway route");
    let request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{origin}{path}"))
        .header("Authorization", format!("Bearer {}", node.secret))
        .body(())
        .map_err(|error| error.to_string())?;
    let mut response = local_client(route.timeout.client())
        .run(request)
        .map_err(|_| "could not reach the local gateway")?;
    let mut data = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(BODY_LIMIT)
        .read_to_end(&mut data)
        .map_err(|_| "invalid local gateway response")?;
    if response.status().as_u16() != 200 {
        return Err(format!("node: {}", String::from_utf8_lossy(&data).trim()));
    }
    data.push(b'\n');
    io::stdout()
        .write_all(&data)
        .map_err(|error| error.to_string())?;
    Ok(origin)
}

pub(super) fn stop(home: &Path) -> Result<(), String> {
    let directory = private_network(home)?;
    let (node, address) = load_node(&directory)?;
    let lock = open_lock(&directory.join(GATEWAY_LOCK), true)?;
    match lock.try_lock() {
        Ok(()) => return Err("gateway is stopped".into()),
        Err(TryLockError::WouldBlock) => {}
        Err(TryLockError::Error(error)) => return Err(error.to_string()),
    }
    let mut response = local_client(Duration::from_secs(5))
        .post(format!("http://{address}{STOP}"))
        .header("Authorization", format!("Bearer {}", node.secret))
        .send_empty()
        .map_err(|_| "could not reach the local gateway")?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(4096)
        .read_to_string()
        .map_err(|_| "invalid local gateway response")?;
    if status != 200 {
        return Err(format!("node: {}", body.trim()));
    }
    let response: Value =
        serde_json::from_str(&body).map_err(|_| "invalid local gateway response")?;
    if response["stopping"] != true {
        return Err("invalid local gateway response".into());
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(TryLockError::WouldBlock) => {
                return Err("gateway did not stop; sessions were left running".into());
            }
            Err(TryLockError::Error(error)) => return Err(error.to_string()),
        }
    }
    Ok(())
}

pub(super) fn lock_is_held(home: &Path) -> bool {
    let lock = open_lock(&home.join("network").join(GATEWAY_LOCK), false);
    lock.is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

pub(super) fn open_lock(path: &Path, create: bool) -> Result<File, String> {
    regular(path).map_err(|error| error.to_string())?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|error| format!("open gateway lock: {error}"))
}

pub(super) fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other(format!(
            "{} must be a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn publish_private(path: &Path, data: &[u8]) -> Result<(), String> {
    regular(path).map_err(|error| error.to_string())?;
    let directory = path.parent().ok_or("missing gateway directory")?;
    let mut pending =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    pending
        .write_all(data)
        .and_then(|_| pending.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    pending.persist(path).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(unix)]
pub(super) fn private_network(home: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::DirBuilderExt;

    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700).recursive(true);
    builder.create(home).map_err(|error| error.to_string())?;
    crate::state::bootstrap::ensure_private_home(home)?;
    let directory = home.join("network");
    builder
        .create(&directory)
        .map_err(|error| error.to_string())?;
    crate::state::bootstrap::ensure_private_home(&directory)?;
    Ok(directory)
}

#[cfg(windows)]
pub(super) fn private_network(home: &Path) -> Result<PathBuf, String> {
    crate::platform::private_directory(home)?;
    let directory = home.join("network");
    crate::platform::private_directory(&directory)?;
    Ok(directory)
}

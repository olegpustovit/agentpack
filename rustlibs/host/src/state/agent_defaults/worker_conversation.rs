use super::*;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use std::fs::{File, Metadata};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const MISSING: Failure = (404, "session unavailable");
const WORKER_FAILED: Failure = (502, "session unavailable");
const READ_ONLY: Failure = (403, "read-only actor cannot modify this session");
const RESTART_UNAVAILABLE: Failure = (
    502,
    "restart outcome unavailable; retry with the same operation_id",
);
const MAX_CANCEL_BODY: u64 = 4 << 10;
const MAX_WORKER_REPLY: u64 = 4 << 20;
const MAX_ACTIVE_PROMPTS: usize = 8;
const MAX_ACTIVE_ANSWERS: usize = 8;
const MAX_ACTIVE_RESTARTS: usize = 4;

#[derive(Default)]
pub(super) struct DispatchSlots {
    prompts: Arc<AtomicUsize>,
    answers: Arc<AtomicUsize>,
    restarts: Arc<AtomicUsize>,
}

enum Action {
    Restart,
    Cancel,
    Dequeue(String),
    Prompt,
    PromptImages,
    Permission,
    Elicitation,
}

impl Action {
    fn is_prompt(&self) -> bool {
        matches!(self, Self::Prompt | Self::PromptImages)
    }
}

pub(super) struct Route {
    id: String,
    action: Action,
}

impl Route {
    pub(super) fn parse(path: &str) -> Option<Self> {
        let path = path.strip_prefix("/api/sessions/")?;
        if let Some(id) = path.strip_suffix("/restart") {
            let id = percent_decode_str(id).decode_utf8().ok()?.into_owned();
            return Some(Self {
                id,
                action: Action::Restart,
            });
        }
        let (id, action) = path.split_once("/conversation/")?;
        let id = percent_decode_str(id).decode_utf8().ok()?.into_owned();
        let action = match action {
            "cancel" => Action::Cancel,
            "prompt" => Action::Prompt,
            "prompt/images" => Action::PromptImages,
            "permission" => Action::Permission,
            "elicitation" => Action::Elicitation,
            _ => {
                let id = percent_decode_str(action.strip_prefix("queue/")?)
                    .decode_utf8()
                    .ok()?;
                if id.is_empty()
                    || id.len() > 128
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                {
                    return None;
                }
                Action::Dequeue(id.into_owned())
            }
        };
        Some(Self { id, action })
    }

    pub(super) fn respond(
        self,
        db: &mut Handle,
        mut request: Request,
        lifecycle: Option<&lifecycle::Lifecycle>,
        same_origin: bool,
        home: &Path,
        slots: &DispatchSlots,
    ) {
        let method = if matches!(self.action, Action::Dequeue(_)) {
            Method::Delete
        } else {
            Method::Post
        };
        if request.method() != &method {
            let _ = request.respond(secure_headers(
                add(error(405, "Method Not Allowed"), "Allow", method.as_str()),
                true,
            ));
            return;
        }
        let (worker, operation, body) =
            match self.prepare(db, &mut request, lifecycle, same_origin, home) {
                Ok(prepared) => prepared,
                Err((status, message)) => {
                    let _ = request.respond(secure_headers(error(status, message), true));
                    return;
                }
            };
        let lane = match self.action {
            Action::Restart => Some((
                &slots.restarts,
                MAX_ACTIVE_RESTARTS,
                "too many restart requests",
            )),
            Action::Prompt | Action::PromptImages => Some((
                &slots.prompts,
                MAX_ACTIVE_PROMPTS,
                "too many prompt requests",
            )),
            // An answer may unblock a prompt already using every prompt slot.
            Action::Permission | Action::Elicitation => Some((
                &slots.answers,
                MAX_ACTIVE_ANSWERS,
                "too many answer requests",
            )),
            _ => None,
        };
        if let Some((active, limit, busy)) = lane {
            let Some(slot) = DispatchSlot::take(active, limit) else {
                let _ = request.respond(secure_headers(error(503, busy), true));
                return;
            };
            if std::thread::Builder::new()
                .name("worker-conversation".into())
                .spawn(move || {
                    let _slot = slot;
                    worker.forward(request, self.action, operation.as_deref(), &body);
                })
                .is_err()
            {
                eprintln!("ap-host: could not start worker conversation forwarding");
            }
        } else {
            worker.forward(request, self.action, operation.as_deref(), &body);
        }
    }

    fn prepare(
        &self,
        db: &mut Handle,
        request: &mut Request,
        lifecycle: Option<&lifecycle::Lifecycle>,
        same_origin: bool,
        home: &Path,
    ) -> Result<(WorkerRecord, Option<String>, Vec<u8>), Failure> {
        let hash = browser_auth::request_session(db, request, lifecycle, same_origin, true)?;
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let node = url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "node")
            .map(|(_, v)| v.into_owned());
        let operation = unique_header(request, "Idempotency-Key").map(|key| key.map(str::to_owned));
        let mut body = Vec::new();
        let limit = match self.action {
            Action::Dequeue(_) => 0,
            Action::Cancel => MAX_CANCEL_BODY,
            _ => BODY_LIMIT,
        };
        if limit != 0 {
            request
                .as_reader()
                .take(limit + 1)
                .read_to_end(&mut body)
                .map_err(|_| (400, "invalid request"))?;
        }
        let restart = matches!(self.action, Action::Restart);
        let restart_id = if restart {
            if body.len() as u64 > limit {
                return Err((400, "invalid request"));
            }
            Some(restart_operation(&body)?)
        } else {
            None
        };
        // Recheck account authority after reading the body. Release the database
        // snapshot before opening the private endpoint or waiting for the worker.
        transaction(db, false, |db| {
            authorize(db, &self.id, node.as_deref(), hash.as_ref(), restart)
        })?;
        if body.len() as u64 > limit {
            // Go's worker proxy reports oversized answers as failed forwards.
            return Err(match self.action {
                Action::Permission | Action::Elicitation => WORKER_FAILED,
                _ => (400, "invalid request"),
            });
        }
        // shortcut: controls require a live worker until native stopped-session launch lands.
        let endpoint = WorkerRecord::load(home, &self.id).map_err(|failure| {
            if restart {
                RESTART_UNAVAILABLE
            } else {
                failure
            }
        })?;
        let operation = if restart {
            restart_id
        } else if self.action.is_prompt() {
            operation.map_err(|_| (400, "invalid Idempotency-Key"))?
        } else {
            operation.ok().flatten()
        };
        Ok((endpoint, operation, body))
    }
}

fn restart_operation(body: &[u8]) -> Result<String, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        operation_id: Option<String>,
        git_identity: Option<String>,
    }

    let mut decoder = serde_json::Deserializer::from_slice(body);
    let input = Option::<Input>::deserialize(&mut decoder).map_err(|_| (400, "invalid request"))?;
    decoder
        .end()
        .map_err(|_| (400, "expected one JSON object"))?;
    if input
        .as_ref()
        .is_some_and(|input| input.git_identity.is_some())
    {
        return Err((
            409,
            "changing the Git identity during restart is unavailable",
        ));
    }
    input
        .and_then(|input| input.operation_id)
        .filter(|id| {
            (16..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .ok_or((400, "restart requires a valid operation_id"))
}

struct DispatchSlot(Arc<AtomicUsize>);

impl DispatchSlot {
    fn take(active: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < limit).then_some(count + 1)
            })
            .ok()?;
        Some(Self(Arc::clone(active)))
    }
}

impl Drop for DispatchSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn authorize(
    db: &mut Handle,
    id: &str,
    node: Option<&str>,
    hash: Option<&[u8; 33]>,
    restart: bool,
) -> Result<(), Failure> {
    let (email, incarnation) = if let Some(hash) = hash {
        let actor = browser_auth::authenticate(db, hash, now_ms()?)
            .map_err(|_| LOGIN)?
            .ok_or(LOGIN)?;
        (actor.email, actor.incarnation)
    } else {
        let actor = lifecycle::local_account(db)?.ok_or(READ_ONLY)?;
        (actor.email, actor.incarnation)
    };
    if !id.starts_with("session-")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(MISSING);
    }
    let session = saved_sessions::lookup(db, id, false, "")?.ok_or(MISSING)?;
    if !session.readable_by(&email, &incarnation) {
        return Err((404, "session not found"));
    }
    if session.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if node.is_some_and(|node| !node.is_empty() && node != session.node_id) {
        return Err((400, "session belongs to another node"));
    }
    let local = integer_query(
        db,
        b"SELECT node_id=? FROM local_node WHERE id=1",
        &[&text_param(&session.node_id)],
    )
    .map_err(|_| UNAVAILABLE)?
        == Some(1);
    if !local
        || session.node_id.is_empty()
        || session.transport != "acp"
        || (!restart && session.ended_at.is_some())
    {
        return Err(MISSING);
    }
    if !session.writable_by_account(&email, &incarnation, hash.is_none()) {
        return Err(READ_ONLY);
    }
    if restart
        && (session.harness == "claude"
            || session.ended_at.is_some()
            || session.closed_at.is_some())
    {
        return Err(RESTART_UNAVAILABLE);
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct WorkerRecord {
    id: String,
    address: SocketAddr,
    secret: String,
}

impl WorkerRecord {
    pub(super) fn load(home: &Path, id: &str) -> Result<Self, Failure> {
        let data = read_private_session_file(home, id, "worker.json")?;
        let record: Self = serde_json::from_slice(&data).map_err(|_| MISSING)?;
        if record.id != id
            || record.address.ip() != Ipv4Addr::LOCALHOST
            || record.address.port() == 0
            || record.secret.len() != 64
            || !record.secret.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(MISSING);
        }
        Ok(record)
    }

    fn forward(&self, request: Request, action: Action, operation: Option<&str>, body: &[u8]) {
        let reply = self
            .send(action, operation, body)
            .unwrap_or_else(|(status, message)| error(status, message));
        let _ = request.respond(secure_headers(reply, true));
    }

    fn send(&self, action: Action, operation: Option<&str>, body: &[u8]) -> Result<Reply, Failure> {
        let bearer = format!("Bearer {}", self.secret);
        if matches!(action, Action::Restart) {
            let response = lifecycle::local_client(Duration::from_secs(120))
                .post(format!("http://{}/restart", self.address))
                .header("Authorization", &bearer)
                .header("Idempotency-Key", operation.ok_or(RESTART_UNAVAILABLE)?)
                .send_empty()
                .map_err(|_| {
                    eprintln!("ap-host: local worker restart outcome unavailable");
                    RESTART_UNAVAILABLE
                })?;
            if response.status().as_u16() != 200 {
                return Err((409, "session restart was rejected"));
            }
            return Ok(add(
                Response::from_data(b"{\"restarted\":true}\n".to_vec()),
                "Content-Type",
                "application/json",
            ));
        }
        let client = lifecycle::local_client(Duration::from_secs(30));
        let mut response = if let Action::Dequeue(queue) = action {
            client
                .delete(format!(
                    "http://{}/conversation/queue/{queue}",
                    self.address
                ))
                .header("Authorization", &bearer)
                .call()
        } else {
            let path = match action {
                Action::Cancel => "cancel",
                Action::Prompt => "prompt",
                Action::PromptImages => "prompt/images",
                Action::Permission => "permission",
                Action::Elicitation => "elicitation",
                Action::Dequeue(_) | Action::Restart => unreachable!(),
            };
            let mut request = client
                .post(format!("http://{}/conversation/{path}", self.address))
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json");
            if let Some(operation) = operation {
                request = request.header("Idempotency-Key", operation);
            }
            request.send(body)
        }
        .map_err(|_| WORKER_FAILED)?;
        let status = response.status();
        if status.is_redirection() {
            return Err(WORKER_FAILED);
        }
        let content_type = response
            .headers()
            .get("Content-Type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let data = response
            .body_mut()
            .with_config()
            .limit(MAX_WORKER_REPLY)
            .read_to_vec()
            .map_err(|_| WORKER_FAILED)?;
        let mut reply = Response::from_data(data).with_status_code(status.as_u16());
        if let Some(content_type) = content_type {
            if let Ok(header) = Header::from_bytes("Content-Type", content_type) {
                reply.add_header(header);
            }
        }
        Ok(reply)
    }
}

pub(super) fn cancel_crew_attempt(
    home: &Path,
    session: &str,
    turn: &str,
    attempt: i64,
) -> Result<(), Failure> {
    let record = WorkerRecord::load(home, session)?;
    record.cancel_crew_prompt(&crew_attempt_id(turn, attempt))
}

pub(super) fn crew_attempt_id(turn: &str, attempt: i64) -> String {
    let digest: String = Sha256::digest(format!("{turn}:{attempt}"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("crew-{digest}")
}

impl WorkerRecord {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn submit_crew_prompt(&self, operation: &str, body: &[u8]) -> Result<(), Failure> {
        let response = self.send(Action::Prompt, Some(operation), body)?;
        if response.status_code() != StatusCode(200) {
            return Err(WORKER_FAILED);
        }
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn proves_crew_delivery(
        &self,
        home: &Path,
        token: &str,
        operation: &str,
        proof: &str,
    ) -> bool {
        use ring::hmac;
        use subtle::ConstantTimeEq;

        let Some(tag) = proof
            .strip_prefix(operation)
            .and_then(|rest| rest.strip_prefix('.'))
        else {
            return false;
        };
        if tag.len() != 64
            || !Self::load(home, &self.id).is_ok_and(|current| {
                current.address == self.address
                    && bool::from(self.secret.as_bytes().ct_eq(current.secret.as_bytes()))
            })
        {
            return false;
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.secret.as_bytes());
        let message = format!("agentpack.crew.delivery.v1\0{token}\0{operation}");
        let expected: String = hmac::sign(&key, message.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        bool::from(expected.as_bytes().ct_eq(tag.as_bytes()))
    }

    pub(super) fn cancel_crew_prompt(&self, operation: &str) -> Result<(), Failure> {
        use std::time::Instant;
        let url = format!(
            "http://{}/conversation/crew-attempts/{operation}",
            self.address
        );
        let bearer = format!("Bearer {}", self.secret);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(WORKER_FAILED);
            }
            let response = lifecycle::local_client(remaining)
                .delete(&url)
                .header("Authorization", &bearer)
                .call()
                .map_err(|_| WORKER_FAILED)?;
            match response.status().as_u16() {
                204 => return Ok(()),
                202 => std::thread::sleep(remaining.min(Duration::from_millis(100))),
                _ => return Err(WORKER_FAILED),
            }
        }
    }
}

pub(super) fn read_private_session_file(
    home: &Path,
    id: &str,
    name: &str,
) -> Result<Vec<u8>, Failure> {
    if !id.starts_with("session-")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(MISSING);
    }
    let mut data = Vec::new();
    open_private_session_file(home, id, name)?
        .take(4097)
        .read_to_end(&mut data)
        .map_err(|_| MISSING)?;
    if data.len() > 4096 {
        return Err(MISSING);
    }
    Ok(data)
}

#[cfg(target_os = "linux")]
fn open_private_session_file(home: &Path, id: &str, name: &str) -> Result<File, Failure> {
    use rustix::fs::{open, openat, Mode, OFlags};
    use std::os::unix::fs::MetadataExt;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let directories = flags | OFlags::DIRECTORY;
    let mut directory = File::from(open(home, directories, Mode::empty()).map_err(|_| MISSING)?);
    let uid = rustix::process::geteuid().as_raw();
    let check = |file: &File| {
        let metadata = file.metadata().map_err(|_| MISSING)?;
        if !private_path(&metadata) || metadata.uid() != uid {
            return Err(MISSING);
        }
        Ok(metadata)
    };
    check(&directory)?;
    for component in ["network", "sessions", id] {
        directory = File::from(
            openat(&directory, component, directories, Mode::empty()).map_err(|_| MISSING)?,
        );
        check(&directory)?;
    }
    let file = File::from(openat(&directory, name, flags, Mode::empty()).map_err(|_| MISSING)?);
    if !check(&file)?.is_file() {
        return Err(MISSING);
    }
    Ok(file)
}

#[cfg(not(target_os = "linux"))]
fn open_private_session_file(home: &Path, id: &str, name: &str) -> Result<File, Failure> {
    let mut directory = home.to_path_buf();
    for component in [None, Some("network"), Some("sessions"), Some(id)] {
        if let Some(component) = component {
            directory.push(component);
        }
        let metadata = directory.symlink_metadata().map_err(|_| MISSING)?;
        if !metadata.is_dir() || !private_path(&metadata) {
            return Err(MISSING);
        }
    }
    let path = directory.join(name);
    let metadata = path.symlink_metadata().map_err(|_| MISSING)?;
    if !metadata.is_file() || !private_path(&metadata) {
        return Err(MISSING);
    }
    File::open(path).map_err(|_| MISSING)
}

#[cfg(unix)]
fn private_path(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

#[cfg(windows)]
fn private_path(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    // The managed home already has an owner-only DACL. Do not follow junctions out of it.
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

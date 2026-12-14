use super::*;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use std::fs::{File, Metadata};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const MISSING: Failure = (404, "session unavailable");
const WORKER_FAILED: Failure = (502, "session unavailable");
const READ_ONLY: Failure = (403, "read-only actor cannot modify this session");
const MAX_CANCEL_BODY: u64 = 4 << 10;
const MAX_WORKER_REPLY: u64 = 4 << 20;
const MAX_ACTIVE_PROMPTS: usize = 8;
const MAX_ACTIVE_ANSWERS: usize = 8;

#[derive(Default)]
pub(super) struct DispatchSlots {
    prompts: Arc<AtomicUsize>,
    answers: Arc<AtomicUsize>,
}

enum Action {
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
        let (id, action) = path
            .strip_prefix("/api/sessions/")?
            .split_once("/conversation/")?;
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
            Action::Prompt | Action::PromptImages | Action::Permission | Action::Elicitation => {
                BODY_LIMIT
            }
        };
        if limit != 0 {
            request
                .as_reader()
                .take(limit + 1)
                .read_to_end(&mut body)
                .map_err(|_| (400, "invalid request"))?;
        }
        // Recheck account authority after reading the body. Release the database
        // snapshot before opening the private endpoint or waiting for the worker.
        transaction(db, false, |db| {
            authorize(db, &self.id, node.as_deref(), hash.as_ref())
        })?;
        if body.len() as u64 > limit {
            // Go's worker proxy reports oversized answers as failed forwards.
            return Err(match self.action {
                Action::Permission | Action::Elicitation => WORKER_FAILED,
                _ => (400, "invalid request"),
            });
        }
        // shortcut: prompts require a live worker until native resume and startup queueing land.
        let endpoint = WorkerRecord::load(home, &self.id)?;
        let operation = if self.action.is_prompt() {
            operation.map_err(|_| (400, "invalid Idempotency-Key"))?
        } else {
            operation.ok().flatten()
        };
        Ok((endpoint, operation, body))
    }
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
        || session.ended_at.is_some()
    {
        return Err(MISSING);
    }
    if !session.writable_by_account(&email, &incarnation, hash.is_none()) {
        return Err(READ_ONLY);
    }
    Ok(())
}

#[derive(Deserialize)]
struct WorkerRecord {
    id: String,
    address: SocketAddr,
    secret: String,
}

impl WorkerRecord {
    fn load(home: &Path, id: &str) -> Result<Self, Failure> {
        if !id.starts_with("session-")
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(MISSING);
        }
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
        let path = directory.join("worker.json");
        let metadata = path.symlink_metadata().map_err(|_| MISSING)?;
        if !metadata.is_file() || !private_path(&metadata) {
            return Err(MISSING);
        }
        let mut data = Vec::new();
        File::open(path)
            .map_err(|_| MISSING)?
            .take(4097)
            .read_to_end(&mut data)
            .map_err(|_| MISSING)?;
        if data.len() > 4096 {
            return Err(MISSING);
        }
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
        let client = lifecycle::local_client(std::time::Duration::from_secs(30));
        let bearer = format!("Bearer {}", self.secret);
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
                Action::Dequeue(_) => unreachable!(),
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
    use std::time::{Duration, Instant};
    let record = WorkerRecord::load(home, session)?;
    let digest: String = Sha256::digest(format!("{turn}:{attempt}"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let url = format!(
        "http://{}/conversation/crew-attempts/crew-{digest}",
        record.address
    );
    let bearer = format!("Bearer {}", record.secret);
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

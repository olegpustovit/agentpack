use super::*;
use serde::Deserialize;
use std::fs::{File, Metadata};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Mutex;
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
static IDENTITY_RESTARTS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];

#[derive(Default)]
pub(super) struct DispatchSlots {
    prompts: Arc<AtomicUsize>,
    answers: Arc<AtomicUsize>,
    restarts: Arc<AtomicUsize>,
}

enum Action {
    Restart,
    Control(&'static str),
    Dequeue(String),
    Prompt,
    PromptImages,
}

impl Action {
    fn is_prompt(&self) -> bool {
        matches!(self, Self::Prompt | Self::PromptImages)
    }
}

pub(super) fn restart(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        #[serde(default)]
        operation_id: Option<String>,
        git_identity: Option<String>,
    }
    let prepared = (|| {
        let input = read_input::<Option<Input>>(&mut request)?.unwrap_or_default();
        let mut operation = input.operation_id.unwrap_or_default();
        if operation.is_empty() && input.git_identity.is_some() {
            operation = sessions::start::random_hex(16)?;
        }
        if !sessions::valid_operation_id(&operation) {
            return Err((400, "restart requires a valid operation_id"));
        }
        let id = call.param("id")?;
        let local = call.caller == Caller::Cli;
        let actor = transaction(g.db, false, |db| {
            authorize(db, &id, call.arg("node"), call, true)?;
            account(db, call)
        })?;
        let asleep = asleep(g.db, &id);
        Ok((id, operation, input.git_identity, actor, local, asleep))
    })();
    let (id, operation, identity, actor, local, asleep) = match prepared {
        Ok(prepared) => prepared,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let Some(slot) = DispatchSlot::take(&g.worker_slots.restarts, MAX_ACTIVE_RESTARTS) else {
        return call.finish(request, Err((503, "too many restart requests")));
    };
    let home = g.archive.home.to_owned();
    let event = Arc::clone(&g.logs.hook.current.borrow());
    if std::thread::Builder::new()
        .name("worker-restart".into())
        .spawn(move || {
            let _slot = slot;
            let result = (|| {
                // Hold the selector lock until the worker has loaded the selected identity.
                let _guard = if let Some(identity) = identity {
                    let index =
                        usize::from(Sha256::digest(id.as_bytes())[0]) % IDENTITY_RESTARTS.len();
                    let guard = IDENTITY_RESTARTS[index].lock().unwrap();
                    save_restart_identity(&id, &operation, &identity, &actor, local)?;
                    Some(guard)
                } else {
                    None
                };
                match WorkerRecord::load(&home, &id) {
                    Ok(worker) => worker.send(Action::Restart, Some(&operation), &[]),
                    // An exited worker's next start loads everything afresh anyway.
                    Err(_) if asleep => Ok(add(
                        Response::from_data(b"{\"restarted\":true}\n".to_vec()),
                        "Content-Type",
                        "application/json",
                    )),
                    Err(_) => Err(RESTART_UNAVAILABLE),
                }
            })();
            if let Err((status, message)) = result {
                if status >= 500 {
                    event.lock().unwrap().fail(message);
                }
            }
            http::respond(
                request,
                result.unwrap_or_else(|(status, message)| error(status, message)),
            );
        })
        .is_err()
    {
        g.logs.hook.fail_msg("could not start worker restart");
    }
}

fn save_restart_identity(
    id: &str,
    operation: &str,
    identity: &str,
    actor: &lifecycle::LocalAccount,
    local: bool,
) -> Result<(), Failure> {
    const FAILED: Failure = (500, "gateway operation failed");
    let mut db = sessions::connection().map_err(|_| FAILED)?;
    transaction(&mut db, true, |db| {
        let row = saved_sessions::lookup(db, id, false, "")?
            .filter(|row| row.archived_at.is_none())
            .ok_or((404, "git identity unavailable"))?;
        if row.node_id != mesh::node_id(db)? {
            return Err((404, "git identity unavailable"));
        }
        if !row.writable_by_account(&actor.email, &actor.incarnation, local) {
            return Err((403, "read-only actor cannot modify this session"));
        }
        let id = text_param(id);
        let operation = text_param(operation);
        let mut existing = None;
        bound_rows(db, DB_PREPARE, b"SELECT identity_id FROM session_git_identity_restarts WHERE session_id=? AND operation_id=?", &[&id, &operation], 1, |cells| {
            existing = Some(db_string(cells)?);
            Ok(())
        }).map_err(|_| FAILED)?;
        if let Some(existing) = existing {
            return if existing == identity {
                Ok(())
            } else {
                Err((
                    400,
                    "this restart operation already selected another git identity",
                ))
            };
        }
        if row.transport == "shell" {
            return Err((400, "shell sessions use the machine's git settings"));
        }
        if !identity.is_empty() {
            let owner = row
                .started_by()
                .filter(|owner| owner.has_account())
                .ok_or((
                    400,
                    "an enabled account is required to select a git identity",
                ))?;
            if integer_query(db, b"SELECT EXISTS(SELECT 1 FROM git_identities i JOIN users u ON u.email=i.account WHERE i.id=? AND i.account=? AND u.disabled=0)", &[&text_param(identity), &text_param(&owner.user)]).map_err(|_| FAILED)? != Some(1) {
                return Err((400, "git identity unavailable for this account"));
            }
        }
        let identity = text_param(identity);
        exec(
            db,
            &[
                b"UPDATE sessions SET git_identity=? WHERE id=?",
                &identity,
                &id,
            ],
        )
        .map_err(|_| FAILED)?;
        exec(db, &[b"INSERT INTO session_git_identity_restarts(session_id,operation_id,identity_id) VALUES(?,?,?)", &id, &operation, &identity]).map_err(|_| FAILED)
    })
}

pub(super) fn prompt(g: &mut Gateway, request: Request, call: &Call) {
    dispatch(g, request, call, Action::Prompt);
}

pub(super) fn images(g: &mut Gateway, request: Request, call: &Call) {
    dispatch(g, request, call, Action::PromptImages);
}

pub(super) fn control(g: &mut Gateway, request: Request, call: &Call) {
    #[cfg(target_os = "linux")]
    let mut request = request;
    #[cfg(target_os = "linux")]
    if g.lifecycle.is_some() {
        if let Some(result) = claude_launch::control(g, &mut request, call) {
            return call.finish(request, result);
        }
    }
    let action = if call.route.worker == "/queue/{queueId}" {
        match call.param("queueId") {
            Ok(id)
                if !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
            {
                Action::Dequeue(id)
            }
            _ => return call.finish(request, Err((404, "not found"))),
        }
    } else {
        Action::Control(call.route.worker)
    };
    // Goal and revert need the worker but send the chat no message that would start it.
    if matches!(call.route.worker, "/goal" | "/revert")
        && call.param("id").is_ok_and(|id| asleep(g.db, &id))
    {
        return wake_and_forward(g, request, call);
    }
    dispatch(g, request, call, action);
}

// An idle chat whose worker exited: the row ended, the chat is only asleep.
fn asleep(db: &mut Handle, id: &str) -> bool {
    integer_query(
        db,
        b"SELECT ended_at<>0 AND closed_at=0 AND CASE WHEN json_valid(state)
            THEN json_extract(state,'$.agent_sleeping') IS 1 ELSE 0 END FROM sessions WHERE id=?",
        &[&text_param(id)],
    )
    .is_ok_and(|found| found == Some(1))
}

fn wake_and_forward(g: &mut Gateway, mut request: Request, call: &Call) {
    let prepared = (|| {
        let id = call.param("id")?;
        transaction(g.db, false, |db| {
            authorize(db, &id, call.arg("node"), call, true)
        })?;
        let mut body = Vec::new();
        request
            .as_reader()
            .take(BODY_LIMIT + 1)
            .read_to_end(&mut body)
            .map_err(|_| (400, "invalid request"))?;
        if body.len() as u64 > BODY_LIMIT {
            return Err((400, "invalid request"));
        }
        let slot = DispatchSlot::take(&g.worker_slots.prompts, MAX_ACTIVE_PROMPTS)
            .ok_or((503, "too many prompt requests"))?;
        let (_, launch) = sessions::resume::claim(g, &id, "", "", false)?;
        if let Some(launch) = launch {
            launch.spawn(g);
        }
        Ok((id.to_string(), body, slot))
    })();
    let (id, body, slot) = match prepared {
        Ok(prepared) => prepared,
        Err(failure) => return call.finish(request, Err(failure)),
    };
    let (home, path) = (g.archive.home.to_owned(), call.route.worker);
    let spawned = std::thread::Builder::new()
        .name("worker-wake".into())
        .spawn(move || {
            let _slot = slot;
            // The worker publishes its endpoint once its agent is connected.
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            loop {
                match WorkerRecord::load(&home, &id) {
                    Ok(worker) => {
                        return worker.forward(request, Action::Control(path), None, &body);
                    }
                    Err((status, message)) if std::time::Instant::now() >= deadline => {
                        return http::respond(request, error(status, message));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
    if spawned.is_err() {
        g.logs.hook.fail_msg("could not wake a sleeping chat");
    }
}

fn dispatch(g: &mut Gateway, mut request: Request, call: &Call, action: Action) {
    let (mut worker, operation, body) =
        match prepare(g.db, &mut request, call, &action, g.archive.home) {
            Ok(prepared) => prepared,
            Err(failure) => return call.finish(request, Err(failure)),
        };
    if action.is_prompt() {
        worker.mentions = match super::conversation::live_prompt_metadata(
            g,
            call,
            &worker.id,
            &body,
            operation.as_deref().unwrap_or_default(),
        ) {
            Ok(mentions) => mentions,
            Err(failure) => return call.finish(request, Err(failure)),
        };
    }
    forward(g, request, action, worker, operation, body);
}

pub(super) fn forward_config(g: &Gateway, request: Request, call: &Call, id: &str, body: Vec<u8>) {
    match WorkerRecord::load(g.archive.home, id) {
        Ok(worker) => forward(g, request, Action::Control("/config"), worker, None, body),
        Err(failure) => call.finish(request, Err(failure)),
    }
}

fn forward(
    g: &Gateway,
    request: Request,
    action: Action,
    worker: WorkerRecord,
    operation: Option<String>,
    body: Vec<u8>,
) {
    let slots = &g.worker_slots;
    let lane = match action {
        Action::Prompt | Action::PromptImages | Action::Control("/config" | "/goal") => Some((
            &slots.prompts,
            MAX_ACTIVE_PROMPTS,
            "too many prompt requests",
        )),
        // An answer may unblock a prompt already using every prompt slot.
        Action::Control("/permission" | "/elicitation") => Some((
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
                worker.forward(request, action, operation.as_deref(), &body);
            })
            .is_err()
        {
            eprintln!("ap-host: could not start worker conversation forwarding");
        }
    } else {
        worker.forward(request, action, operation.as_deref(), &body);
    }
}

fn prepare(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    action: &Action,
    home: &Path,
) -> Result<(WorkerRecord, Option<String>, Vec<u8>), Failure> {
    let id = call.param("id")?;
    let operation = unique_header(request, "Idempotency-Key").map(|key| key.map(str::to_owned));
    let mut body = Vec::new();
    let limit = match action {
        Action::Dequeue(_) => 0,
        Action::Control("/cancel") => MAX_CANCEL_BODY,
        _ => BODY_LIMIT,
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
        authorize(db, &id, call.arg("node"), call, false)
    })?;
    if body.len() as u64 > limit {
        // Go's worker proxy reports oversized answers as failed forwards.
        return Err(match action {
            Action::Control("/permission" | "/elicitation") => WORKER_FAILED,
            _ => (400, "invalid request"),
        });
    }
    // shortcut: controls require a live worker until native stopped-session launch lands.
    let endpoint = WorkerRecord::load(home, &id)?;
    let operation = if action.is_prompt() {
        operation.map_err(|_| (400, "invalid Idempotency-Key"))?
    } else {
        operation.ok().flatten()
    };
    Ok((endpoint, operation, body))
}

pub(super) struct DispatchSlot(Arc<AtomicUsize>);

impl DispatchSlot {
    pub(super) fn take(active: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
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

pub(super) fn authorize(
    db: &mut Handle,
    id: &str,
    node: Option<&str>,
    call: &Call,
    restart: bool,
) -> Result<(), Failure> {
    let actor = account(db, call)?;
    if actor.email.is_empty() {
        return Err(READ_ONLY);
    }
    let (email, incarnation) = (actor.email, actor.incarnation);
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
        || (!restart && session.transport != "acp")
        || (!restart && session.ended_at.is_some())
    {
        return Err(MISSING);
    }
    if !session.writable_by_account(&email, &incarnation, call.caller == Caller::Cli) {
        return Err(READ_ONLY);
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct WorkerRecord {
    id: String,
    #[serde(default)]
    pub(super) pid: u32,
    pub(super) address: SocketAddr,
    pub(super) secret: String,
    #[serde(default)]
    pub(super) crew_delivery: bool,
    #[serde(skip)]
    mentions: Option<String>,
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

    pub(super) fn restart_when_idle(&self, operation: &str) -> Result<(), Failure> {
        lifecycle::local_client(Duration::from_secs(10))
            .post(format!("http://{}/restart?when=idle", self.address))
            .header("Authorization", format!("Bearer {}", self.secret))
            .header("Idempotency-Key", operation)
            .send_empty()
            .map_err(|_| RESTART_UNAVAILABLE)
            .and_then(|response| {
                if response.status().as_u16() == 200 {
                    Ok(())
                } else {
                    Err(RESTART_UNAVAILABLE)
                }
            })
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
                Action::Control(path) => path,
                Action::Prompt => "/prompt",
                Action::PromptImages => "/prompt/images",
                Action::Dequeue(_) | Action::Restart => unreachable!(),
            };
            let mut request = client
                .post(format!("http://{}/conversation{path}", self.address))
                .header("Authorization", &bearer)
                .header("Content-Type", "application/json");
            if let Some(operation) = operation {
                request = request.header("Idempotency-Key", operation);
            }
            if let Some(mentions) = &self.mentions {
                request = request.header("X-Agentpack-Mentions", mentions.as_str());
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
    pub(super) fn steer_prompt(&self, operation: &str, body: &[u8]) -> Result<Vec<u8>, Failure> {
        let response = self.send(Action::Prompt, Some(operation), body)?;
        if response.status_code() != StatusCode(200) {
            return Err(WORKER_FAILED);
        }
        Ok(response.into_reader().into_inner())
    }

    pub(super) fn submit_crew_prompt(
        &self,
        operation: &str,
        images: bool,
        body: &[u8],
    ) -> Result<(), Failure> {
        let action = if images {
            Action::PromptImages
        } else {
            Action::Prompt
        };
        let response = self.send(action, Some(operation), body)?;
        if response.status_code() != StatusCode(200) {
            return Err(WORKER_FAILED);
        }
        Ok(())
    }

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

    // POST /conversation/config with a ConfigSelection; false when the agent refused it.
    pub(super) fn configure(&self, selection: &[u8]) -> Result<bool, Failure> {
        let response = self.send(Action::Control("/config"), None, selection)?;
        Ok(response.status_code() == StatusCode(200))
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
    read_private_session_file_bounded(home, id, name, 4096)
}

pub(super) fn read_private_session_file_bounded(
    home: &Path,
    id: &str,
    name: &str,
    max: usize,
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
        .take(max as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| MISSING)?;
    if data.len() > max {
        return Err(MISSING);
    }
    Ok(data)
}

#[cfg(target_os = "linux")]
fn open_private_session_file(home: &Path, id: &str, name: &str) -> Result<File, Failure> {
    use rustix::fs::{Mode, OFlags, open, openat};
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

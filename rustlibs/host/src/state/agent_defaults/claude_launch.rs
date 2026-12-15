mod elicitation;
mod interaction;
mod stream;

use super::*;
use crate::claude_acp::gateway::{Adapter, PromptEvent, PromptOutcome, Turn, MAX_OPEN_TURN_ROWS};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::fs::{File, Metadata};
use std::io;
use std::net::Shutdown;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};

const MISSING: Failure = (404, "session not found");
const BUSY: Failure = (409, "session already has a worker");
const PREPARE: Failure = (409, "prepare this Claude session with Agentpack first");
const START_FAILED: Failure = (502, "could not start Claude ACP");
const PROMPT_FAILED: Failure = (502, "Claude ACP prompt failed");
const PROMPT_ACTIVE: Failure = (409, "Claude ACP prompt already active");
const INVALID_PROMPT: Failure = (400, "expected a nonempty Claude text prompt");
const MAX_PROMPT_BODY: u64 = 64 << 10;
const MAX_ACTIVE_PROMPTS: usize = 8;

#[derive(Default)]
pub(super) struct Launches {
    running: HashMap<String, Running>,
    slots: Arc<()>,
    browser_events: Arc<stream::Events>,
}

impl Drop for Launches {
    fn drop(&mut self) {
        self.running.clear();
        self.browser_events.close();
    }
}

struct Running {
    admission: Admission,
    socket: UnixStream,
    adapter: Option<Adapter>,
    prompt: Option<ActivePrompt>,
    events: Arc<stream::Events>,
    _lease: File,
}

struct ActivePrompt {
    control: Arc<PromptControl>,
    finished: Receiver<Option<Adapter>>,
    thread: JoinHandle<()>,
}

struct PromptControl {
    id: String,
    turn: Turn,
    interactions: interaction::Broker,
}

#[derive(Clone, PartialEq, Eq)]
struct Admission {
    incarnation: String,
    directory: String,
    project: String,
    mode: String,
    native_id: String,
    code_mode: bool,
    replace: bool,
}

pub(super) fn session_id(path: &str, action: &str) -> Option<String> {
    let encoded = path.strip_prefix("/api/sessions/")?.strip_suffix(action)?;
    let id = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()?;
    valid_session_id(&id).then(|| id.into_owned())
}

fn valid_session_id(id: &str) -> bool {
    id.starts_with("session-")
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl Launches {
    pub(super) fn respond(
        &mut self,
        db: &mut Handle,
        request: &mut Request,
        same_origin: bool,
        home: &Path,
        id: &str,
    ) -> Result<Reply, Failure> {
        if request.method() != &Method::Post {
            return Ok(add(error(405, "Method Not Allowed"), "Allow", "POST"));
        }
        let access = Access::from_request(db, request, same_origin, id, home)?;
        let mut admitted = transaction(db, false, |db| access.check(db))?;
        if request
            .as_reader()
            .take(1)
            .read_to_end(&mut Vec::new())
            .map_err(|_| (400, "invalid request"))?
            != 0
        {
            return Err((400, "launch expects an empty body"));
        }
        if transaction(db, false, |db| access.check(db))? != admitted {
            return Err(PREPARE);
        }
        self.running.retain(|_, entry| entry.refresh());
        if let Some(entry) = self.running.get(id) {
            if entry.admission != admitted {
                return Err(BUSY);
            }
            return Ok(launch_reply(&entry.admission.native_id));
        }
        let cwd = absolute_directory(&admitted.directory).map_err(|_| PREPARE)?;
        let (plugins, lease) = staged_plugins(home, &admitted, &cwd).map_err(|_| PREPARE)?;
        let claude = claude_executable().ok_or(PREPARE)?;
        let adapter = Adapter::start(
            &claude,
            &cwd,
            plugins,
            admitted.replace,
            admitted.code_mode,
            &admitted.native_id,
        )
        .map_err(|_| {
            eprintln!("ap-host: Claude ACP startup failed");
            START_FAILED
        })?;
        if !adapter.running() {
            return Err(START_FAILED);
        }
        let socket = adapter.socket().map_err(|_| START_FAILED)?;
        transaction(db, true, |db| {
            if access.check(db)? != admitted {
                return Err(BUSY);
            }
            checkpoint_launch(db, id, &adapter.native_id)
        })?;
        admitted.native_id.clone_from(&adapter.native_id);
        let reply = launch_reply(&adapter.native_id);
        self.running.insert(
            id.into(),
            Running {
                admission: admitted,
                socket,
                adapter: Some(adapter),
                prompt: None,
                events: Arc::default(),
                _lease: lease,
            },
        );
        self.browser_events.publish(true);
        Ok(reply)
    }

    pub(super) fn stream(&self, db: &mut Handle, id: &str, request: &Request) -> bool {
        self.running.contains_key(id)
            && stream::requested(request)
            && integer_query(
                db,
                b"SELECT archived_at=0 AND closed_at=0 AND ended_at=0 FROM sessions WHERE id=?",
                &[&text_param(id)],
            )
            .is_ok_and(|value| value == Some(1))
    }

    pub(super) fn follow(&self, db: &mut Handle, request: Request, home: &Path, id: String) {
        let entry = &self.running[&id];
        let events = Arc::clone(&entry.events);
        stream::respond(db, request, home, Some(id), events, &self.slots);
    }

    pub(super) fn browser_events(&self, db: &mut Handle, request: Request, home: &Path) {
        stream::respond(
            db,
            request,
            home,
            None,
            Arc::clone(&self.browser_events),
            &self.slots,
        );
    }

    pub(super) fn answer_route(
        &self,
        home: &Path,
        path: &str,
    ) -> Option<(String, interaction::Kind)> {
        let kind = match path.rsplit_once('/')?.1 {
            "permission" => interaction::Kind::Permission,
            "elicitation" => interaction::Kind::Elicitation,
            _ => return None,
        };
        let id = session_id(
            path,
            match kind {
                interaction::Kind::Permission => "/conversation/permission",
                interaction::Kind::Elicitation => "/conversation/elicitation",
            },
        )?;
        self.handles_control(home, &id).then_some((id, kind))
    }

    fn handles_control(&self, home: &Path, id: &str) -> bool {
        self.running.contains_key(id) && no_worker_record(home, id)
    }

    pub(super) fn cancel_route(
        &self,
        home: &Path,
        path: &str,
        request: &Request,
    ) -> Option<String> {
        let id = session_id(path, "/conversation/cancel")?;
        // A prepared Stop always stays on the native path, even if a worker took over.
        (self.handles_control(home, &id) || cancel_ids(request).next().is_some()).then_some(id)
    }

    pub(super) fn cancel(
        &self,
        db: &mut Handle,
        request: &mut Request,
        same_origin: bool,
        home: &Path,
        id: &str,
    ) -> Result<Reply, Failure> {
        if request.method() != &Method::Post {
            return Ok(add(error(405, "Method Not Allowed"), "Allow", "POST"));
        }
        let access = Access::from_request(db, request, same_origin, id, home)?;
        let stale = (409, "This turn is no longer running.");
        let entry = self.running.get(id).ok_or(stale)?;
        if transaction(db, false, |db| access.check(db))? != entry.admission {
            return Err(PREPARE);
        }
        let turn_id = read_cancel(request)?;
        if transaction(db, false, |db| access.check(db))? != entry.admission {
            return Err(PREPARE);
        }
        let prompt = entry
            .prompt
            .as_ref()
            .filter(|prompt| prompt.control.id == turn_id)
            .ok_or(stale)?;
        if !prompt
            .control
            .turn
            .cancel(&entry.socket, &entry.admission.native_id)
        {
            return Err(stale);
        }
        prompt.control.interactions.stop();
        Ok(json_reply(json!({"cancelled":true})))
    }

    pub(super) fn answer(
        &self,
        db: &mut Handle,
        request: &mut Request,
        same_origin: bool,
        home: &Path,
        id: &str,
        kind: interaction::Kind,
    ) -> Result<Reply, Failure> {
        if request.method() != &Method::Post {
            return Ok(add(error(405, "Method Not Allowed"), "Allow", "POST"));
        }
        let access = Access::from_request(db, request, same_origin, id, home)?;
        let entry = self.running.get(id).ok_or(PREPARE)?;
        if transaction(db, false, |db| access.check(db))? != entry.admission {
            return Err(PREPARE);
        }
        let (request_id, value) = kind.read(request)?;
        if transaction(db, false, |db| access.check(db))? != entry.admission {
            return Err(PREPARE);
        }
        let prompt = entry.prompt.as_ref().ok_or(interaction::STALE)?;
        prompt
            .control
            .interactions
            .answer(kind, &request_id, value)?;
        Ok(json_reply(json!({"accepted":true})))
    }

    pub(super) fn prompt(
        &mut self,
        db: &mut Handle,
        mut request: Request,
        same_origin: bool,
        home: &Path,
        id: &str,
    ) {
        if request.method() != &Method::Post {
            let reply = add(error(405, "Method Not Allowed"), "Allow", "POST");
            let _ = request.respond(secure_headers(reply, true));
            return;
        }
        let mut prepare = || {
            let access = Access::from_request(db, &request, same_origin, id, home)?;
            let admitted = transaction(db, false, |db| access.check(db))?;
            let text = read_prompt(&mut request)?;
            if transaction(db, false, |db| access.check(db))? != admitted {
                return Err(PREPARE);
            }
            self.running.retain(|_, entry| entry.refresh());
            let active = self
                .running
                .values()
                .filter(|entry| entry.prompt.is_some())
                .count();
            let entry = self.running.get(id).ok_or(PREPARE)?;
            if entry.admission != admitted {
                return Err(BUSY);
            }
            if entry.prompt.is_some() {
                return Err(PROMPT_ACTIVE);
            }
            if active >= MAX_ACTIVE_PROMPTS {
                return Err((503, "too many Claude ACP prompts"));
            }
            let mut random = [0; 16];
            getrandom::fill(&mut random).map_err(|_| PROMPT_FAILED)?;
            let control = Arc::new(PromptControl {
                id: hex(&random),
                turn: Turn::default(),
                interactions: interaction::Broker::default(),
            });
            Ok((access, admitted, text, control))
        };
        let (access, admitted, text, control) = match prepare() {
            Ok(prepared) => prepared,
            Err((status, message)) => {
                let _ = request.respond(secure_headers(error(status, message), true));
                return;
            }
        };
        let entry = self.running.get_mut(id).unwrap();
        let mut adapter = entry.adapter.take().unwrap();
        let events = Arc::clone(&entry.events);
        let browser_events = Arc::clone(&self.browser_events);
        let (completed, finished) = mpsc::sync_channel(1);
        let prompt = Arc::clone(&control);
        entry.prompt = thread::Builder::new()
            .name("claude-prompt".into())
            .spawn(move || {
                let result = deliver_prompt(
                    &access,
                    &admitted,
                    &mut adapter,
                    &text,
                    &events,
                    &browser_events,
                    &prompt,
                );
                prompt.turn.finish();
                let (reply, keep) = match result {
                    Ok(outcome) if outcome.reusable => (
                        json_reply(json!({"stopReason":outcome.reason})),
                        Some(adapter),
                    ),
                    Ok(outcome) => {
                        drop(adapter);
                        (json_reply(json!({"stopReason":outcome.reason})), None)
                    }
                    Err((status, message)) => {
                        drop(adapter);
                        (error(status, message), None)
                    }
                };
                // Return the adapter before the caller can submit its next turn.
                let _ = completed.send(keep);
                let _ = request.respond(secure_headers(reply, true));
            })
            .map(|thread| ActivePrompt {
                finished,
                thread,
                control,
            })
            .map_err(|_| eprintln!("ap-host: could not start Claude ACP prompt delivery"))
            .ok();
    }
}

impl Running {
    fn refresh(&mut self) -> bool {
        if let Some(prompt) = &self.prompt {
            match prompt.finished.try_recv() {
                Err(TryRecvError::Empty) => return true,
                Ok(Some(adapter)) => self.adapter = Some(adapter),
                _ => {}
            }
            self.prompt = None;
        }
        self.adapter.as_ref().is_some_and(Adapter::running)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(prompt) = self.prompt.take() {
            prompt.control.interactions.stop();
            let _ = prompt.thread.join();
        }
        self.events.close();
    }
}

struct Access {
    hash: [u8; 33],
    id: String,
    node: Option<String>,
    home: PathBuf,
}

impl Access {
    fn from_request(
        db: &mut Handle,
        request: &Request,
        same_origin: bool,
        id: &str,
        home: &Path,
    ) -> Result<Self, Failure> {
        let hash =
            browser_auth::request_session(db, request, None, same_origin, true)?.ok_or(LOGIN)?;
        let query = request.url().split_once('?').map_or("", |(_, query)| query);
        let node = url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "node")
            .map(|(_, node)| node.into_owned());
        Ok(Self {
            hash,
            node,
            id: id.into(),
            home: home.into(),
        })
    }

    fn check(&self, db: &mut Handle) -> Result<Admission, Failure> {
        let admitted = authorize(db, &self.hash, &self.id, self.node.as_deref())?;
        if !no_worker_record(&self.home, &self.id) {
            return Err(BUSY);
        }
        Ok(admitted)
    }
}

fn no_worker_record(home: &Path, id: &str) -> bool {
    let worker = home.join("network/sessions").join(id).join("worker.json");
    matches!(worker.symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound)
}

fn read_prompt(request: &mut Request) -> Result<String, Failure> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        text: String,
    }

    let mut body = Vec::new();
    request
        .as_reader()
        .take(MAX_PROMPT_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|_| INVALID_PROMPT)?;
    if body.len() as u64 > MAX_PROMPT_BODY {
        return Err((413, "Claude prompt body too large"));
    }
    let input: Input = serde_json::from_slice(&body).map_err(|_| INVALID_PROMPT)?;
    if input.text.trim().is_empty() {
        return Err(INVALID_PROMPT);
    }
    Ok(input.text)
}

fn cancel_ids(request: &Request) -> impl Iterator<Item = std::borrow::Cow<'_, str>> {
    let query = request.url().split_once('?').map_or("", |(_, query)| query);
    url::form_urlencoded::parse(query.as_bytes())
        .filter_map(|(key, value)| (key == "prepared_turn").then_some(value))
}

fn read_cancel(request: &mut Request) -> Result<String, Failure> {
    let invalid = (400, "invalid turn cancellation request");
    let mut ids = cancel_ids(request);
    let id = ids
        .next()
        .filter(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or(invalid)?;
    if ids.next().is_some() {
        return Err(invalid);
    }
    let id = id.into_owned();
    drop(ids);
    if request
        .as_reader()
        .take(1)
        .read_to_end(&mut Vec::new())
        .map_err(|_| invalid)?
        != 0
    {
        return Err(invalid);
    }
    Ok(id)
}

fn checkpoint_launch(db: &mut Handle, id: &str, native_id: &str) -> Result<(), Failure> {
    let parameter = text_param(id);
    // A native turn can leave committed rows behind on an abrupt gateway exit.
    // Examine only the bounded tail and leave older and Go-owned turns alone.
    let interrupted = integer_query(
        db,
        br#"SELECT CASE WHEN json_valid(e.body) THEN
               json_extract(e.body,'$.kind')='prompt' AND json_type(e.body,'$.payload.preparedTurnId') IS 'text'
             ELSE 0 END
             FROM sessions s JOIN conversation_events e ON e.session_id=s.id
             WHERE s.id=? AND e.seq BETWEEN s.last_seq-?+1 AND s.last_seq
               AND CASE WHEN json_valid(e.body) THEN
                 json_extract(e.body,'$.kind') IN ('prompt','turn_end','agent_exit')
               ELSE 1 END
             ORDER BY e.seq DESC LIMIT 1"#,
        &[&parameter, &integer(MAX_OPEN_TURN_ROWS)],
    )
    .map_err(|_| prompt_store_failure())? == Some(1);
    if interrupted {
        append_event(db, id, "turn_end", json!({"stopReason":"error"}))?;
    }
    bound_rows(
        db,
        DB_PREPARE,
        b"UPDATE sessions SET agent_session_id=?, conversation_state='idle' WHERE id=?",
        &[&text_param(native_id), &parameter],
        0,
        |_| Ok(()),
    )
    .map_err(|_| prompt_store_failure())
}

fn deliver_prompt(
    access: &Access,
    admitted: &Admission,
    adapter: &mut Adapter,
    text: &str,
    events: &stream::Events,
    browser_events: &stream::Events,
    control: &PromptControl,
) -> Result<PromptOutcome, Failure> {
    let library = libraries::load_pinned("db").map_err(|_| prompt_store_failure())?;
    let mut db = super::super::bootstrap::open(&access.home, &library)
        .map_err(|_| prompt_store_failure())?;
    exec(&mut db, &[b"PRAGMA busy_timeout(1000)"]).map_err(|_| prompt_store_failure())?;
    let mut append = |kind, payload| {
        transaction(&mut db, true, |db| {
            if access.check(db)? != *admitted {
                return Err(PREPARE);
            }
            append_event(db, &access.id, kind, payload)
        })?;
        events.publish(false);
        browser_events.publish(kind != "agent_message_chunk");
        Ok::<(), Failure>(())
    };
    append(
        "prompt",
        json!({"text":{"text":text},"preparedTurnId":control.id}),
    )?;
    let mut failed_write = None;
    let turn = adapter.prompt(text, &control.turn, |event| {
        let result = match event {
            PromptEvent::Text(text) => {
                append("agent_message_chunk", json!({"text":{"text":text}})).map(|_| None)
            }
            PromptEvent::Permission(params) => control
                .interactions
                .permission(params, &mut append)
                .map(Some),
            PromptEvent::Elicitation(params) => control
                .interactions
                .elicitation(params, &mut append)
                .map(Some),
        };
        result.map_err(|failure| {
            failed_write = Some(failure);
            "could not process Claude ACP event".into()
        })
    });
    let reason = turn.as_ref().map_or("error", |outcome| outcome.reason);
    append("turn_end", json!({"stopReason":reason}))?;
    if let Some(failure) = failed_write {
        return Err(failure);
    }
    turn.map_err(|_| {
        eprintln!("ap-host: Claude ACP prompt failed");
        PROMPT_FAILED
    })
}

fn append_event(db: &mut Handle, id: &str, kind: &str, payload: Value) -> Result<(), Failure> {
    let ts = now_ms()?;
    let id = text_param(id);
    let state = match kind {
        "prompt" | "permission_result" | "elicitation_result" => "working",
        "permission_request" | "elicitation" => "needs_you",
        "turn_end" => "idle",
        _ => "",
    };
    let seq = integer_query(
        db,
        b"UPDATE sessions SET last_seq=last_seq+1,last_event_at=max(last_event_at,?),
          conversation_state=coalesce(nullif(?,''),conversation_state)
          WHERE id=? AND last_seq<? RETURNING last_seq",
        &[
            &integer(ts.saturating_mul(1_000_000)),
            &text_param(state),
            &id,
            &integer(i64::MAX - 1),
        ],
    )
    .map_err(|_| prompt_store_failure())?
    .ok_or_else(prompt_store_failure)?;
    let body = json!({"seq":seq,"ts":ts,"kind":kind,"payload":payload});
    bound_rows(
        db,
        DB_PREPARE,
        b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)",
        &[&id, &integer(seq), &text_param(&body.to_string())],
        0,
        |_| Ok(()),
    )
    .map_err(|_| prompt_store_failure())
}

fn prompt_store_failure() -> Failure {
    eprintln!("ap-host: Claude ACP conversation storage failed");
    UNAVAILABLE
}

fn launch_reply(native_id: &str) -> Reply {
    json_reply(json!({"agent_session_id":native_id}))
}

fn json_reply(value: Value) -> Reply {
    add(
        Response::from_string(value.to_string()),
        "Content-Type",
        "application/json",
    )
}

fn authorize(
    db: &mut Handle,
    hash: &[u8],
    id: &str,
    node: Option<&str>,
) -> Result<Admission, Failure> {
    let actor = browser_auth::authenticate(db, hash, now_ms()?)
        .map_err(|_| LOGIN)?
        .ok_or(LOGIN)?;
    let row = saved_sessions::lookup(db, id, true, "")?
        .filter(|row| row.readable(&actor))
        .ok_or(MISSING)?;
    if row.archived_at.is_some() {
        return Err((409, "archived"));
    }
    if !actor.owner || !row.writable_by_account(&actor.email, &actor.incarnation, false) {
        return Err((403, "read-only actor cannot modify this session"));
    }
    let local = lifecycle::local_account(db)?
        .filter(|local| {
            local.owner && local.incarnation == actor.incarnation && local.email == actor.email
        })
        .ok_or(OWNER)?;
    if node.is_some_and(|node| !node.is_empty() && node != row.node_id) {
        return Err((400, "session belongs to another node"));
    }
    let is_local = integer_query(
        db,
        b"SELECT node_id=? FROM local_node WHERE id=1",
        &[&text_param(&row.node_id)],
    )
    .map_err(|_| UNAVAILABLE)?
        == Some(1);
    if !is_local || row.node_id.is_empty() || row.transport != "acp" || row.harness != "claude" {
        return Err(MISSING);
    }
    if row.closed_at.is_some() || row.ended_at.is_some() || row.git_identity.is_some() {
        return Err(PREPARE);
    }
    Ok(Admission {
        incarnation: local.incarnation,
        project: if row.definition_root.is_empty() {
            row.directory.clone()
        } else {
            row.definition_root
        },
        directory: row.directory,
        mode: if row.mode.is_empty() {
            "default".into()
        } else {
            row.mode
        },
        native_id: row.agent_session_id,
        code_mode: row.tools && row.replace_shell,
        replace: row.tools && !row.keep_native_subagents,
    })
}

fn staged_plugins(home: &Path, spec: &Admission, workspace: &Path) -> io::Result<(PathBuf, File)> {
    use std::os::unix::ffi::OsStrExt;
    let owner = home.metadata()?.uid();
    let project = absolute_directory(&spec.project)?;
    let digest = hex(&Sha256::digest(project.as_os_str().as_bytes())[..8]);
    let root = match std::env::var_os("AGENTPACK_STAGING_ROOT") {
        Some(staging) if Path::new(&staging).is_absolute() => {
            PathBuf::from(staging).join("projects").join(&digest)
        }
        Some(_) => return Err(invalid()),
        None => std::env::temp_dir().join(format!("agentpack-{digest}")),
    };
    if !private(&root.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let modes = root.join("modes");
    if !private(&modes.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let mode = if spec.mode == "default" {
        spec.mode.clone()
    } else {
        let name: String = spec
            .mode
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let name = name.trim_matches('-');
        let name = if name.is_empty() { "mode" } else { name };
        format!("{name}-{}", hex(&Sha256::digest(spec.mode.as_bytes())[..4]))
    };
    let definition = if mode == "default" {
        let state = home.join("projects").join(&digest);
        let lock = match regular_owned(&state.join("mutation.lock"), owner) {
            Ok(file) => {
                file.try_lock_shared()?;
                Some(file)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        match state
            .join(crate::pm::frozen::PUBLICATION_JOURNAL)
            .symlink_metadata()
        {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(invalid()),
        }
        lock
    } else {
        None
    };
    let guard = regular_owned(&modes.join(format!("{mode}.current.lock")), owner)?;
    guard.try_lock_shared()?;
    let pointer = regular_owned(&modes.join(format!("{mode}.current")), owner)?;
    let mut name = String::new();
    pointer.take(1025).read_to_string(&mut name)?;
    if name.len() > 1024 {
        return Err(invalid());
    }
    let name = name.trim();
    let suffix = name
        .strip_prefix(&format!("{mode}-g-"))
        .filter(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(invalid)?;
    let stage = modes.join(format!("{mode}-g-{suffix}"));
    let lease = regular_owned(&stage.with_extension("lease"), owner)?;
    lease.try_lock_shared()?;
    if !private(&stage.symlink_metadata()?, owner, true) {
        return Err(invalid());
    }
    let plugins = stage.join("plugins");
    for directory in [&plugins, &plugins.join("agentpack-bundle")] {
        let info = directory.symlink_metadata()?;
        if !info.is_dir() || info.uid() != owner || info.mode() & 0o022 != 0 {
            return Err(invalid());
        }
    }
    regular_owned(
        &plugins.join("agentpack-bundle/agentpack-settings.json"),
        owner,
    )?;
    let recorded = crate::pm::frozen::provenance::verify_claude(
        home, &project, workspace, &stage, &spec.mode, &mode, owner,
    )
    .map_err(|error| {
        eprintln!("ap-host: prepared Claude stage provenance: {error}");
        invalid()
    })?;
    drop(guard);
    drop(definition);
    if !crate::pm::inventory::verify_prepared(&stage, owner, recorded) {
        eprintln!("ap-host: prepared Claude stage inventory verification failed");
        return Err(invalid());
    }
    Ok((plugins, lease))
}

fn absolute_directory(path: &str) -> io::Result<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(invalid());
    }
    let path = path.canonicalize()?;
    if !path.is_dir() {
        return Err(invalid());
    }
    Ok(path)
}

fn regular_owned(path: &Path, owner: u32) -> io::Result<File> {
    if !private(&path.symlink_metadata()?, owner, false) {
        return Err(invalid());
    }
    File::open(path)
}

fn private(info: &Metadata, owner: u32, directory: bool) -> bool {
    info.uid() == owner
        && if directory {
            info.is_dir() && info.mode() & 0o022 == 0
        } else {
            info.is_file() && info.mode() & 0o022 == 0
        }
}

fn invalid() -> io::Error {
    io::Error::other("invalid prepared Claude staging")
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn claude_executable() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let executable = ["CLAUDE_CODE_EXECUTABLE", "CLAUDE_CODE_PATH"]
        .into_iter()
        .find_map(|name| std::env::var_os(name).filter(|path| !path.is_empty()))
        .unwrap_or_else(|| "claude".into());
    let executable = Path::new(&executable);
    let resolved = if executable.components().count() > 1 || executable.is_absolute() {
        executable.canonicalize().ok()?
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|path| path.join(executable))
            .find(|path| {
                path.metadata()
                    .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
            })?
            .canonicalize()
            .ok()?
    };
    resolved
        .metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
        .then_some(resolved)
}

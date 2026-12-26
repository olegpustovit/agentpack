// The Crew turn dispatcher (Go's crew.Service.Run and execute) and the chat runtime that runs one
// turn in an owner-bound code-mode chat (Go's ChatRuntime.RunCrewTurn).
use super::attempt::{Attempt, NO_ATTEMPT};
use super::*;
use crate::gateway::crew_tool_auth::Dispatch;
use crate::state::obs::runtime::Runtime;
use credentials::agent_login::AgentAccountRow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wakes::Signal;
use worker_conversation::WorkerRecord;

const CONCURRENT: usize = 4;
const TICK: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(250);
// sessionStartTimeout: a cold chat launch may download its adapter before the handshake.
const STARTUP: Duration = Duration::from_secs(7 * 60);
const TASK: &str = "gateway.crew";

fn poll_interval(default: Duration) -> Duration {
    #[cfg(any(debug_assertions, test))]
    if std::env::var_os("AGENTPACK_TEST_HOME").is_some() {
        if let Some(ms) = std::env::var("AGENTPACK_TEST_CREW_POLL")
            .ok()
            .and_then(|value| value.strip_suffix("ms")?.parse().ok())
            .filter(|&ms| ms > 0)
        {
            return Duration::from_millis(ms);
        }
    }
    default
}

struct Pending {
    account: String,
    id: String,
    thread: String,
    agent: String,
    trigger: i64,
    status: String,
    attempt: i64,
    session: String,
    steer: Value,
}

fn scan_pending(row: &mut &[u8]) -> Result<Pending, String> {
    Ok(Pending {
        account: db_string(row)?,
        id: db_string(row)?,
        thread: db_string(row)?,
        agent: db_string(row)?,
        trigger: take_integer(row)?,
        status: db_string(row)?,
        attempt: take_integer(row)?,
        session: db_string(row)?,
        steer: serde_json::from_str(&db_string(row)?).map_err(|_| "invalid Crew steer")?,
    })
}

// CrewPendingTurns: queued and running turns on threads this gateway owns, running first.
const PENDING: &str = "SELECT account,id,thread_id,agent_id,trigger_seq,json_extract(execution,'$.status'),
    coalesce(json_extract(execution,'$.attempt'),0),coalesce(json_extract(execution,'$.session_id'),''),
    coalesce(json_extract(execution,'$.steer'),'null')
    FROM crew_turns WHERE json_extract(execution,'$.status') IN ('queued','running')
    AND account<>'' AND account IN (SELECT incarnation FROM users WHERE disabled=0)
    AND thread_id IN (SELECT id FROM crew_threads WHERE node_id=(SELECT node_id FROM local_node WHERE id=1))
    ORDER BY CASE json_extract(execution,'$.status') WHEN 'running' THEN 0 ELSE 1 END, chain_depth>1 DESC, trigger_seq,id";

// One turn per thread runs at a time; the slot stays taken until its runner drains.
pub(super) struct Slot {
    pub(super) account: String,
    pub(super) turn: String,
    pub(super) progress: String,
    pub(super) skill_saved: bool,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) outcome: Arc<Mutex<()>>,
}

type Slots = Arc<Mutex<HashMap<String, Slot>>>;

#[derive(Clone, Default)]
pub(in crate::gateway) struct Dispatcher {
    wake: Signal,
    pub(super) slots: Slots,
    pub(super) posting: Arc<Mutex<()>>,
    pub(super) posts: Arc<std::sync::atomic::AtomicUsize>,
    pub(super) builds: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl Dispatcher {
    pub(super) fn notify(&self) {
        self.wake.notify();
    }
}

pub(in crate::gateway) fn progress(g: &mut Gateway, request: Request, call: &Call) {
    let slots = g.turns.slots.clone();
    call.read_state(g, request, move |db, _, call| {
        let id = call.param("id")?;
        let reply = respond(transaction(db, false, |db| {
            let account = account(db, call)?;
            thread(db, &account, &text_param(&id))?;
            let (turn, progress, cancel) = {
                let slots = slots.lock().map_err(|_| crew_failure())?;
                let Some(slot) = slots.get(&id).filter(|slot| {
                    text_param(&slot.account) == account
                        && !slot.progress.is_empty()
                        && !slot.cancel.load(Ordering::Acquire)
                }) else {
                    return Ok(None);
                };
                (slot.turn.clone(), slot.progress.clone(), slot.cancel.clone())
            };
            if !live(db, &account, &turn)? || cancel.load(Ordering::Acquire) {
                return Ok(None);
            }
            render(&serde_json::json!({"turn_id":turn,"text":progress})).map(Some)
        }))?;
        Ok(add(reply, "Cache-Control", "no-store"))
    });
}

/// Runs queued turns of threads this gateway owns until the gateway stops (gateway.crew).
pub(in crate::gateway) fn spawn(
    home: PathBuf,
    stop: Arc<AtomicBool>,
    logs: Arc<Runtime>,
    sessions: sessions::Sessions,
    accounts: Arc<Mutex<Vec<AgentAccountRow>>>,
    mut caught_up: impl FnMut(&mut Handle) -> bool + Send + 'static,
) -> Dispatcher {
    let (sender, signals) = std::sync::mpsc::sync_channel(1);
    let signal = Signal(Some(sender));
    let wake = signal.clone();
    let spawn_logs = Arc::clone(&logs);
    let dispatcher = Dispatcher {
        wake: signal,
        ..Dispatcher::default()
    };
    let slots = dispatcher.slots.clone();
    let posting = dispatcher.posting.clone();
    let run = move || {
        let tick = poll_interval(TICK);
        let mut db = None;
        let mut builds_repaired = false;
        while !stop.load(Ordering::Relaxed) {
            if db.is_none() {
                db = crate::libraries::load_pinned("db")
                    .and_then(|library| crate::state::bootstrap::open(&home, &library))
                    .ok();
            }
            match db.as_mut() {
                Some(db) => {
                    let ready = caught_up(db);
                    let turns = Turns {
                        home: &home,
                        logs: &logs,
                        sessions: &sessions,
                        accounts: &accounts,
                        slots: &slots,
                        wake: &wake,
                    };
                    if let Ok(_post) = posting.try_lock() {
                        if ready {
                            match builds::reconcile(db, &logs, !builds_repaired) {
                                Ok(repaired) => builds_repaired |= repaired,
                                Err(_) => replication::failure(
                                    &logs,
                                    "crew.reconcile_builds",
                                    "list Builds",
                                ),
                            }
                        }
                        if turns.tick(db, ready).is_err() {
                            replication::failure(&logs, TASK, "read_queue");
                        }
                    }
                }
                None => replication::failure(&logs, TASK, "open state"),
            }
            match signals.recv_timeout(tick) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(tick),
            }
        }
        // Like Go's Run, stop waits for turns to drain; each sees the stop as a cancel.
        for slot in slots.lock().unwrap().values() {
            slot.cancel.store(true, Ordering::Release);
        }
        while !slots.lock().unwrap().is_empty() {
            std::thread::sleep(POLL);
        }
    };
    if std::thread::Builder::new()
        .name(TASK.into())
        .spawn(run)
        .is_err()
    {
        replication::failure(&spawn_logs, TASK, "start turn dispatcher");
        return Dispatcher::default();
    }
    dispatcher
}

struct Turns<'a> {
    home: &'a Path,
    logs: &'a Arc<Runtime>,
    sessions: &'a sessions::Sessions,
    accounts: &'a Arc<Mutex<Vec<AgentAccountRow>>>,
    slots: &'a Slots,
    wake: &'a Signal,
}

impl Turns<'_> {
    fn tick(&self, db: &mut Handle, ready: bool) -> Result<(), Failure> {
        let mut active = self.slots.lock().unwrap();
        for slot in active.values() {
            // ValidateCrewTurn: a stopped thread, removed member or finished row cancels the attempt.
            if transaction(db, false, |db| live(db, &text_param(&slot.account), &slot.turn)) == Ok(false) {
                slot.cancel.store(true, Ordering::Release);
            }
        }
        if !ready {
            return Ok(());
        }
        let pending = transaction(db, false, |db| rows(db, PENDING, &[], 9, scan_pending))?;
        for p in pending {
            if active.contains_key(&p.thread) {
                continue;
            }
            if p.status == "running" {
                // A previous dispatcher may have sent a prompt. Replaying could duplicate its effects.
                let attempt = Attempt::new(
                    &p.session, &p.account, &p.thread, &p.agent, &p.id, p.attempt,
                );
                let result = match Dispatch::reconcile(db, &attempt) {
                    Err(NO_ATTEMPT) => attempt.abandon(db, "interrupted", None),
                    result => result,
                };
                match result {
                    Ok(()) | Err(NO_ATTEMPT | write::CONFLICT) => {}
                    Err(_) => replication::failure(
                        self.logs,
                        "crew.reconcile_turn",
                        "crew operation failed",
                    ),
                }
                continue;
            }
            if active.len() >= CONCURRENT {
                break;
            }
            match transaction(db, true, |db| route(db, &p)) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => {
                    replication::failure(self.logs, "crew.claim_turn", "crew operation failed");
                    return Ok(());
                }
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let outcome = Arc::new(Mutex::new(()));
            let slot = Slot {
                account: p.account.clone(),
                turn: p.id.clone(),
                progress: String::new(),
                skill_saved: false,
                cancel: Arc::clone(&cancel),
                outcome: outcome.clone(),
            };
            let thread = p.thread.clone();
            let accounts = Arc::clone(self.accounts);
            let (home, logs, sessions, slots, wake) = (
                self.home.to_owned(),
                Arc::clone(self.logs),
                self.sessions.clone(),
                Arc::clone(self.slots),
                self.wake.clone(),
            );
            let runner = move || {
                if execute(&home, &logs, &sessions, &accounts, &p, &cancel, &outcome).is_err() {
                    replication::failure(&logs, "crew.turn", "commit crew outcome");
                }
                let skill_saved = slots
                    .lock()
                    .unwrap()
                    .get(&p.thread)
                    .is_some_and(|slot| slot.skill_saved);
                if skill_saved && reload_skills(&home, &logs, &p).is_err() {
                    replication::failure(&logs, "crew.reload_skills", "list Crew chats");
                }
                slots.lock().unwrap().remove(&p.thread);
                wake.notify();
            };
            active.insert(thread.clone(), slot);
            if std::thread::Builder::new()
                .name("crew.turn".into())
                .spawn(runner)
                .is_err()
            {
                active.remove(&thread);
                replication::failure(self.logs, "crew.turn", "start crew turn");
            }
        }
        Ok(())
    }
}

fn live(db: &mut Handle, account: &[u8], turn: &str) -> Result<bool, Failure> {
    Ok(integer_query(db, b"SELECT EXISTS(SELECT 1 FROM crew_turns t
        JOIN crew_threads h ON h.id=t.thread_id AND h.account=t.account
        JOIN crew_members m ON m.thread_id=t.thread_id AND m.account=t.account AND m.agent_id=t.agent_id
        WHERE t.account=? AND t.id=? AND json_extract(t.execution,'$.status') IN ('queued','running')
        AND h.node_id=(SELECT node_id FROM local_node WHERE id=1) AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0
        AND json_type(m.spec,'$.active')='true')", &[account, &text_param(turn)])
        .map_err(|_| crew_failure())? == Some(1))
}

fn reload_skills(home: &Path, logs: &Runtime, p: &Pending) -> Result<(), Failure> {
    let mut db = sessions::connection().map_err(|_| crew_failure())?;
    let directory = workspace(home, &p.agent)?;
    let chats = rows(
        &mut db,
        "SELECT id FROM sessions WHERE directory=? AND transport='acp' AND crew_link<>''
        AND ended_at=0 AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)
        AND CASE WHEN json_valid(started_by) THEN json_extract(started_by,'$.incarnation')=? END",
        &[
            &text_param(&directory.to_string_lossy()),
            &text_param(&p.account),
        ],
        1,
        db_string,
    )?;
    let op = format!("crew-skill-{}", new_id()?);
    for chat in chats {
        if WorkerRecord::load(home, &chat)
            .and_then(|worker| worker.restart_when_idle(&op))
            .is_err()
        {
            replication::failure(logs, "crew.reload_skills", "restart Crew chat when idle");
        }
    }
    Ok(())
}

// ClaimCrewTurn's routing: a thread with a running turn is busy, and a turn whose thread was
// archived or whose agent left is canceled (CancelCrewQueued). Admission claims the attempt.
fn route(db: &mut Handle, p: &Pending) -> Result<bool, Failure> {
    let (account, thread) = (text_param(&p.account), text_param(&p.thread));
    if integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM crew_turns WHERE account=? AND thread_id=?
        AND json_extract(execution,'$.status')='running')",
        &[&account, &thread],
    )
    .map_err(|_| crew_failure())?
        == Some(1)
    {
        return Ok(false);
    }
    write::mutate(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,
        '$.rev',json_extract(execution,'$.rev')+1) WHERE account=?2 AND id=? AND json_extract(execution,'$.status')='queued'
        AND (NOT EXISTS (SELECT 1 FROM crew_threads h WHERE h.account=?2 AND h.id=crew_turns.thread_id
            AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0)
        OR NOT EXISTS (SELECT 1 FROM crew_members m WHERE m.account=?2 AND m.thread_id=crew_turns.thread_id
            AND m.agent_id=crew_turns.agent_id AND json_type(m.spec,'$.active')='true'))",
        &integer(now_ms().map_err(|_| crew_failure())?), &account, &text_param(&p.id)])?;
    Ok(integer_query(db, b"SELECT changes()", &[]).map_err(|_| crew_failure())? == Some(0))
}

// Why a turn ends before its prompt is admitted. Only a canceled one leaves no failure record.
enum Stop {
    Canceled,
    Failed(&'static str),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Stop::Failed(failure.1)
    }
}

fn execute(
    home: &Path,
    logs: &Arc<Runtime>,
    sessions: &sessions::Sessions,
    accounts: &Mutex<Vec<AgentAccountRow>>,
    p: &Pending,
    cancel: &AtomicBool,
    outcome: &Mutex<()>,
) -> Result<(), Failure> {
    let mut db = sessions::connection().map_err(|_| crew_failure())?;
    let account = text_param(&p.account);
    let (agent, thread_row) = transaction(&mut db, false, |db| {
        Ok((
            agents::agent(db, &account, &p.agent)?,
            thread(db, &account, &text_param(&p.thread))?,
        ))
    })?;
    let (harness, model, reason) = pick::harness(&mut db, home, accounts, &agent, &thread_row);
    let mut session = String::new();
    let stop = match harness.as_deref() {
        Err(message) => Stop::Failed(message),
        Ok(harness) => match prepare(
            &mut db,
            home,
            logs,
            sessions,
            p,
            &agent,
            &thread_row,
            (harness, &model, &reason),
            cancel,
            &mut session,
        ) {
            Err(stop) => stop,
            Ok((prompt, receipt, selection)) => {
                let attempt = Attempt::new(
                    &session,
                    &p.account,
                    &p.thread,
                    &p.agent,
                    &p.id,
                    p.attempt + 1,
                );
                let admitted = copy_images(&mut db, home, p, &session).and_then(|images| {
                    let dispatch =
                        Dispatch::admit(&mut db, home, attempt, &receipt, Some(&selection))?;
                    dispatch.submit(&(where_prompt() + &prompt), &images)?;
                    Ok(dispatch)
                });
                match admitted {
                    Ok(dispatch) => return drain(&mut db, &dispatch, cancel, outcome),
                    Err(failure) => Stop::from(failure),
                }
            }
        },
    };
    let status = match stop {
        Stop::Failed(reason) => {
            replication::failure(logs, "crew.turn", reason);
            if cancel.load(Ordering::Acquire) {
                "interrupted"
            } else {
                "failed"
            }
        }
        Stop::Canceled => "interrupted",
    };
    let bare = harness.as_ref().ok().map(|harness| {
        serde_json::to_string(&prompt::Receipt::bare(
            &p.id, &p.agent, harness, &model, &reason,
        ))
        .unwrap_or_default()
    });
    let attempt = Attempt::new(
        &session,
        &p.account,
        &p.thread,
        &p.agent,
        &p.id,
        p.attempt + 1,
    );
    match attempt.abandon(&mut db, status, bare.as_deref()) {
        Ok(()) | Err(NO_ATTEMPT) => Ok(()),
        Err(failure) => Err(failure),
    }
}

fn copy_images(
    db: &mut Handle,
    home: &Path,
    p: &Pending,
    session: &str,
) -> Result<Vec<Value>, Failure> {
    use worker::conversation::{blobs, prompt::MAX_IMAGES};
    let images = rows(
        db,
        "SELECT coalesce(json_extract(body,'$.images'),'[]') FROM crew_items
        WHERE account=? AND thread_id=? AND seq=?",
        &[
            &text_param(&p.account),
            &text_param(&p.thread),
            &integer(p.trigger),
        ],
        1,
        |row| decode::<Vec<Image>>(&db_string(row)?),
    )?
    .pop()
    .ok_or(NOT_FOUND)?;
    if images.len() > MAX_IMAGES {
        return Err(INVALID);
    }
    if images.is_empty() {
        return Ok(Vec::new());
    }
    let from = blob_dir(home, &p.thread)?;
    let to = home.join("network").join("sessions").join(session);
    images.into_iter().map(|image| {
        let data = blobs::load(&from, &image.sha).map_err(|_| (400, "read crew attachment"))?;
        blobs::save(db, &to, &data)?;
        Ok(serde_json::json!({"sha": image.sha, "name": image.name, "width": image.width, "height": image.height}))
    }).collect()
}

// The prompt runs until it finishes or Crew cancels it.
fn drain(
    db: &mut Handle,
    dispatch: &Dispatch<'_>,
    cancel: &AtomicBool,
    outcome: &Mutex<()>,
) -> Result<(), Failure> {
    let interval = poll_interval(POLL);
    loop {
        if cancel.load(Ordering::Acquire) {
            if dispatch.interrupt(db).is_err() {
                let _ = dispatch.stop();
            }
            return Ok(());
        }
        let finished = {
            let _guard = outcome.lock().map_err(|_| crew_failure())?;
            dispatch.finish(db)
        };
        match finished {
            Ok(true) | Err(NO_ATTEMPT) => return Ok(()),
            Ok(false) => std::thread::sleep(interval),
            Err(_) => return dispatch.interrupt(db),
        }
    }
}

// Start the chat, then admit context after startup: the prompt and its receipt.
#[allow(clippy::too_many_arguments)]
fn prepare(
    db: &mut Handle,
    home: &Path,
    logs: &Arc<Runtime>,
    sessions: &sessions::Sessions,
    p: &Pending,
    agent: &agents::Agent,
    thread_row: &Thread,
    (harness, model, reason): (&str, &str, &str),
    cancel: &AtomicBool,
    session: &mut String,
) -> Result<
    (
        String,
        serde_json::Map<String, Value>,
        memory::MemorySelection,
    ),
    Stop,
> {
    *session = chat(db, home, logs, sessions, p, &agent.name, harness)?;
    let worker = wait_ready(db, home, session, cancel)?;
    let model = configure_model(db, &worker, session, model)?;
    let (prompt, mut receipt, selection) = transaction(db, false, |db| {
        let turn = prompt::Turn {
            account: &p.account,
            id: &p.id,
            thread: &p.thread,
            trigger: p.trigger,
            steer: &p.steer,
        };
        prompt::build(db, &turn, agent, thread_row)
    })?;
    (receipt.harness, receipt.model, receipt.harness_reason) =
        (harness.into(), model, reason.into());
    match serde_json::to_value(&receipt) {
        Ok(Value::Object(map)) => Ok((prompt, map, selection)),
        _ => Err(Stop::Failed("encode crew receipt")),
    }
}

// crewChat: the agent's turn chat for this thread, started, resumed or reused.
fn chat(
    db: &mut Handle,
    home: &Path,
    logs: &Arc<Runtime>,
    sessions: &sessions::Sessions,
    p: &Pending,
    name: &str,
    harness: &str,
) -> Result<String, Stop> {
    let account = text_param(&p.account);
    let email = rows(
        db,
        "SELECT email FROM users WHERE incarnation=? AND disabled=0 AND role='owner'",
        &[&account],
        1,
        db_string,
    )?
    .pop()
    .ok_or(Stop::Failed("resolve crew owner"))?;
    let directory = workspace(home, &p.agent)?;
    let directory = directory.to_string_lossy();
    // session.CrewLink as Go marshals it.
    let quote =
        |text: &str| saved_sessions::escape_json(&serde_json::to_string(text).unwrap_or_default());
    let link = format!(
        r#"{{"turn_chat":true,"thread_id":{},"agent_id":{}}}"#,
        quote(&p.thread),
        quote(&p.agent)
    );
    // Resume only a chat that started; a failed start leaves a row without a native session.
    let found = rows(db, "SELECT id,ended_at,closed_at,tools FROM sessions WHERE node_id=(SELECT node_id FROM local_node WHERE id=1)
        AND directory=? AND harness=? AND crew_link=? AND archived_at=0 AND agent_session_id!=''
        AND (crew_link='' AND account_private=0 OR CASE WHEN json_valid(started_by) THEN coalesce(json_extract(started_by,'$.incarnation')=nullif(?,''),0) ELSE 0 END)
        ORDER BY started_at DESC LIMIT 1", &[&text_param(&directory), &text_param(harness), &text_param(&link), &account], 4,
        |row| Ok((db_string(row)?, take_integer(row)?, take_integer(row)?, take_integer(row)?)))?.pop();
    let launch = match found {
        None => {
            let (id, launch) = sessions::start::crew_chat(
                db,
                home,
                (&p.account, &email),
                &directory,
                harness,
                name,
                &link,
                None,
            )?;
            if let Some(launch) = launch {
                launch.spawn_with(Arc::clone(logs), sessions.clone());
            }
            return Ok(id);
        }
        Some((id, ended, _, _)) if ended != 0 => {
            let (_, launch) = sessions::resume::claim_in(db, home, sessions, &id, "", "", false)?;
            (id, launch)
        }
        Some((_, _, closed, _)) if closed != 0 => return Err(Stop::Failed("crew chat is closing")),
        Some((_, _, _, 0)) => {
            return Err(Stop::Failed(
                "enable Agentpack tools in the crew chat to run another turn",
            ))
        }
        Some((id, ..)) => (id, None),
    };
    if let Some(launch) = launch.1 {
        launch.spawn_with(Arc::clone(logs), sessions.clone());
    }
    Ok(launch.0)
}

// Startup has its own budget; a chat that ends before it accepts the prompt fails the turn.
fn wait_ready(
    db: &mut Handle,
    home: &Path,
    id: &str,
    cancel: &AtomicBool,
) -> Result<WorkerRecord, Stop> {
    let deadline = Instant::now() + STARTUP;
    let interval = poll_interval(POLL);
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(Stop::Canceled);
        }
        let (state, ended) = rows(
            db,
            "SELECT conversation_state,ended_at FROM sessions WHERE id=?",
            &[&text_param(id)],
            2,
            |row| Ok((db_string(row)?, take_integer(row)?)),
        )?
        .pop()
        .ok_or(Stop::Failed("crew chat disappeared"))?;
        if ended != 0 {
            return Err(Stop::Failed("crew chat ended before accepting a prompt"));
        }
        if state != "starting" {
            if let Ok(worker) = WorkerRecord::load(home, id) {
                return Ok(worker);
            }
        }
        if Instant::now() >= deadline {
            return Err(Stop::Failed("crew chat did not start"));
        }
        std::thread::sleep(interval);
    }
}

// configureCrewModel: keep the chat's current model, or switch to the one the agent asks for.
fn configure_model(
    db: &mut Handle,
    worker: &WorkerRecord,
    id: &str,
    want: &str,
) -> Result<String, Stop> {
    let raw = rows(db, "SELECT json_extract(body,'$.payload') FROM conversation_events WHERE session_id=? AND kind='agent_configuration'
        ORDER BY seq DESC LIMIT 1", &[&text_param(id)], 1, db_string)?.pop().unwrap_or_default();
    let config: Value = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&raw).map_err(|_| Stop::Failed("decode crew chat configuration"))?
    };
    let options = config["configOptions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let Some(option) = options
        .iter()
        .find(|o| o["category"] == "model" || o["id"] == "model")
    else {
        return if want.is_empty() {
            Ok(String::new())
        } else {
            Err(Stop::Failed("crew chat did not advertise a model option"))
        };
    };
    let current = option["currentValue"].as_str().unwrap_or_default();
    if want.is_empty() || current == want {
        return Ok(current.to_owned());
    }
    let choice =
        serde_json::json!({"key": option["id"].as_str().unwrap_or_default(), "value": want});
    if !worker.configure(choice.to_string().as_bytes())? {
        return Err(Stop::Failed("crew chat rejected model selection"));
    }
    Ok(want.to_owned())
}

// crewWhere tells a crew agent which machine its tools act on, so it does the work instead of handing it back.
fn where_prompt() -> String {
    let (name, dns) = mesh::self_names();
    let quote = |text: &str| serde_json::to_string(text).unwrap_or_default();
    let mut place = quote(&name);
    if !dns.is_empty() && dns != name {
        place += &format!(" (Tailscale name {})", quote(&dns));
    }
    format!("You run in an Agentpack code-mode chat on the machine {place}. In execute, tools.sh runs shell commands on this machine as the owner, \
        Agentpack tools take node to act on another mesh machine. Coordinate project work through the Build workflow below. \
        Use your tools for other work and ask the owner when you need their decision.\n\n")
}

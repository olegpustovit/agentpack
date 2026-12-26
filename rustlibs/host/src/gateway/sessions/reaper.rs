// gateway.reaper: settle workers that died while this gateway runs, finish chats closed on another
// machine, and end starts the previous gateway left behind.
use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

type CatchUp = dyn Fn(&mut Handle) -> bool + Send + Sync;
type InstallSignIns = dyn Fn(&mut Handle, &Path, &obs::runtime::Runtime) + Send + Sync;

#[derive(Clone)]
pub(in crate::gateway) struct AutoResume {
    caught_up: Arc<CatchUp>,
    install_sign_ins: Arc<InstallSignIns>,
    stop: Arc<AtomicBool>,
}

impl AutoResume {
    pub(in crate::gateway) fn new(
        stop: Arc<AtomicBool>,
        caught_up: impl Fn(&mut Handle) -> bool + Send + Sync + 'static,
        install_sign_ins: impl Fn(&mut Handle, &Path, &obs::runtime::Runtime) + Send + Sync + 'static,
    ) -> Self {
        Self {
            stop,
            caught_up: Arc::new(caught_up),
            install_sign_ins: Arc::new(install_sign_ins),
        }
    }
}

pub(in crate::gateway) enum Probe {
    Alive,
    Slow,
    Dead,
}

const INTERVAL: Duration = Duration::from_secs(15);
const INTERRUPTED_START_GRACE: i64 = 2 * 60 * 1_000_000_000;

// As Go's startup, before serving: settle what died while no gateway ran and end leftover starts.
// Then reap on an interval (AGENTPACK_TEST_REAP_INTERVAL, "<n>ms", shortens it for parity tests).
pub(in crate::gateway) fn spawn(
    home: std::path::PathBuf,
    sessions: Sessions,
    logs: Arc<obs::runtime::Runtime>,
    auto_resume: AutoResume,
) {
    // As Go's startup, before the gateway serves: settle what died while no gateway ran,
    // then end leftover starts. Endpoints registered after this wait for the next pass.
    let Ok(mut db) = connection() else {
        return fail(&logs, "gateway.reaper", "open state");
    };
    let mut verified = HashMap::new();
    reap(
        &mut db,
        &home,
        &sessions,
        &logs,
        &auto_resume,
        &mut verified,
    );
    if let Err(e) = end_leftover_starts(&mut db, &home, &sessions, &logs) {
        fail(&logs, "end_leftover_starts", &e);
    }
    let interval = std::env::var("AGENTPACK_TEST_REAP_INTERVAL")
        .ok()
        .and_then(|v| v.strip_suffix("ms").and_then(|n| n.parse().ok()))
        .map_or(INTERVAL, Duration::from_millis);
    drop(db);
    let spawned = std::thread::Builder::new()
        .name("reaper".into())
        .spawn(move || {
            // A database handle stays on the thread that opened it.
            let Ok(mut db) = connection() else {
                return fail(&logs, "gateway.reaper", "open state");
            };
            while !auto_resume.stop.load(Ordering::Acquire) {
                std::thread::sleep(interval);
                reap(
                    &mut db,
                    &home,
                    &sessions,
                    &logs,
                    &auto_resume,
                    &mut verified,
                );
            }
        });
    if spawned.is_err() {
        eprintln!("ap-host: could not start the session reaper");
    }
}

fn fail(logs: &obs::runtime::Runtime, name: &str, message: &str) {
    let mut event = obs::Event::new(&logs.node, "gateway", "background", name, "");
    event.fail(message);
    logs.record(event);
}

fn rows(db: &mut Handle, filter: &str, params: &[&[u8]]) -> Result<Vec<(SessionRow, i64)>, String> {
    let sql = format!(
        "SELECT {} FROM sessions WHERE {filter}",
        saved_sessions::COLUMNS
    );
    let mut out = Vec::new();
    saved_sessions::query_rows(db, &sql, params, "", |row, last_used| {
        out.push((row, last_used))
    })
    .map_err(|(_, m)| m.to_owned())?;
    Ok(out)
}

fn worker_path(home: &Path, id: &str) -> std::path::PathBuf {
    home.join("network")
        .join("sessions")
        .join(id)
        .join("worker.json")
}

// endLeftoverStarts: a chat still starting when the previous gateway stopped, with no worker.
fn end_leftover_starts(
    db: &mut Handle,
    home: &Path,
    sessions: &Sessions,
    logs: &obs::runtime::Runtime,
) -> Result<(), String> {
    for (row, _) in rows(
        db,
        "conversation_state='starting' AND ended_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)",
        &[],
    )? {
        // The first reap may already have claimed the chat for automatic resume.
        if sessions.starting(&row.id) || worker_path(home, &row.id).exists() {
            continue;
        }
        let cause = format!("the gateway restarted before {} was ready", row.harness);
        fail_interrupted_start(db, logs, &row, &cause)?;
    }
    Ok(())
}

// reapStoppedChats
fn reap(
    db: &mut Handle,
    home: &Path,
    sessions: &Sessions,
    logs: &Arc<obs::runtime::Runtime>,
    auto_resume: &AutoResume,
    verified: &mut HashMap<String, SystemTime>,
) {
    let caught_up = (auto_resume.caught_up)(db);
    projects::reap_apps(db, home, logs);
    let mut failures = Vec::new();
    reap_endpoints(db, home, &mut failures, verified);
    let now = now_nanos();
    if let Err(e) = retire_dead_agents(db, home, sessions, now) {
        failures.push(e);
    }
    let filter = "archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)
 AND ((ended_at>0 AND transport='acp' AND (conversation_state<>'idle' OR subagents<>'' OR waiting<>'' OR json_extract(state,'$.running') OR ended_at>?2))
 OR (ended_at=0 AND closed_at>0)
 OR (ended_at=0 AND last_used<?1 AND (transport<>'acp' OR conversation_state='starting')))";
    let window = 10 * 60 * 1_000_000_000;
    let found = match rows(
        db,
        filter,
        &[
            &integer(now - INTERRUPTED_START_GRACE),
            &integer(now - window),
        ],
    ) {
        Ok(found) => found,
        Err(e) => return fail(logs, "reap_stopped_chats", &e),
    };
    let mut resume = Vec::new();
    for (row, last_used) in found {
        if row.ended_at.is_none() {
            if row.closed_at.is_some() {
                // A chat closed on another machine stops here, its owner.
                let stamp = integer_query(
                    db,
                    b"SELECT closed_at FROM sessions WHERE id=?",
                    &[&text_param(&row.id)],
                )
                .ok()
                .flatten()
                .unwrap_or_default();
                sessions.finish_closed_in(home, logs, &row.id, stamp, true);
            }
            if row.transport != "acp" {
                if let Err(e) = reap_unpublished(db, home, &row.id, last_used, now) {
                    failures.push(e);
                }
                continue;
            }
            if !sessions.starting(&row.id) && !worker_path(home, &row.id).exists() {
                if let Err(e) = fail_interrupted_start(
                    db,
                    logs,
                    &row,
                    "Startup was interrupted before the agent connected. Send a message to try again.",
                ) {
                    failures.push(e);
                }
            }
            continue;
        }
        // A turn cut off by sleep, a reboot or a crash carries on by itself, once per stop window.
        let auto = row.closed_at.is_none()
            && !row.agent_session_id.is_empty()
            && !row.turn_chat()
            && match cut_off(db, &row.id) {
                Ok(cut) => cut,
                Err(e) => {
                    failures.push(e);
                    false
                }
            };
        let settled = row.conversation_state == "idle"
            && row.subagents.is_empty()
            && row.waiting.is_empty()
            && !row.state.running;
        if !auto && settled {
            continue;
        }
        if auto {
            resume.push(row.id.clone());
        }
        // No notice: a dead worker is not the person's concern, and their next message resumes the chat.
        let result = record_stop(db, &row.id, None).and_then(|()| {
            let mut state = serde_json::to_value(&row.state).map_err(|e| e.to_string())?;
            state["running"] = false.into();
            state["restarting"] = false.into();
            execute(db, DB_EXEC, &[b"UPDATE sessions SET state=?,conversation_state='idle',subagents='',waiting='' WHERE id=? AND ended_at>0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &text_param(&state.to_string()), &text_param(&row.id)])
        });
        if let Err(e) = result {
            failures.push(e);
        }
    }
    for id in resume {
        if !caught_up {
            resume_when_caught_up(home, sessions, logs, &id, auto_resume.clone());
            continue;
        }
        match resume::claim_in(db, home, sessions, &id, AUTO_RESUME_PROMPT, "", true) {
            Ok((_, Some(launch))) => launch.spawn_with(Arc::clone(logs), sessions.clone()),
            Ok((_, None)) | Err((409, _)) => {}
            Err((_, message)) => failures.push(message.to_owned()),
        }
    }
    if !failures.is_empty() {
        fail(logs, "reap_stopped_chats", &failures.join("; "));
    }
}

// A worker can answer /state after its agent dies. Give it 15 seconds to replace its agent before
// stopping it and allowing a resume, except when the person explicitly asks to resume it.
fn retire_dead_agents(
    db: &mut Handle,
    home: &Path,
    sessions: &Sessions,
    now: i64,
) -> Result<(), String> {
    let quiet_since = integer(now - 15 * 1_000_000_000);
    let mut ids = Vec::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT id FROM sessions WHERE transport='acp' AND ended_at=0 AND closed_at=0 AND archived_at=0
         AND conversation_state<>'starting' AND last_event_at<? AND node_id=(SELECT node_id FROM local_node WHERE id=1)",
        &[&quiet_since],
        1,
        |row| {
            ids.push(db_string(row)?);
            Ok(())
        },
    )?;
    let failures = ids
        .iter()
        .filter_map(|id| retire_dead_agent(db, home, sessions, id).err())
        .collect::<Vec<_>>();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

pub(super) fn retire_dead_agent(
    db: &mut Handle,
    home: &Path,
    sessions: &Sessions,
    id: &str,
) -> Result<bool, String> {
    if sessions.starting(id) {
        return Ok(false);
    }
    let Ok(record) = WorkerRecord::load(home, id) else {
        return Ok(false);
    };
    let Ok(state) = record.state() else {
        return Ok(false);
    };
    if state.running || state.restarting {
        return Ok(false);
    }
    // The background pass and a manual resume may have probed the same worker.
    let Some(_claim) = SessionClaim::take(&sessions.retiring, id) else {
        return Ok(false);
    };
    let active = integer_query(db, b"SELECT ended_at=0 AND closed_at=0 AND archived_at=0 AND conversation_state<>'starting' FROM sessions WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &[&text_param(id)])?;
    if active != Some(1) || !stop_and_wait(db, &record, id)? {
        return Ok(false);
    }
    record_stop(
        db,
        id,
        Some(serde_json::json!({
            "title": "The agent stopped unexpectedly",
            "description": "Send a message to resume the chat.",
        })),
    )?;
    Ok(true)
}

const AUTO_RESUME_PROMPT: &str = "Your last turn was cut off because this machine went offline or restarted. Continue where you left off.";
const AUTO_RESUME_WINDOW: i64 = 10 * 60 * 1000;
const RESUME_CATCH_UP: Duration = Duration::from_secs(75);

// cutOffTurn: the chat's own last prompt has no turn end after it, and it has not resumed by
// itself within the window (an automatic resume logs AUTO_RESUME_PROMPT as a queued prompt).
fn cut_off(db: &mut Handle, id: &str) -> Result<bool, String> {
    let since = now_nanos() / 1_000_000 - AUTO_RESUME_WINDOW;
    integer_query(db, b"SELECT
 coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1 AND kind='prompt'
  AND json_extract(body,'$.payload._subagent') IS NULL),0) >
 coalesce((SELECT max(seq) FROM conversation_events WHERE session_id=?1 AND kind IN ('turn_end','agent_exit')
  AND json_extract(body,'$.payload._subagent') IS NULL),0)
 AND NOT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1 AND kind='queued_prompt'
  AND json_extract(body,'$.payload.text.text')=?2 AND json_extract(body,'$.ts')>?3)", &[&text_param(id), &text_param(AUTO_RESUME_PROMPT), &integer(since)])
    .map(|v| v == Some(1))
}

// resumeWhenCaughtUp (gateway.auto_resume): the chat shows its pending resume while sign-ins sync.
fn resume_when_caught_up(
    home: &Path,
    sessions: &Sessions,
    logs: &Arc<obs::runtime::Runtime>,
    id: &str,
    ready: AutoResume,
) {
    {
        let mut pending = sessions.auto_resume.lock().unwrap();
        if pending.contains_key(id) {
            return;
        }
        pending.insert(id.to_owned(), Instant::now());
    }
    sessions.changed();
    let (home, waiting, thread_logs, id) = (
        home.to_owned(),
        sessions.clone(),
        Arc::clone(logs),
        id.to_owned(),
    );
    let pending = id.clone();
    let spawned = std::thread::Builder::new()
        .name("auto-resume".into())
        .spawn(move || {
            let sessions = waiting;
            let logs = thread_logs;
            let deadline = Instant::now() + RESUME_CATCH_UP;
            let Ok(mut db) = connection() else {
                sessions.drop_auto_resume(&id);
                return fail(&logs, "gateway.auto_resume", "open state");
            };
            while sessions.resume_pending(&id)
                && !ready.stop.load(Ordering::Acquire)
                && !(ready.caught_up)(&mut db)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_secs(1));
            }
            if ready.stop.load(Ordering::Acquire) {
                sessions.drop_auto_resume(&id);
                return;
            }
            if !sessions.resume_pending(&id) {
                return; // resumed or switched by hand meanwhile
            }
            (ready.install_sign_ins)(&mut db, &home, &logs);
            if !sessions.resume_pending(&id) {
                return;
            }
            match resume::claim_in(&mut db, &home, &sessions, &id, AUTO_RESUME_PROMPT, "", true) {
                Ok((_, Some(launch))) => launch.spawn_with(Arc::clone(&logs), sessions.clone()),
                Ok((_, None)) | Err((409, _)) => {}
                Err((_, message)) => {
                    let mut event =
                        obs::Event::new(&logs.node, "gateway", "background", "auto_resume", "");
                    event.session_id.clone_from(&id);
                    event.fail(message);
                    logs.record(event);
                }
            }
            sessions.drop_auto_resume(&id);
        });
    if spawned.is_err() {
        sessions.drop_auto_resume(&pending);
        fail(logs, "gateway.auto_resume", "start catch-up wait");
    }
}

// reapWorkerEndpoints: a worker endpoint whose worker refuses or answers wrongly is settled.
fn reap_endpoints(
    db: &mut Handle,
    home: &Path,
    failures: &mut Vec<String>,
    verified: &mut HashMap<String, SystemTime>,
) {
    use std::io::ErrorKind;
    let root = home.join("network").join("sessions");
    let entries = root.symlink_metadata().and_then(|meta| {
        if !meta.is_dir() {
            return Err(std::io::Error::other(
                "worker endpoint source must be a directory",
            ));
        }
        std::fs::read_dir(&root)
    });
    let entries = match entries {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(error) => {
            failures.push(error.to_string());
            return;
        }
    };
    verified.retain(|id, _| worker_path(home, id).is_file());
    for entry in entries.flatten() {
        let id = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) || !id.starts_with("session-") {
            continue;
        }
        let path = worker_path(home, &id);
        let Ok(before) = path.symlink_metadata() else {
            continue;
        };
        let Ok(record) = WorkerRecord::load(home, &id) else {
            failures.push(format!(
                "worker endpoint recovery left {id} in place: unreadable worker record"
            ));
            continue;
        };
        let modified = before.modified().ok();
        let alive = if record.pid == 0 {
            Ok(true)
        } else {
            worker_process_alive(record.pid)
        };
        match alive {
            Err(error) => {
                failures.push(format!(
                    "worker endpoint recovery left {id} in place: {error}"
                ));
                continue;
            }
            Ok(true) => {
                if modified.is_some() && verified.get(&id).copied() == modified {
                    continue;
                }
                match record.probe() {
                    Probe::Alive => {
                        if let Some(time) = modified {
                            verified.insert(id, time);
                        }
                        continue;
                    }
                    Probe::Slow => continue,
                    Probe::Dead
                        if record.pid != 0
                            && modified.and_then(|m| m.elapsed().ok()).is_some_and(|age| {
                                age.as_nanos() < INTERRUPTED_START_GRACE as u128
                            }) =>
                    {
                        continue;
                    }
                    Probe::Dead => {}
                }
            }
            Ok(false) => (),
        }
        // Only an endpoint unchanged since it was read is settled.
        let same = path.symlink_metadata().is_ok_and(|now| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if now.ino() != before.ino() || now.dev() != before.dev() {
                    return false;
                }
            }
            now.is_file()
                && now.len() == before.len()
                && now.modified().ok() == before.modified().ok()
        });
        if !same {
            continue;
        }
        let ended = execute(db, DB_EXEC, &[b"UPDATE sessions SET ended_at=? WHERE id=? AND ended_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &integer(now_nanos()), &text_param(&id)]);
        match ended.and_then(|()| {
            std::fs::remove_file(&path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e.to_string())
                }
            })
        }) {
            Ok(()) => {
                verified.remove(&id);
            }
            Err(e) => failures.push(format!("worker endpoint recovery left {id} in place: {e}")),
        }
    }
}

#[cfg(unix)]
fn worker_process_alive(pid: u32) -> std::io::Result<bool> {
    let pid = i32::try_from(pid).map_err(std::io::Error::other)?;
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(false),
        Some(libc::EPERM) => Ok(true),
        _ => Err(error),
    }
}

#[cfg(windows)]
fn worker_process_alive(pid: u32) -> std::io::Result<bool> {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    let handle = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if handle.is_null() {
        let error = std::io::Error::last_os_error();
        return match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_INVALID_PARAMETER) => Ok(false),
            Some(ERROR_ACCESS_DENIED) => Ok(true),
            _ => Err(error),
        };
    }
    let status = unsafe { WaitForSingleObject(handle, 0) };
    let result = match status {
        WAIT_OBJECT_0 => Ok(false),
        WAIT_TIMEOUT => Ok(true),
        _ => Err(std::io::Error::last_os_error()),
    };
    unsafe { CloseHandle(handle) };
    result
}

fn reap_unpublished(
    db: &mut Handle,
    home: &Path,
    id: &str,
    last_used: i64,
    now: i64,
) -> Result<(), String> {
    // Like Go's reapUnpublishedWorker: a row whose ID is not a session ID has no worker to wait for.
    if !worker::valid_id(id) {
        return Ok(());
    }
    match worker_path(home, id).symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
        Ok(_) => return Ok(()),
    }
    // A newer launch can register the row between the query and the endpoint check.
    execute(
        db,
        DB_EXEC,
        &[
            b"UPDATE sessions SET ended_at=? WHERE id=? AND ended_at=0 AND archived_at=0
 AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND transport<>'acp' AND last_used=?",
            &integer(now),
            &text_param(id),
            &integer(last_used),
        ],
    )
}

// failInterruptedStart and failStart: a notice in the chat, then the row ends.
fn fail_interrupted_start(
    db: &mut Handle,
    logs: &obs::runtime::Runtime,
    row: &SessionRow,
    cause: &str,
) -> Result<(), String> {
    if row.directory.is_empty() {
        let cause = "Workspace preparation was interrupted before the agent connected.";
        return fail_start(
            db,
            logs,
            row,
            cause,
            "start_preparation_failed",
            "interrupted_start",
        );
    }
    fail_start(db, logs, row, cause, "start_failed", "interrupted_start")
}

// failStart: the chat shows why it could not start (with the trace to hand to ap logs trace), then ends.
pub(in crate::gateway) fn fail_start(
    db: &mut Handle,
    logs: &obs::runtime::Runtime,
    row: &SessionRow,
    cause: &str,
    code: &str,
    event_name: &str,
) -> Result<(), String> {
    let mut event = obs::Event::new(&logs.node, "gateway", "background", event_name, "");
    event.session_id.clone_from(&row.id);
    event.fail(cause);
    let trace = event.trace_id.clone();
    logs.record(event);
    record_start_failure(db, row, cause, Some(code), &trace)
}

pub(super) fn record_start_failure(
    db: &mut Handle,
    row: &SessionRow,
    cause: &str,
    code: Option<&str>,
    trace: &str,
) -> Result<(), String> {
    let mut notice = serde_json::json!({
        "title": format!("Could not start {}", row.harness),
        "description": obs::redact_text(cause),
        "trace_id": trace,
    });
    if let Some(code) = code {
        notice["code"] = code.into();
    }
    record_stop(db, &row.id, Some(notice))?;
    execute(db, DB_EXEC, &[b"UPDATE sessions SET hidden=0 WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1)", &text_param(&row.id)])?;
    let mut state = saved_sessions::Terminal::default();
    state.exit_code = 1;
    end_session(db, &row.id, &state)
}

// session.EndSession: the row ends with no turn, request or subagent left, and a chat that ended
// before its first message (and did not fail to start) leaves the list.
pub(in crate::gateway) fn end_session(
    db: &mut Handle,
    id: &str,
    state: &saved_sessions::Terminal,
) -> Result<(), String> {
    let mut body = serde_json::to_value(state).map_err(|e| e.to_string())?;
    body["running"] = false.into();
    body["restarting"] = false.into();
    end(db, id, "?", &text_param(&body.to_string()))
}

// A worker ending its own row keeps the last state it stored, with its exit code.
pub(in crate::gateway) fn end_worker_session(
    db: &mut Handle,
    id: &str,
    code: i64,
) -> Result<(), String> {
    end(
        db,
        id,
        "json_set(json_remove(state,'$.agent_sleeping'),'$.running',json('false'),'$.restarting',json('false'),'$.exit_code',?)",
        &integer(code),
    )
}

// A worker leaving its sleeping agent's chat: the row ends but stays marked asleep, and the next
// message resumes it like any stopped chat.
pub(in crate::gateway) fn retire_worker_session(db: &mut Handle, id: &str) -> Result<(), String> {
    end(
        db,
        id,
        "json_set(state,'$.running',json('false'),'$.restarting',json('false'),'$.exit_code',?)",
        &integer(0),
    )
}

fn end(db: &mut Handle, id: &str, state: &str, param: &[u8]) -> Result<(), String> {
    execute(db, DB_EXEC, &[format!("UPDATE sessions SET ended_at=?,state={state},
 conversation_state=CASE WHEN transport='acp' THEN 'idle' ELSE conversation_state END,subagents='',waiting='',
 hidden=CASE WHEN transport='acp' AND closed_at=0 AND NOT EXISTS (
 SELECT 1 FROM conversation_events WHERE session_id=sessions.id AND (kind IN ('prompt','user_message_chunk') OR kind='notice' AND json_extract(body,'$.payload.severity')='error')
 ) THEN 1 ELSE hidden END
 WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND ended_at=0").as_bytes(), &integer(now_nanos()), param, &text_param(id)])
}

// network.RecordConversationStop: an optional notice, then agent_exit.
pub(in crate::gateway) fn record_stop(
    db: &mut Handle,
    id: &str,
    notice: Option<Value>,
) -> Result<(), String> {
    let now = now_nanos();
    let millis = now / 1_000_000;
    let mut entries = Vec::new();
    if let Some(mut notice) = notice {
        notice["sessionUpdate"] = "notice".into();
        if notice.get("severity").is_none() {
            notice["severity"] = "error".into();
        }
        entries.push(("notice", notice.to_string()));
    }
    entries.push(("agent_exit", "{}".to_owned()));
    execute(db, DB_EXEC, &[b"BEGIN IMMEDIATE"])?;
    let result = entries.into_iter().try_for_each(|(kind, payload)| {
        let mut seq = None;
        bound_rows(db, DB_PREPARE, b"UPDATE sessions SET last_seq=last_seq+1,last_event_at=? WHERE id=? AND archived_at=0 AND node_id=(SELECT node_id FROM local_node WHERE id=1) RETURNING last_seq", &[&integer(now), &text_param(id)], 1, |cells| {
            seq = Some(take_integer(cells)?);
            Ok(())
        })?;
        let seq = seq.ok_or("session not found")?;
        let body = agents::compact_json(&format!("{{\"seq\":{seq},\"ts\":{millis},\"kind\":\"{kind}\",\"payload\":{payload}}}")).ok_or("invalid notice")?;
        execute(db, DB_EXEC, &[b"INSERT INTO conversation_events(session_id,seq,body) VALUES (?,?,?)", &text_param(id), &integer(seq), &text_param(&body)])
    });
    match result {
        Ok(()) => execute(db, DB_EXEC, &[b"COMMIT"]),
        Err(e) => {
            let _ = execute(db, DB_EXEC, &[b"ROLLBACK"]);
            Err(e)
        }
    }
}

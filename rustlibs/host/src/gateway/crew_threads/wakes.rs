use super::*;
use jiff::tz::{AmbiguousOffset, TimeZone};

const BUSY: Failure = (409, "busy");
const INTERVAL_MS: i64 = 15 * 60 * 1000;
const LIFETIME_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(15);
// Owner-run progress lives in runtime; a replaced schedule keeps only the last run.
macro_rules! wake_columns {
    () => {
        "SELECT id,agent_id,thread_id,CASE
 WHEN coalesce(json_extract(runtime,'$.schedule_key'),'')=coalesce(json_extract(spec,'$.schedule_key'),'') THEN json_patch(spec,runtime)
 ELSE json_set(spec,'$.last_slot',coalesce(json_extract(runtime,'$.last_slot'),json_extract(spec,'$.last_slot')),
                    '$.last_run_at',coalesce(json_extract(runtime,'$.last_run_at'),json_extract(spec,'$.last_run_at')))
 END FROM crew_wakes"
    };
}
const WAKE: &str = concat!(wake_columns!(), " WHERE account=?");
// Event watches and expired watches that still need pausing, on threads this gateway owns.
const SCHEDULED: &str = concat!(wake_columns!(), " WHERE json_extract(spec,'$.enabled')=1
 AND thread_id IN (SELECT id FROM crew_threads WHERE node_id=(SELECT node_id FROM local_node WHERE id=1) AND json_extract(spec,'$.archived_at')=0)
 AND EXISTS(SELECT 1 FROM crew_agents a WHERE a.id=crew_wakes.agent_id AND a.account=crew_wakes.account AND json_extract(a.spec,'$.retired_at')=0)
 AND EXISTS(SELECT 1 FROM crew_members m WHERE m.thread_id=crew_wakes.thread_id AND m.agent_id=crew_wakes.agent_id AND m.account=crew_wakes.account AND json_extract(m.spec,'$.active')=1)
 AND account IN (SELECT incarnation FROM users WHERE disabled=0 AND incarnation<>'') ORDER BY id");

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Schedule {
    #[serde(deserialize_with = "nullable")]
    time: String,
    #[serde(deserialize_with = "nullable")]
    tz: String,
    #[serde(deserialize_with = "nullable")]
    project_key: String,
    #[serde(deserialize_with = "nullable")]
    repo: String,
    #[serde(deserialize_with = "nullable")]
    branch: String,
}

// Field order matches Go's state.CrewWake, which owns the replicated spec bytes.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Wake {
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "nullable")]
    schedule_key: String,
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    agent_id: String,
    #[serde(deserialize_with = "nullable")]
    thread_id: String,
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable")]
    kind: String,
    #[serde(deserialize_with = "nullable")]
    spec: Schedule,
    #[serde(deserialize_with = "nullable")]
    enabled: bool,
    #[serde(deserialize_with = "nullable")]
    next_due: i64,
    #[serde(deserialize_with = "nullable")]
    last_slot: String,
    #[serde(deserialize_with = "nullable")]
    last_status: String,
    #[serde(deserialize_with = "nullable")]
    failures: i64,
    #[serde(deserialize_with = "nullable")]
    silent_runs: i64,
    #[serde(deserialize_with = "nullable")]
    expires_at: i64,
    #[serde(deserialize_with = "nullable")]
    rev: i64,
    #[serde(skip_serializing_if = "is_zero")]
    #[serde(deserialize_with = "nullable")]
    last_run_at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "nullable")]
    active_turn: String,
    #[serde(skip_serializing_if = "is_zero")]
    #[serde(deserialize_with = "nullable")]
    source_since: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    #[serde(deserialize_with = "nullable")]
    ci_state: String,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

#[derive(Serialize)]
struct Shown<'a> {
    id: &'a str,
    agent_id: &'a str,
    thread_id: &'a str,
    name: &'a str,
    kind: &'a str,
    spec: &'a Schedule,
    enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    next_due: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    last_slot: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    last_status: &'a str,
    failures: i64,
    silent_runs: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    expires_at: String,
    rev: i64,
}

impl Wake {
    fn show(&self) -> Shown<'_> {
        Shown {
            id: &self.id,
            agent_id: &self.agent_id,
            thread_id: &self.thread_id,
            name: &self.name,
            kind: &self.kind,
            spec: &self.spec,
            enabled: self.enabled,
            next_due: date(self.next_due),
            last_slot: date(self.last_run_at),
            last_status: &self.last_status,
            failures: self.failures,
            silent_runs: self.silent_runs,
            expires_at: date(self.expires_at),
            rev: self.rev,
        }
    }

    // Go writes this map with sorted keys.
    fn runtime(&self) -> serde_json::Value {
        serde_json::json!({
            "active_turn": self.active_turn, "ci_state": self.ci_state, "enabled": self.enabled,
            "failures": self.failures, "last_run_at": self.last_run_at, "last_slot": self.last_slot,
            "last_status": self.last_status, "next_due": self.next_due, "schedule_key": self.schedule_key,
            "silent_runs": self.silent_runs, "source_since": self.source_since,
        })
    }
}

fn scan(row: &mut &[u8]) -> Result<Wake, String> {
    let (id, agent_id, thread_id) = (db_string(row)?, db_string(row)?, db_string(row)?);
    let wake: Wake = decode(&db_string(row)?)?;
    Ok(Wake {
        id,
        agent_id,
        thread_id,
        ..wake
    })
}

fn wake(db: &mut Handle, account: &[u8], id: &str) -> Result<Wake, Failure> {
    rows(
        db,
        &format!("{WAKE} AND id=?"),
        &[account, &text_param(id)],
        4,
        scan,
    )?
    .pop()
    .ok_or(NOT_FOUND)
}

fn reply(result: Result<Option<String>, Failure>, status: u16) -> Result<Reply, Failure> {
    let code = match result {
        Ok(Some(body)) => return Ok(json_response(body)),
        Ok(None) => return Ok(Response::from_data(Vec::new()).with_status_code(status)),
        Err(NOT_FOUND) => "not_found",
        Err(write::OFFLINE) => "thread_offline",
        Err(write::CONFLICT) => "stale_rev",
        Err(BUSY) => "wake_busy",
        Err(INVALID) => "invalid_wake",
        Err(FAILED) => "wake_failed",
        Err(failure) => return Err(failure),
    };
    let status = match code {
        "not_found" => 404,
        "thread_offline" => 503,
        "stale_rev" | "wake_busy" => 409,
        "invalid_wake" => 400,
        _ => 500,
    };
    Ok(add(
        Response::from_data(format!("{{\"error\":\"{code}\"}}\n")).with_status_code(status),
        "Content-Type",
        "application/json",
    ))
}

pub(in super::super) fn create(g: &mut Gateway, request: &mut Request, call: &Call) -> Result<Reply, Failure> {
    let reply = save(g.db, request, call, None);
    g.wakes.notify();
    reply
}

pub(in super::super) fn list(db: &mut Handle, _: &std::path::Path, call: &Call) -> Result<Reply, Failure> {
    reply(
        transaction(db, false, |db| {
            let account = account(db, call)?;
            let wakes = rows(db, &format!("{WAKE} ORDER BY id"), &[&account], 4, scan)?;
            #[derive(Serialize)]
            struct List<'a> {
                wakes: Vec<Shown<'a>>,
            }
            render(&List {
                wakes: wakes.iter().map(Wake::show).collect(),
            })
            .map(Some)
        }),
        200,
    )
}

pub(in super::super) fn detail(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    if *request.method() != Method::Delete {
        let reply = save(g.db, request, call, Some(&id));
        g.wakes.notify();
        return reply;
    }
    g.wakes.notify();
    let rev = call.arg("rev").and_then(|rev| rev.parse::<i64>().ok());
    let (account, _) = match write::write_body(g.db, request, call) {
        Ok(caller) => caller,
        Err(failure) => return respond(Err(failure)),
    };
    reply(
        transaction(g.db, true, |db| {
            write::same_account(db, call, &account)?;
            let wake = wake(db, &account, &id)?;
            if rev.is_none_or(|rev| rev <= 0) {
                return Err(INVALID);
            }
            if Some(wake.rev) != rev {
                return Err(write::CONFLICT);
            }
            write::mutate(
                db,
                &[
                    b"DELETE FROM crew_wakes WHERE account=? AND id=?",
                    &account,
                    &text_param(&id),
                ],
            )?;
            Ok(None)
        }),
        204,
    )
}

pub(in super::super) fn runs(
    db: &mut Handle,
    _: &std::path::Path,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    reply(
        transaction(db, false, |db| {
            let account = account(db, call)?;
            let wake = wake(db, &account, &id)?;
            #[derive(Serialize)]
            struct Run {
                slot: String,
                at: i64,
                status: String,
                #[serde(skip_serializing_if = "String::is_empty")]
                turn_id: String,
            }
            let runs = rows(db, "SELECT json_extract(i.body,'$.slot'), i.at, coalesce(json_extract(t.execution,'$.status'), json_extract(i.body,'$.status')), coalesce(t.id,'')
                FROM crew_items i LEFT JOIN crew_turns t ON t.id=i.op_id AND t.account=i.account
                WHERE i.account=? AND i.thread_id=? AND i.kind='wake' AND json_extract(i.body,'$.wake_id')=?
                ORDER BY i.seq DESC LIMIT 200", &[&account, &text_param(&wake.thread_id), &text_param(&wake.id)], 4,
                |row| Ok(Run { slot: db_string(row)?, at: take_integer(row)?, status: db_string(row)?, turn_id: db_string(row)? }))?;
            #[derive(Serialize)]
            struct Runs {
                runs: Vec<Run>,
            }
            render(&Runs { runs }).map(Some)
        }),
        200,
    )
}

// A manual run claims its own slot on the thread's owner, like a scheduled one.
pub(in super::super) fn run(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    g.wakes.notify();
    let key = unique_header(request, "Idempotency-Key")
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_owned();
    let (account, _) = match write::write_body(g.db, request, call) {
        Ok(caller) => caller,
        Err(failure) => return respond(Err(failure)),
    };
    let result = transaction(g.db, true, |db| {
        write::same_account(db, call, &account)?;
        let wake = wake(db, &account, &id)?;
        let node = write::local_node(db)?;
        write::local_thread(db, &account, &text_param(&wake.thread_id), &node)?;
        if key.len() > 128 {
            return Err(INVALID);
        }
        let key = if key.is_empty() { new_id()? } else { key };
        let slot = Slot {
            key: format!("manual:{key}"),
            status: "queued",
            manual: true,
            ..Slot::default()
        };
        claim(db, &account, &wake, &slot, now_ms()?)
    });
    if result == Ok(true) {
        g.crew_relay.notify();
        g.turns.notify();
    }
    reply(result.map(|_| None), 202)
}

/// Wakes the scheduler early after a wake edit or manual run, as Go's notify does.
#[derive(Clone, Default)]
pub(in crate::gateway) struct Signal(pub(super) Option<std::sync::mpsc::SyncSender<()>>);

impl Signal {
    pub(in crate::gateway) fn notify(&self) {
        if let Some(sender) = &self.0 {
            let _ = sender.try_send(());
        }
    }
}

/// Runs the wake schedule for threads this gateway owns until the gateway stops.
/// A claimed slot queues its turn; the turn runtime runs it.
pub(in crate::gateway) fn spawn_scheduler(
    home: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    logs: std::sync::Arc<crate::state::obs::runtime::Runtime>,
    relay: Signal,
    turns: Dispatcher,
    mut caught_up: impl FnMut(&mut Handle) -> bool + Send + 'static,
) -> Signal {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let (sender, signals) = std::sync::mpsc::sync_channel(1);
    let spawn_logs = std::sync::Arc::clone(&logs);
    let run = move || {
        let mut db = None;
        while !stop.load(Ordering::Relaxed) {
            let mut delay = HEARTBEAT;
            if db.is_none() {
                db = crate::libraries::load_pinned("db")
                    .and_then(|library| crate::state::bootstrap::open(&home, &library))
                    .ok();
            }
            let ready = db.as_mut().is_some_and(&mut caught_up);
            if let Some(db) = db.as_mut().filter(|_| ready) {
                match tick(db, &home, &logs, || {
                    relay.notify();
                    turns.notify();
                }) {
                    Ok(next) => delay = next,
                    Err(_) => {
                        replication::failure(&logs, "gateway.crew_wakes", "list scheduled wakes")
                    }
                }
            } else if db.is_none() {
                replication::failure(&logs, "gateway.crew_wakes", "open state");
            }
            let until = Instant::now() + delay;
            while !stop.load(Ordering::Relaxed) {
                let Some(left) = until.checked_duration_since(Instant::now()) else {
                    break;
                };
                match signals.recv_timeout(left.min(Duration::from_millis(250))) {
                    Ok(()) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(left.min(Duration::from_millis(250)))
                    }
                }
            }
        }
    };
    if std::thread::Builder::new()
        .name("gateway.crew_wakes".into())
        .spawn(run)
        .is_err()
    {
        replication::failure(&spawn_logs, "gateway.crew_wakes", "start wake scheduler");
        return Signal::default();
    }
    Signal(Some(sender))
}

fn tick(
    db: &mut Handle,
    home: &std::path::Path,
    logs: &crate::state::obs::runtime::Runtime,
    on_claim: impl Fn(),
) -> Result<std::time::Duration, Failure> {
    let wakes = transaction(db, false, |db| rows(db, SCHEDULED, &[], 4, scan))?;
    let mut delay = HEARTBEAT;
    for wake in wakes.iter().filter(|wake| wake.enabled) {
        let now = now_ms()?;
        for at in [wake.next_due, wake.expires_at] {
            if at > now {
                delay = delay.min(std::time::Duration::from_millis((at - now) as u64));
            }
        }
        let expired = wake.expires_at != 0 && wake.expires_at <= now;
        // The checks request runs outside any transaction.
        let result = if wake.kind == "ci" && !expired && wake.next_due <= now {
            poll_ci(db, home, logs, wake, now)
        } else {
            transaction(db, true, |db| schedule(db, wake, now))
        };
        match result {
            Ok(true) => on_claim(),
            Ok(false) | Err(write::CONFLICT | NOT_FOUND | BUSY | write::OFFLINE) => {}
            Err(_) => replication::failure(logs, "gateway.crew_wakes", "schedule wake"),
        }
    }
    Ok(delay)
}

fn wake_account(db: &mut Handle, wake: &Wake) -> Result<String, Failure> {
    rows(db, "SELECT account FROM crew_wakes WHERE id=? AND account<>'' AND account IN (SELECT incarnation FROM users WHERE disabled=0)",
        &[&text_param(&wake.id)], 1, db_string)?.pop().ok_or(NOT_FOUND)
}

fn schedule(db: &mut Handle, wake: &Wake, now: i64) -> Result<bool, Failure> {
    let expired = wake.expires_at != 0 && wake.expires_at <= now;
    if !expired && wake.next_due > now {
        return Ok(false);
    }
    let account = text_param(&wake_account(db, wake)?);
    if expired {
        return observe(db, &account, wake, now, 0, "").map(|()| false);
    }
    let mut slot = Slot {
        status: "queued",
        ..Slot::default()
    };
    match wake.kind.as_str() {
        "once" | "daily" if wake.next_due == 0 => return Ok(false),
        "once" => slot.due_at = wake.next_due,
        "daily" => {
            slot.due_at = wake.next_due;
            slot.next_due = next_daily(&wake.spec, now)?;
        }
        "build_finished" | "build_needs_you" => {
            let Some((session, at)) = build_signal(db, &account, wake, now)? else {
                return Ok(false);
            };
            slot.key = format!("event:{session}:{at}");
            slot.source_since = at;
            slot.session = session;
        }
        _ => return Err(INVALID),
    }
    claim(db, &account, wake, &slot, now)
}

const POLL_MS: i64 = 5 * 60 * 1000;

// A CI watch wakes its agent when the branch's check health changes, and records each poll.
fn poll_ci(
    db: &mut Handle,
    home: &std::path::Path,
    logs: &crate::state::obs::runtime::Runtime,
    wake: &Wake,
    now: i64,
) -> Result<bool, Failure> {
    let incarnation = transaction(db, false, |db| wake_account(db, wake))?;
    let account = text_param(&incarnation);
    let next = now + POLL_MS;
    let current = check_github(db, home, &incarnation, &wake.spec);
    let now = now_ms()?;
    if let Ok(state) = &current {
        if wake.ci_state.is_empty() || *state == wake.ci_state {
            return transaction(db, true, |db| observe(db, &account, wake, now, next, state))
                .map(|()| false);
        }
    }
    let mut slot = Slot {
        due_at: wake.next_due,
        next_due: next,
        status: "queued",
        ..Slot::default()
    };
    match current {
        Ok(state) => slot.ci_state = state,
        Err(message) => {
            replication::failure(logs, "gateway.crew_wakes", message);
            slot.status = "failed";
        }
    }
    match transaction(db, true, |db| claim(db, &account, wake, &slot, now)) {
        // Keep the last dispatched state so a persistent change can wake at the next eligible poll.
        Err(BUSY) => transaction(db, true, |db| {
            observe(db, &account, wake, now, next, &wake.ci_state)
        })
        .map(|()| false),
        result => result,
    }
}

// GitHub check-run health of the watched branch: failed, pending, passed or none.
fn check_github(
    db: &mut Handle,
    home: &std::path::Path,
    incarnation: &str,
    spec: &Schedule,
) -> Result<String, &'static str> {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
    // Go's url.PathEscape leaves these unescaped in a path segment.
    const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~')
        .remove(b'$')
        .remove(b'&')
        .remove(b'+')
        .remove(b':')
        .remove(b'=')
        .remove(b'@');
    #[derive(Deserialize)]
    struct Run {
        #[serde(default, deserialize_with = "nullable")]
        status: String,
        #[serde(default, deserialize_with = "nullable")]
        conclusion: String,
    }
    #[derive(Deserialize)]
    struct Checks {
        check_runs: Option<Vec<Run>>,
    }
    if !valid_ci(spec) {
        return Err("invalid CI watch");
    }
    let token =
        credentials::git_identities::crew_github_token(db, home, incarnation, &spec.project_key)
            .map_err(|_| "project Git identity token unavailable")?;
    let base = std::env::var("AGENTPACK_GITHUB_API_URL")
        .unwrap_or_else(|_| "https://api.github.com".into());
    let target = format!(
        "{}/repos/{}/commits/{}/check-runs?per_page=100&page=",
        base.trim_end_matches('/'),
        spec.repo,
        percent_encoding::utf8_percent_encode(&format!("refs/heads/{}", spec.branch), SEGMENT)
    );
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .build(),
    );
    let mut health = "none";
    // shortcut: stop after 1,000 checks, increase the bound if real projects exceed it.
    for page in 1..=10 {
        let mut response = agent
            .get(&format!("{target}{page}"))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .header("Authorization", &format!("Bearer {}", token.as_str()))
            .call()
            .map_err(|_| "GitHub checks request failed")?;
        if response.status() != 200 {
            return Err("GitHub checks returned an error status");
        }
        let next = response
            .headers()
            .get("Link")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("rel=\"next\""));
        let body = response
            .body_mut()
            .with_config()
            .limit((4 << 20) + 1)
            .read_to_vec()
            .map_err(|_| "invalid GitHub checks response")?;
        let runs = serde_json::from_slice::<Checks>(&body)
            .ok()
            .filter(|_| body.len() <= 4 << 20)
            .and_then(|checks| checks.check_runs)
            .ok_or("invalid GitHub checks response")?;
        for run in runs {
            if run.status != "completed" {
                health = "pending";
            } else if matches!(run.conclusion.as_str(), "success" | "neutral" | "skipped") {
                if health == "none" {
                    health = "passed";
                }
            } else {
                return Ok("failed".into());
            }
        }
        if !next {
            return Ok(health.into());
        }
    }
    Err("GitHub checks exceeded the page limit")
}

// Move a poll cursor, or pause a watch whose lifetime ended and drop its queued run, without a run.
fn observe(
    db: &mut Handle,
    account: &[u8],
    wake: &Wake,
    now: i64,
    next_due: i64,
    ci_state: &str,
) -> Result<(), Failure> {
    let mut w = self::wake(db, account, &wake.id)?;
    let node = write::local_node(db)?;
    let thread = write::local_thread(db, account, &text_param(&w.thread_id), &node)?;
    if thread.node_id.is_empty() {
        return Err(write::OFFLINE);
    }
    if w.rev != wake.rev || w.schedule_key != wake.schedule_key || !w.enabled {
        return Err(write::CONFLICT);
    }
    if w.expires_at == 0 || w.expires_at > now {
        w.next_due = next_due;
        w.ci_state = ci_state.into();
        return update_runtime(db, account, &w);
    }
    if !w.active_turn.is_empty() {
        write::mutate(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,'$.rev',json_extract(execution,'$.rev')+1)
            WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued'", &integer(now), account, &text_param(&w.active_turn)])?;
    }
    w.enabled = false;
    w.last_status = "expired".into();
    w.active_turn.clear();
    update_runtime(db, account, &w)
}

// The newest matching transition of a Build this thread started, after the watch's cursor.
fn build_signal(
    db: &mut Handle,
    account: &[u8],
    w: &Wake,
    now: i64,
) -> Result<Option<(String, i64)>, Failure> {
    let (state, event) = if w.kind == "build_needs_you" {
        ("needs_you", "permission_request")
    } else {
        ("idle", "turn_end")
    };
    Ok(rows(db, r#"WITH linked AS (
  SELECT DISTINCT s.id,s.ended_at,s.conversation_state,s.last_event_at,i.at AS linked_at
  FROM crew_items i JOIN sessions s ON s.id=json_extract(i.body,'$.session_id')
  WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='build'
  AND s.owner_email IN (SELECT email FROM users WHERE incarnation=?1 AND disabled=0)
  AND CASE WHEN json_valid(s.started_by) THEN json_extract(s.started_by,'$.incarnation') END=?1
  AND (?3='' OR s.project_key=?3)
 ), signals AS (
  SELECT id,linked_at,max(
   CASE WHEN ?4='idle' THEN ended_at/1000000 ELSE 0 END,
   CASE WHEN conversation_state=?4 AND (?4<>'idle' OR last_event_at>0) THEN coalesce((SELECT hlc/65536 FROM field_clock WHERE "table"='sessions'
     AND pk=CAST(json_array(linked.id) AS BLOB) AND "column"='conversation_state'),0) ELSE 0 END,
   coalesce((SELECT CAST(json_extract(body,'$.ts') AS INTEGER) FROM conversation_events
     WHERE session_id=linked.id AND kind=?5 ORDER BY seq DESC LIMIT 1),0),
   CASE WHEN ?4='needs_you' THEN coalesce((SELECT CAST(json_extract(body,'$.ts') AS INTEGER) FROM conversation_events
     WHERE session_id=linked.id AND kind='elicitation' ORDER BY seq DESC LIMIT 1),0) ELSE 0 END
  ) AS at FROM linked
 ) SELECT id,at FROM signals WHERE at>?6 AND at>=linked_at AND at<=?7 ORDER BY at DESC,id LIMIT 1"#,
        &[account, &text_param(&w.thread_id), &text_param(&w.spec.project_key), &text_param(state), &text_param(event),
          &integer(w.source_since), &integer(now)], 2, |row| Ok((db_string(row)?, take_integer(row)?)))?.pop())
}

#[derive(Default)]
struct Slot {
    key: String,
    due_at: i64,
    next_due: i64,
    status: &'static str,
    manual: bool,
    ci_state: String,
    source_since: i64,
    session: String,
}

// Commit schedule advancement, deduplication and turn admission together.
fn claim(
    db: &mut Handle,
    account: &[u8],
    wake: &Wake,
    slot: &Slot,
    now: i64,
) -> Result<bool, Failure> {
    let key = if slot.due_at > 0 {
        format!("due:{}", slot.due_at)
    } else {
        slot.key.clone()
    };
    if key.is_empty()
        || key.len() > 256
        || slot.due_at < 0
        || slot.next_due < 0
        || slot.due_at > 0 && slot.next_due > 0 && slot.next_due <= slot.due_at
    {
        return Err(INVALID);
    }
    let mut w = self::wake(db, account, &wake.id)?;
    let thread_id = text_param(&w.thread_id);
    let node = write::local_node(db)?;
    let thread = write::local_thread(db, account, &thread_id, &node)?;
    if thread.node_id.is_empty() && !slot.manual {
        return Err(write::OFFLINE);
    }
    write::adopt(db, account, &thread_id, &text_param(&node), &thread)?;
    let (wake_id, slot_key) = (text_param(&w.id), text_param(&key));
    if integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM crew_wake_runs WHERE account=? AND wake_id=? AND slot=?)",
        &[account, &wake_id, &slot_key],
    )
    .map_err(|_| crew_failure())?
        == Some(1)
    {
        return Ok(false);
    }
    if w.rev != wake.rev
        || w.schedule_key != wake.schedule_key
        || !w.enabled && !slot.manual
        || w.expires_at != 0 && w.expires_at <= now
        || slot.due_at > 0 && (w.next_due != slot.due_at || slot.due_at > now)
    {
        return Err(write::CONFLICT);
    }
    if !w.last_slot.is_empty() && now - w.last_run_at < INTERVAL_MS {
        return Err(BUSY);
    }
    if !w.active_turn.is_empty() {
        let status = rows(db, "SELECT coalesce(json_extract(execution,'$.status'),'') FROM crew_turns WHERE account=? AND id=?",
            &[account, &text_param(&w.active_turn)], 1, db_string)?.pop().ok_or(NOT_FOUND)?;
        if status == "queued" || status == "running" {
            return Err(BUSY);
        }
    }
    write::active_member(db, account, &thread_id, &w.agent_id)?;
    if thread.archived_ms != 0 {
        return Err(write::CONFLICT);
    }
    write::mutate(
        db,
        &[
            b"INSERT INTO crew_wake_runs(account,wake_id,slot) VALUES(?,?,?)",
            account,
            &wake_id,
            &slot_key,
        ],
    )?;
    #[derive(Serialize)]
    struct Body<'a> {
        text: &'a str,
        wake_id: &'a str,
        name: &'a str,
        kind: &'a str,
        slot: &'a str,
        status: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        ci_state: &'a str,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        manual: bool,
        #[serde(skip_serializing_if = "str::is_empty")]
        session_id: &'a str,
    }
    let body = write::json_param(&Body {
        text: &w.name,
        wake_id: &w.id,
        name: &w.name,
        kind: &w.kind,
        slot: &key,
        status: slot.status,
        ci_state: &slot.ci_state,
        manual: slot.manual,
        session_id: &slot.session,
    })?;
    let digest = Sha256::digest(key.as_bytes());
    let op = format!(
        "wake:{}:{}",
        w.id,
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let op_param = text_param(&op);
    let seq = integer(
        high_water(db, account, &thread_id)?
            .checked_add(1)
            .ok_or(write::CONFLICT)?,
    );
    write::mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,op_id)
        VALUES(?,?,?,?,?,'system','wake',?,'[]',?)", &thread_id, &seq, &text_param(&new_id()?), account, &integer(now_ms()?), &body, &op_param])?;
    if slot.status != "failed" {
        write::enqueue(
            db,
            account,
            &thread_id,
            &op_param,
            &text_param(&w.agent_id),
            &seq,
            None,
        )?;
        w.active_turn = op;
    }
    if slot.due_at != 0 {
        w.next_due = slot.next_due;
    }
    if slot.source_since != 0 {
        w.source_since = slot.source_since;
    }
    if !slot.ci_state.is_empty() {
        w.ci_state = slot.ci_state.clone();
    }
    w.last_slot = key;
    w.last_status = slot.status.into();
    w.last_run_at = now;
    if slot.status == "failed" {
        w.active_turn.clear();
        w.last_status = "failed".into();
        w.failures += 1;
        w.silent_runs = 0;
        if w.failures >= 3 || w.silent_runs >= 10 || w.kind == "once" && w.next_due == 0 {
            w.enabled = false;
        }
    }
    update_runtime(db, account, &w)?;
    Ok(true)
}

fn update_runtime(db: &mut Handle, account: &[u8], w: &Wake) -> Result<(), Failure> {
    write::mutate(
        db,
        &[
            b"UPDATE crew_wakes SET runtime=? WHERE account=? AND id=?",
            &write::json_param(&w.runtime())?,
            account,
            &text_param(&w.id),
        ],
    )
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    agent_id: Option<String>,
    thread_id: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    spec: Option<Schedule>,
    enabled: Option<bool>,
    rev: Option<i64>,
    renew: Option<bool>,
}

fn save(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    id: Option<&str>,
) -> Result<Reply, Failure> {
    let (account, body) = match write::write_body(db, request, call) {
        Ok(caller) => caller,
        Err(failure) => return respond(Err(failure)),
    };
    let mut old = Wake::default();
    if let Some(id) = id {
        match transaction(db, false, |db| wake(db, &account, id)) {
            Ok(wake) => old = wake,
            Err(failure) => return reply(Err(failure), 200),
        }
    }
    // Go reads wake bodies with DisallowUnknownFields and a 4 KiB limit.
    let input = folded(&body).map_err(|text| (400, text))?;
    let mut wake = old.clone();
    if id.is_none() {
        wake.agent_id = input.agent_id.clone().unwrap_or_default();
        wake.thread_id = input.thread_id.clone().unwrap_or_default();
        wake.enabled = true;
    }
    let now = now_ms()?;
    let result = (|| {
        let differs = |given: &Option<String>, current: &str| {
            given
                .as_deref()
                .is_some_and(|given| !given.is_empty() && given != current)
        };
        if differs(&input.agent_id, &wake.agent_id) || differs(&input.thread_id, &wake.thread_id) {
            return Err(INVALID);
        }
        if wake.rev != input.rev.unwrap_or_default() {
            return Err(write::CONFLICT);
        }
        if let Some(name) = &input.name {
            wake.name = name.trim().into();
        }
        if let Some(kind) = input.kind {
            wake.kind = kind;
        }
        if let Some(spec) = input.spec {
            wake.spec = spec;
        }
        if let Some(enabled) = input.enabled {
            wake.enabled = enabled;
        }
        configure(&mut wake, &old, now, input.renew.unwrap_or_default())?;
        transaction(db, true, |db| {
            write::same_account(db, call, &account)?;
            store(db, &account, wake)
        })
    })();
    reply(result.and_then(|wake| render(&wake.show()).map(Some)), 200)
}

// Go matches JSON keys case-insensitively; serde does not.
fn folded(body: &[u8]) -> Result<Input, &'static str> {
    const INVALID_TEXT: &str = "invalid request";
    fn lower(value: serde_json::Value, depth: u8) -> serde_json::Value {
        match value {
            serde_json::Value::Object(fields) if depth < 2 => fields
                .into_iter()
                .map(|(key, value)| (key.to_ascii_lowercase(), lower(value, depth + 1)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            value => value,
        }
    }
    let limited = &body[..body.len().min(4097)];
    let mut stream = serde_json::Deserializer::from_slice(limited).into_iter::<serde_json::Value>();
    let value = match stream.next() {
        Some(Ok(value)) if stream.byte_offset() <= 4096 => lower(value, 0),
        _ => return Err(INVALID_TEXT),
    };
    if body.len() > 4096 || stream.next().is_some() {
        return Err("expected one JSON object");
    }
    let spec_fields = ["time", "tz", "project_key", "repo", "branch"];
    if value
        .get("spec")
        .and_then(serde_json::Value::as_object)
        .is_some_and(|spec| spec.keys().any(|key| !spec_fields.contains(&key.as_str())))
    {
        return Err(INVALID_TEXT);
    }
    serde_json::from_value::<Option<Input>>(value)
        .map(Option::unwrap_or_default)
        .map_err(|_| INVALID_TEXT)
}

fn store(db: &mut Handle, account: &[u8], mut w: Wake) -> Result<Wake, Failure> {
    if w.name.trim().is_empty()
        || w.name.len() > 160
        || !matches!(
            w.kind.as_str(),
            "build_finished" | "build_needs_you" | "once" | "daily" | "ci"
        )
        || w.next_due < 0
        || w.expires_at < 0
    {
        return Err(INVALID);
    }
    write::active_member(db, account, &text_param(&w.thread_id), &w.agent_id)?;
    if w.id.is_empty() {
        if w.rev != 0 {
            return Err(INVALID);
        }
        w = Wake {
            id: new_id()?,
            rev: 1,
            schedule_key: new_id()?,
            last_slot: String::new(),
            last_status: String::new(),
            active_turn: String::new(),
            ci_state: String::new(),
            last_run_at: 0,
            failures: 0,
            silent_runs: 0,
            ..w
        };
        write::mutate(
            db,
            &[
                b"INSERT INTO crew_wakes(spec,id,account,agent_id,thread_id) VALUES(?,?,?,?,?)",
                &write::json_param(&w)?,
                &text_param(&w.id),
                account,
                &text_param(&w.agent_id),
                &text_param(&w.thread_id),
            ],
        )?;
        return Ok(w);
    }
    let old = wake(db, account, &w.id)?;
    if old.rev != w.rev || old.agent_id != w.agent_id || old.thread_id != w.thread_id {
        return Err(write::CONFLICT);
    }
    w.last_slot = old.last_slot.clone();
    w.last_status = old.last_status.clone();
    w.last_run_at = old.last_run_at;
    w.schedule_key = old.schedule_key.clone();
    w.failures = old.failures;
    w.silent_runs = old.silent_runs;
    w.active_turn = old.active_turn.clone();
    w.ci_state = old.ci_state.clone();
    if old.kind != w.kind || old.spec != w.spec || old.enabled != w.enabled {
        w.schedule_key = new_id()?;
        w.active_turn.clear();
        w.ci_state.clear();
        if !w.enabled && !old.active_turn.is_empty() {
            w.last_status = "canceled".into();
        }
        if w.enabled {
            w.failures = 0;
            w.silent_runs = 0;
            w.last_status.clear();
        }
    }
    w.rev = write::revision(w.rev)?;
    write::mutate(
        db,
        &[
            b"UPDATE crew_wakes SET spec=? WHERE account=? AND id=?",
            &write::json_param(&w)?,
            account,
            &text_param(&w.id),
        ],
    )?;
    Ok(w)
}

fn configure(w: &mut Wake, old: &Wake, now: i64, renew: bool) -> Result<(), Failure> {
    let spec = &w.spec;
    if spec.project_key.len() > 512 {
        return Err(INVALID);
    }
    let changed =
        old.id.is_empty() || w.kind != old.kind || w.spec != old.spec || w.enabled && !old.enabled;
    if spec.time.len() > 64
        || spec.tz.len() > 128
        || spec.repo.len() > 140
        || spec.branch.len() > 255
    {
        return Err(INVALID);
    }
    if !changed && !renew {
        return Ok(());
    }
    if w.kind != "once" {
        w.expires_at = now + LIFETIME_MS;
    }
    if !changed {
        return Ok(());
    }
    w.next_due = 0;
    w.source_since = now;
    match w.kind.as_str() {
        "once" => {
            let due = once(&w.spec.time).filter(|due| *due > now).ok_or(INVALID)?;
            w.next_due = due;
            w.expires_at = 0;
        }
        "daily" => w.next_due = next_daily(&w.spec, now)?,
        "ci" if valid_ci(&w.spec) => w.next_due = now,
        "build_finished" | "build_needs_you" => {}
        _ => return Err(INVALID),
    }
    Ok(())
}

// Go's time.RFC3339 layout: a literal T and Z, fractional seconds allowed.
fn once(time: &str) -> Option<i64> {
    let bytes = time.as_bytes();
    if bytes.get(10) != Some(&b'T') || time.ends_with('z') || bytes.get(4) != Some(&b'-') {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|due| due.timestamp_millis())
}

// The first instant after `after` whose wall time in the zone is the schedule's time.
// A wall time skipped by a transition is skipped; a repeated one takes its first instant.
fn next_daily(spec: &Schedule, after: i64) -> Result<i64, Failure> {
    let time = spec.time.as_bytes();
    let digits =
        |range: std::ops::Range<usize>| std::str::from_utf8(&time[range]).ok()?.parse::<i8>().ok();
    let (hour, minute) = match time {
        [a, b, b':', c, d] if [a, b, c, d].iter().all(|c| c.is_ascii_digit()) => {
            (digits(0..2), digits(3..5))
        }
        _ => (None, None),
    };
    let (Some(hour @ 0..24), Some(minute @ 0..60)) = (hour, minute) else {
        return Err(INVALID);
    };
    if spec.tz.is_empty() || spec.tz == "Local" {
        return Err(INVALID);
    }
    let zone = TimeZone::get(&spec.tz).map_err(|_| INVALID)?;
    let start = jiff::Timestamp::from_millisecond(after).map_err(|_| INVALID)?;
    let today = zone.to_datetime(start).date();
    for day in 0..3 {
        let Ok(date) = today.checked_add(jiff::Span::new().days(day)) else {
            break;
        };
        let wall = date.at(hour, minute, 0, 0);
        let offset = match zone.to_ambiguous_timestamp(wall).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset,
            AmbiguousOffset::Fold { before, after } => before.max(after),
            AmbiguousOffset::Gap { .. } => continue,
        };
        let Ok(due) = offset.to_timestamp(wall) else {
            continue;
        };
        if due > start {
            return Ok(due.as_millisecond());
        }
    }
    Err(INVALID)
}

fn valid_ci(spec: &Schedule) -> bool {
    let repo = spec.repo.to_ascii_lowercase();
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let owner_ok = (1..=39).contains(&owner.len())
        && owner.as_bytes()[0].is_ascii_alphanumeric()
        && owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-');
    let name_ok = (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'));
    if !owner_ok
        || !name_ok
        || name == "."
        || name == ".."
        || spec.project_key != format!("github.com/{repo}")
    {
        return false;
    }
    let branch = &spec.branch;
    if branch.is_empty()
        || branch.len() > 255
        || branch == "@"
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
        || branch.starts_with('-')
        || branch.ends_with('.')
    {
        return false;
    }
    branch.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && !part.ends_with(".lock")
            && !part.contains([' ', '~', '^', ':', '?', '*', '[', '\\'])
            && !part.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_skips_gaps_and_takes_the_first_repeated_instant() {
        let spec = |time: &str| Schedule {
            time: time.into(),
            tz: "America/New_York".into(),
            ..Schedule::default()
        };
        let ms = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .unwrap()
                .timestamp_millis()
        };
        // 2026-03-08 02:30 does not exist in New York; the next one is a day later.
        assert_eq!(
            next_daily(&spec("02:30"), ms("2026-03-08T05:00:00Z")).unwrap(),
            ms("2026-03-09T06:30:00Z")
        );
        // 2026-11-01 01:30 happens twice; the EDT instant comes first.
        assert_eq!(
            next_daily(&spec("01:30"), ms("2026-11-01T04:00:00Z")).unwrap(),
            ms("2026-11-01T05:30:00Z")
        );
        assert_eq!(
            next_daily(&spec("09:00"), ms("2026-12-17T14:00:00Z")).unwrap(),
            ms("2026-12-18T14:00:00Z")
        );
        assert!(next_daily(&spec("9:00"), 0).is_err());
        assert!(next_daily(
            &Schedule {
                time: "09:00".into(),
                tz: "Local".into(),
                ..Schedule::default()
            },
            0
        )
        .is_err());
    }

    #[test]
    fn ci_schedule_matches_go_rules() {
        let spec = |repo: &str, branch: &str| Schedule {
            repo: repo.into(),
            branch: branch.into(),
            project_key: format!("github.com/{}", repo.to_ascii_lowercase()),
            ..Schedule::default()
        };
        assert!(valid_ci(&spec("Owner/repo.rs", "feature/x")));
        for (repo, branch) in [
            ("owner/..", "main"),
            ("-owner/r", "main"),
            ("o/r", "a..b"),
            ("o/r", "x.lock"),
            ("o/r", ".hidden"),
            ("o/r", "a b"),
        ] {
            assert!(!valid_ci(&spec(repo, branch)), "{repo} {branch}");
        }
    }
}

use super::*;
use crate::gateway::integer_query;
use std::{collections::BTreeMap, sync::mpsc};

pub(super) type AgentEnv = BTreeMap<String, String>;

pub(super) struct IdleAgent {
    delay: Option<Duration>,
    // How long a sleeping agent's worker stays.
    pub(super) retire: Option<Duration>,
    // Start of the idle period, or of the sleep once the agent sleeps.
    since: Option<Instant>,
    wake_on_open: bool,
    retry_at: Option<Instant>,
    environment: Option<mpsc::Receiver<Result<AgentEnv>>>,
    refresh_environment: bool,
    controls: Vec<Request>,
    pub(super) sleeping: bool,
}

impl IdleAgent {
    pub(super) fn new(session: &Value, fixture: &str) -> Self {
        let delay = match field(session, "harness") {
            "claude" | "codex" if matches!(fixture, "idle" | "retire") => {
                Some(Duration::from_millis(50))
            }
            "codex" if fixture.is_empty() => Some(Duration::from_secs(300)),
            "claude" if fixture.is_empty() => Some(Duration::from_secs(1800)),
            _ => None,
        };
        let retire = delay.and(match fixture {
            "" => Some(Duration::from_secs(3600)),
            "retire" => Some(Duration::from_millis(150)),
            _ => None,
        });
        Self {
            delay,
            retire,
            since: None,
            wake_on_open: false,
            retry_at: None,
            environment: None,
            refresh_environment: false,
            controls: Vec::new(),
            sleeping: false,
        }
    }

    pub(super) fn awake(&mut self) {
        self.activity();
        self.wake_on_open = false;
        self.retry_at = None;
        self.sleeping = false;
    }

    pub(super) fn activity(&mut self) {
        self.since = None;
    }
}

#[cfg(test)]
#[test]
fn idle_agent_gives_claude_thirty_minutes_and_codex_helpers_five() {
    let helper = json!({"harness":"codex", "parent_id":"parent"});
    assert_eq!(
        IdleAgent::new(&helper, "").delay,
        Some(Duration::from_secs(300))
    );
    let claude = json!({"harness":"claude"});
    assert_eq!(
        IdleAgent::new(&claude, "").delay,
        Some(Duration::from_secs(1800))
    );
}

impl Chat<'_> {
    pub(super) fn opened_conversation(&mut self) {
        self.idle_agent.wake_on_open = self.idle_agent.sleeping;
    }

    pub(super) fn defer_idle_control(&mut self, req: Request) {
        if req.url().split('?').next() == Some("/restart") {
            let key = header(&req, "Idempotency-Key");
            if !crate::gateway::sessions::valid_operation_id(key) {
                return fail(req, 400, "restart requires a valid Idempotency-Key");
            }
            if self.restarts.iter().any(|op| op == key) {
                return reply(req, json!({"restarted":true}));
            }
            // A package reload: waking stages the project afresh, so there is nothing to restart.
            if query(req.url(), "when").as_deref() == Some("idle") {
                self.remember_restart(key.to_owned());
                return reply(req, json!({"restarted":true}));
            }
            // The gateway may have changed the Git identity before it sent this request.
            self.idle_agent.refresh_environment = self.idle_agent.environment.is_some();
        }
        self.idle_agent.controls.push(req);
    }

    pub(super) fn waking_agent(&self) -> bool {
        self.idle_agent.environment.is_some()
    }

    fn poll_idle_wake(&mut self) -> Option<Result<AgentEnv>> {
        if let Some(rx) = &self.idle_agent.environment {
            return match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("agent environment unavailable".into()))
                }
            };
        }
        let opened = std::mem::take(&mut self.idle_agent.wake_on_open);
        if !opened
            && self.idle_agent.controls.is_empty()
            && ((self.log.queue.is_empty() && self.deferred.is_none())
                || self
                    .idle_agent
                    .retry_at
                    .is_some_and(|at| Instant::now() < at))
        {
            return None;
        }
        // A gateway message waits for this worker to acknowledge the queue. Keep
        // serving requests while the gateway supplies the environment for wake-up.
        let (tx, rx) = mpsc::sync_channel(1);
        let home = self.home.to_owned();
        let id = self.log.id.clone();
        match thread::Builder::new()
            .name("worker-wake-environment".into())
            .spawn(move || {
                let _ = tx.send(session_environment(&home, &id, false));
            }) {
            Ok(_) => self.idle_agent.environment = Some(rx),
            Err(error) => return Some(Err(error.into())),
        }
        None
    }

    pub(super) fn idle_agent_tick(&mut self) {
        if self.idle_agent.sleeping {
            if let Some(environment) = self.poll_idle_wake() {
                self.idle_agent.environment = None;
                if std::mem::take(&mut self.idle_agent.refresh_environment) {
                    return;
                }
                let awake = environment.and_then(|env| self.connect(Some(env))).is_ok();
                if !awake {
                    self.agent = None;
                    self.idle_agent.retry_at = Some(Instant::now() + Duration::from_secs(30));
                    failure("worker.wake_idle_agent", 503, "");
                }
                for req in std::mem::take(&mut self.idle_agent.controls) {
                    if awake {
                        if req.url().split('?').next() == Some("/restart") {
                            self.remember_restart(header(&req, "Idempotency-Key").to_owned());
                        }
                        self.http(req);
                    } else {
                        fail(req, 503, "could not wake agent");
                    }
                }
            }
            return;
        }
        let Some(delay) = self.idle_agent.delay else {
            return;
        };
        let eligible = self.agent.as_ref().is_some_and(|agent| {
            agent.capabilities["loadSession"] == true && !agent.terminals.retained()
        }) && !self.session.is_empty()
            && self.idle()
            && !self.log.fold.in_turn
            && !self.log.has_live_children()
            && self.pending.is_empty()
            && self.config.is_empty()
            && self.steer.is_none()
            && self.steer_wait.is_none()
            && self.pause.is_none()
            && self.deferred.is_none()
            && self.due.is_none()
            && goal_over(&self.log.goal)
            && !self.exec_commands.running()
            && !self.tools_relay.as_ref().is_some_and(relay::Relay::running);
        if !eligible {
            self.idle_agent.since = None;
            return;
        }
        if self
            .idle_agent
            .since
            .get_or_insert_with(Instant::now)
            .elapsed()
            < delay
        {
            return;
        }
        // Codex can allocate a session ID before writing a native transcript. Wait for
        // a completed turn and keep the agent alive while durable tasks are outstanding.
        // Claude's cron jobs and native messaging socket belong to its process. Asking the
        // saved history, not memory, also recognises such a chat after the worker restarts.
        self.idle_agent.since = None;
        match keeps_awake(self.log.db, &self.log.id) {
            Some(0) => (),
            Some(1) => return,
            _ => return failure("worker.idle_agent_tasks", 500, ""),
        }
        if execute(
            self.log.db,
            DB_EXEC,
            &[
                b"UPDATE sessions
            SET state=json_set(state,'$.agent_sleeping',json('true'))
            WHERE id=? AND ended_at=0 AND closed_at=0 AND archived_at=0
              AND node_id=(SELECT node_id FROM local_node WHERE id=1)",
                &text_param(&self.log.id),
            ],
        )
        .is_err()
        {
            return failure("worker.sleep_idle_agent", 500, "");
        }
        // Prompts and sleep run on the same thread. A queued HTTP request will either
        // interrupt the idle period or wake this worker's same native session.
        self.agent = None;
        self.idle_agent.sleeping = true;
        self.idle_agent.since = Some(Instant::now());
    }

    // The worker follows its sleeping agent once nothing needs it. The returned lock holds back
    // senders that find no endpoint until the row has ended and a new worker can take the chat.
    pub(super) fn retire(&mut self) -> Result<Option<fs::File>> {
        let idle = &self.idle_agent;
        let due = idle
            .retire
            .filter(|&after| idle.since.is_some_and(|since| since.elapsed() >= after));
        let Some(after) = due.filter(|_| {
            idle.sleeping
                && idle.environment.is_none()
                && idle.controls.is_empty()
                && self.log.queue.is_empty()
                && !self.log.has_viewers()
                && !self.exec_commands.running()
                // A Crew turn waits on its live chat's endpoint.
                && self.launch.session["crew_link"]["turn_chat"] != true
        }) else {
            return Ok(None);
        };
        let lock =
            crate::gateway::lifecycle::open_lock(&self.endpoint.dir.join("prompt.lock"), true)?;
        // Never block: the holder may be waiting for this worker's answer.
        if lock.try_lock().is_err() {
            return Ok(None);
        }
        fs::remove_file(self.endpoint.dir.join("worker.json"))?;
        // A sender may have read the endpoint just before it went.
        // shortcut: one slower than this to connect gets an error; hold prompt.lock across
        // every send if that ever shows up in the logs.
        let end = Instant::now() + after.min(Duration::from_millis(200));
        while let Some(request) = self
            .endpoint
            .server
            .recv_timeout(end.saturating_duration_since(Instant::now()))?
        {
            // The gateway's health checks and page reads want an answer, not a worker that stays.
            if *request.method() == tiny_http::Method::Get && !request.url().contains("stream=1") {
                self.http(request);
                continue;
            }
            self.endpoint.publish()?;
            drop(lock);
            self.idle_agent.since = Some(Instant::now());
            self.http(request);
            return Ok(None);
        }
        Ok(Some(lock))
    }
}

// Paused, blocked and limited goals still wait for the agent; a cleared or met one is finished.
pub(in crate::gateway) fn goal_over(goal: &Value) -> bool {
    goal.is_null() || matches!(goal["state"].as_str(), Some("cleared" | "met"))
}

#[cfg(test)]
#[test]
fn only_a_finished_goal_lets_the_agent_sleep() {
    assert!(goal_over(&Value::Null));
    for state in ["cleared", "met"] {
        assert!(goal_over(&json!({ "state": state })), "{state}");
    }
    for state in ["active", "paused", "blocked", "limited"] {
        assert!(!goal_over(&json!({ "state": state })), "{state}");
    }
}

// 1 while the saved history says this agent process is still needed: no completed turn yet (Codex
// can allocate a session ID before writing a transcript), an open durable task, a prompt still
// queued, a turn that waits for a sign-in to carry on, or Claude's cron jobs and native messaging
// socket, which belong to the process. History survives a worker restart.
pub(in crate::gateway) fn keeps_awake(db: &mut Handle, id: &str) -> Option<i64> {
    integer_query(
        db,
        b"SELECT NOT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1
            AND kind='turn_end' AND json_extract(body,'$.payload.stopReason')='end_turn')
        OR EXISTS(SELECT 1 FROM agent_tasks
        WHERE state IN ('submitted','working','input_required')
        AND ((role='in' AND to_session=?1) OR (role='out' AND from_session=?1)))
        OR EXISTS(SELECT 1 FROM (SELECT kind, max(seq) FROM conversation_events WHERE session_id=?1
            AND kind IN ('queued_prompt','prompt','dequeued_prompt')
            AND json_extract(body,'$.payload.queueId')<>''
            GROUP BY json_extract(body,'$.payload.queueId')) WHERE kind='queued_prompt')
        OR coalesce((SELECT kind='notice' FROM conversation_events WHERE session_id=?1 AND (kind='prompt'
            OR kind='notice' AND json_extract(body,'$.payload.code')='auth_required')
            ORDER BY seq DESC LIMIT 1),0)
        OR EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1 AND (
            kind IN ('tool_call','tool_call_update') AND (
                json_extract(body,'$.payload._meta.claudeCode.toolName') IN ('CronCreate','SendMessage','ListAgents')
                OR json_extract(body,'$.payload.title')='CronCreate')
            OR kind='usage_update'
                AND json_extract(body,'$.payload._meta.\"_claude/origin\".kind')='peer'
                AND json_extract(body,'$.payload._meta.\"_claude/origin\".senderTaskId') IS NULL))",
        &[&text_param(id)],
    )
    .ok()
    .flatten()
}

#[cfg(test)]
#[test]
fn claude_jobs_and_native_messages_keep_the_agent_process() {
    let Some(path) = std::env::var_os("AGENTPACK_RUST_DB") else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    let lib = libraries::open_test_lib(Path::new(&path), "libap_db").unwrap();
    let mut db = crate::state::bootstrap::open(home.path(), &lib).unwrap();
    let add = |db: &mut Handle, seq: i64, kind: &str, payload: Value| {
        let body = json!({"kind":kind,"payload":payload}).to_string();
        execute(
            db,
            DB_EXEC,
            &[
                b"INSERT INTO conversation_events(session_id,seq,body) VALUES('chat',?,?)",
                &crate::gateway::integer(seq),
                &text_param(&body),
            ],
        )
        .unwrap();
    };
    assert_eq!(keeps_awake(&mut db, "chat"), Some(1));
    add(&mut db, 1, "turn_end", json!({"stopReason":"end_turn"}));
    // A person's message and a helper's report are not native messages.
    add(
        &mut db,
        2,
        "usage_update",
        json!({"_meta":{"_claude/origin":{"kind":"human"}}}),
    );
    add(
        &mut db,
        3,
        "usage_update",
        json!({"_meta":{"_claude/origin":{"kind":"peer","senderTaskId":"a1"}}}),
    );
    assert_eq!(keeps_awake(&mut db, "chat"), Some(0));
    execute(&mut db, DB_EXEC, &[b"INSERT INTO agent_tasks(id,role,from_session,to_session,state,created_at,updated_at) VALUES('t','out','chat','other','working',1,1)"]).unwrap();
    assert_eq!(keeps_awake(&mut db, "chat"), Some(1), "open task");
    execute(&mut db, DB_EXEC, &[b"DELETE FROM agent_tasks"]).unwrap();
    add(&mut db, 4, "queued_prompt", json!({"queueId":"q"}));
    assert_eq!(keeps_awake(&mut db, "chat"), Some(1), "queued prompt");
    add(&mut db, 5, "dequeued_prompt", json!({"queueId":"q"}));
    assert_eq!(keeps_awake(&mut db, "chat"), Some(0), "removed from the queue");
    add(&mut db, 6, "notice", json!({"code":"auth_required"}));
    assert_eq!(keeps_awake(&mut db, "chat"), Some(1), "waits for a sign-in");
    add(&mut db, 7, "prompt", json!({}));
    assert_eq!(keeps_awake(&mut db, "chat"), Some(0), "carried on");
    execute(&mut db, DB_EXEC, &[b"DELETE FROM conversation_events WHERE seq>3"]).unwrap();
    for (kind, payload) in [
        (
            "tool_call",
            json!({"_meta":{"claudeCode":{"toolName":"CronCreate"}}}),
        ),
        (
            "tool_call_update",
            json!({"_meta":{"claudeCode":{"toolName":"SendMessage"}}}),
        ),
        (
            "usage_update",
            json!({"_meta":{"_claude/origin":{"kind":"peer","from":"uds:/s"}}}),
        ),
    ] {
        add(&mut db, 4, kind, payload);
        assert_eq!(keeps_awake(&mut db, "chat"), Some(1), "{kind}");
        execute(
            &mut db,
            DB_EXEC,
            &[b"DELETE FROM conversation_events WHERE seq=4"],
        )
        .unwrap();
    }
}

use super::*;
use crate::gateway::integer_query;
use std::{collections::BTreeMap, sync::mpsc};

pub(super) type AgentEnv = BTreeMap<String, String>;

pub(super) struct IdleAgent {
    delay: Option<Duration>,
    since: Option<Instant>,
    claude_cron: bool,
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
            "claude" | "codex" if fixture == "idle" => Some(Duration::from_millis(250)),
            "codex" if fixture.is_empty() => Some(Duration::from_secs(300)),
            // Claude's native inbound messages use a process-owned socket, with no gateway inbox.
            _ => None,
        };
        Self {
            delay,
            since: None,
            claude_cron: false,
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
        self.claude_cron = false;
        self.wake_on_open = false;
        self.retry_at = None;
        self.sleeping = false;
    }

    pub(super) fn activity(&mut self) {
        self.since = None;
    }

    pub(super) fn observe_claude_tool(&mut self, kind: &str, update: &Value) {
        if matches!(kind, "tool_call" | "tool_call_update")
            && (update["_meta"]["claudeCode"]["toolName"] == "CronCreate"
                || update["title"] == "CronCreate")
        {
            // shortcut: the adapter has no active-cron listing, so keep its process after a create attempt until a new connection.
            self.claude_cron = true;
        }
    }
}

#[cfg(test)]
#[test]
fn idle_agent_keeps_claude_online_and_gives_codex_helpers_five_minutes() {
    let helper = json!({"harness":"codex", "parent_id":"parent"});
    assert_eq!(
        IdleAgent::new(&helper, "").delay,
        Some(Duration::from_secs(300))
    );
    let claude = json!({"harness":"claude"});
    assert_eq!(IdleAgent::new(&claude, "").delay, None);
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
            && (self.log.goal.is_null() || self.log.goal["state"] == "cleared")
            && !self.exec_commands.running()
            && !self.tools_relay.as_ref().is_some_and(relay::Relay::running)
            && !self.idle_agent.claude_cron;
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
        self.idle_agent.since = None;
        match integer_query(
            self.log.db,
            b"SELECT NOT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=?1
                AND kind='turn_end' AND json_extract(body,'$.payload.stopReason')='end_turn')
            OR EXISTS(SELECT 1 FROM agent_tasks
            WHERE state IN ('submitted','working','input_required')
            AND ((role='in' AND to_session=?1) OR (role='out' AND from_session=?1)))",
            &[&text_param(&self.log.id)],
        ) {
            Ok(Some(0)) => (),
            Ok(Some(1)) => return,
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
    }
}

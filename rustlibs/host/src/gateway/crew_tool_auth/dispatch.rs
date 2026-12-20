use super::*;
use crate::gateway::crew_threads::memory;
use std::sync::Mutex;
use worker_conversation::{crew_attempt_id, WorkerRecord};

pub(in crate::gateway) struct Dispatch<'a> {
    attempt: Attempt<'a>,
    worker: WorkerRecord,
    operation: String,
    submitted: AtomicBool,
    stopped: Mutex<bool>,
}

impl<'a> Dispatch<'a> {
    pub(in crate::gateway) fn admit(
        db: &mut Handle,
        home: &Path,
        attempt: Attempt<'a>,
        receipt: &serde_json::Map<String, Value>,
        selection: Option<&memory::MemorySelection>,
    ) -> Result<Self, Failure> {
        if attempt.attempt <= 0
            || attempt.revoked.load(Ordering::Acquire)
            || receipt.get("turn_id").and_then(Value::as_str) != Some(attempt.turn)
            || receipt.get("agent_id").and_then(Value::as_str) != Some(attempt.agent)
        {
            return Err(NO_ATTEMPT);
        }
        let scheduled = wake::Run::from_turn(attempt.turn)?;
        let receipt = serde_json::to_string(receipt).map_err(|_| UNAVAILABLE)?;
        let worker = transaction(db, true, |db| {
            let now = now_ms()?;
            // The scheduler already committed the wake slot and its cursor.
            let canceled = match &scheduled {
                Some(run) => !run.ready(db, &attempt, now)?,
                None => false,
            };
            // The prepared receipt and running attempt become visible together.
            exec(db, &[br#"
                UPDATE crew_turns AS t SET execution=CASE WHEN ?10=1 THEN json_set(execution,
                    '$.status','canceled','$.ended_at',?2,'$.rev',json_extract(execution,'$.rev')+1)
                ELSE json_remove(json_set(execution,
                    '$.status','running','$.attempt',?1,'$.started_at',?2,'$.ended_at',0,
                    '$.session_id',?3,'$.receipt',json(?4),'$.rev',json_extract(execution,'$.rev')+2),
                    '$.recalled_memory_ids') END
                WHERE t.account=?5 AND t.thread_id=?6 AND t.agent_id=?7 AND t.id=?8
                    AND json_extract(execution,'$.status')='queued'
                    AND json_type(execution,'$.attempt')='integer' AND json_extract(execution,'$.attempt')=?1-1
                    AND json_type(execution,'$.rev')='integer' AND json_extract(execution,'$.rev') BETWEEN 1 AND 9223372036854775805
                    AND EXISTS (SELECT 1 FROM crew_items i WHERE i.account=t.account AND i.thread_id=t.thread_id
                        AND i.seq=t.trigger_seq AND ((?9=0 AND t.id='route:'||i.id
                            AND ((i.author_kind='owner' AND i.kind IN ('message','answer'))
                                OR (i.author_kind IN ('system','agent') AND i.kind='handoff')
                                OR (i.author_kind='system' AND i.kind='build' AND i.op_id LIKE 'result:%')))
                            OR (?9=1 AND t.id=i.op_id AND i.author_kind='system' AND i.kind='wake')))
                    AND CASE WHEN ?10=1 THEN EXISTS (
                        SELECT 1 FROM crew_threads h JOIN local_node n ON n.id=1 AND n.node_id<>'' AND n.node_id=h.node_id
                        JOIN users u ON u.incarnation=h.account AND u.role='owner' AND u.disabled=0
                        WHERE h.id=t.thread_id AND h.account=t.account AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0)
                    ELSE NOT EXISTS (SELECT 1 FROM crew_turns r WHERE r.account=t.account AND r.thread_id=t.thread_id
                        AND json_extract(r.execution,'$.status')='running') END
                "#,
                &integer(attempt.attempt), &integer(now), &text_param(attempt.session), &text_param(&receipt),
                &text_param(attempt.account), &text_param(attempt.thread), &text_param(attempt.agent), &text_param(attempt.turn),
                &integer(i64::from(scheduled.is_some())), &integer(i64::from(canceled)),
            ])?;
            if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? != Some(1) {
                return Err(NO_ATTEMPT);
            }
            if let Some(run) = scheduled.as_ref().filter(|_| canceled) {
                run.finish(db, &attempt, "canceled", false)?;
                return Ok(None);
            }
            attempt.trigger(db, true)?;
            if let Some(selection) = selection {
                memory::validate_selection(
                    db,
                    attempt.account,
                    attempt.thread,
                    attempt.agent,
                    selection,
                )?;
            }
            WorkerRecord::load(home, attempt.session).map(Some)
        })?;
        let worker = worker.ok_or(NO_ATTEMPT)?;
        let operation = crew_attempt_id(attempt.turn, attempt.attempt);
        Ok(Self {
            attempt,
            worker,
            operation,
            submitted: AtomicBool::new(false),
            stopped: Mutex::new(false),
        })
    }

    pub(in crate::gateway) fn submit(&self, prompt: &str, images: &[Value]) -> Result<(), Failure> {
        if self.attempt.revoked.load(Ordering::Acquire)
            || self.submitted.swap(true, Ordering::AcqRel)
        {
            return Err(NO_ATTEMPT);
        }
        let body = if images.is_empty() {
            serde_json::json!({"text": prompt})
        } else {
            serde_json::json!({"text": prompt, "images": images})
        };
        if let Err(failure) = self.worker.submit_crew_prompt(
            &self.operation,
            !images.is_empty(),
            body.to_string().as_bytes(),
        ) {
            // A missing response cannot tell us whether the worker queued the prompt.
            self.stop()?;
            return Err(failure);
        }
        Ok(())
    }

    #[cfg(all(test, unix))]
    pub(super) fn read<T>(
        &self,
        db: &mut Handle,
        home: &Path,
        request: &Request,
        read: impl FnOnce(&mut Handle, &Attempt<'a>, i64) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let (session, token) = authenticate(home, request)?;
        let proof = unique_header(request, "Agentpack-Crew-Delivery")
            .ok()
            .flatten()
            .ok_or(NO_ATTEMPT)?;
        if session != self.attempt.session
            || !self.submitted.load(Ordering::Acquire)
            || self.attempt.revoked.load(Ordering::Acquire)
            || !self
                .worker
                .proves_crew_delivery(home, token, &self.operation, proof)
        {
            return Err(NO_ATTEMPT);
        }
        self.attempt.read(db, session, read)
    }

    pub(in crate::gateway) fn finish(&self, db: &mut Handle) -> Result<bool, Failure> {
        let stopped = self.stopped.lock().map_err(|_| UNAVAILABLE)?;
        if *stopped || !self.submitted.load(Ordering::Acquire) {
            return Err(NO_ATTEMPT);
        }
        finish_attempt(db, &self.attempt, &self.operation)
    }

    pub(in crate::gateway) fn reconcile(
        db: &mut Handle,
        attempt: &Attempt<'_>,
    ) -> Result<(), Failure> {
        finish_attempt(db, attempt, &crew_attempt_id(attempt.turn, attempt.attempt)).map(|_| ())
    }

    pub(in crate::gateway) fn stop(&self) -> Result<(), Failure> {
        {
            let mut stopped = self.stopped.lock().map_err(|_| UNAVAILABLE)?;
            *stopped = true;
            self.revoke();
        }
        self.worker.cancel_crew_prompt(&self.operation)
    }

    pub(in crate::gateway) fn interrupt(&self, db: &mut Handle) -> Result<(), Failure> {
        transaction(db, false, |db| self.attempt.trigger(db, false))?;
        // The worker must acknowledge draining before the slot can be released.
        self.stop()?;
        transaction(db, true, |db| {
            let trigger = self.attempt.trigger(db, false)?;
            let mut result =
                outcome::read(db, self.attempt.session, &self.operation)?.unwrap_or_default();
            result.status = "interrupted";
            outcome::commit(db, &self.attempt, trigger, result)
        })
    }

    fn revoke(&self) {
        self.attempt.revoked.store(true, Ordering::Release);
    }
}

fn finish_attempt(
    db: &mut Handle,
    attempt: &Attempt<'_>,
    operation: &str,
) -> Result<bool, Failure> {
    transaction(db, true, |db| {
        let trigger = attempt.trigger(db, false)?;
        let Some(result) = outcome::read(db, attempt.session, operation)? else {
            return Ok(false);
        };
        attempt.revoked.store(true, Ordering::Release);
        outcome::commit(db, attempt, trigger, result)?;
        Ok(true)
    })
}

impl Drop for Dispatch<'_> {
    fn drop(&mut self) {
        self.revoke();
    }
}

use super::*;
use std::sync::Mutex;
use worker_conversation::{crew_attempt_id, WorkerRecord};

pub(super) struct Dispatch<'a> {
    attempt: Attempt<'a>,
    worker: WorkerRecord,
    operation: String,
    submitted: AtomicBool,
    stopped: Mutex<bool>,
}

impl<'a> Dispatch<'a> {
    pub(super) fn admit(
        db: &mut Handle,
        home: &Path,
        attempt: Attempt<'a>,
        receipt: &serde_json::Map<String, Value>,
    ) -> Result<Self, Failure> {
        if attempt.attempt <= 0
            || attempt.revoked.load(Ordering::Acquire)
            || receipt.get("turn_id").and_then(Value::as_str) != Some(attempt.turn)
            || receipt.get("agent_id").and_then(Value::as_str) != Some(attempt.agent)
        {
            return Err(NO_ATTEMPT);
        }
        let worker = WorkerRecord::load(home, attempt.session)?;
        let receipt = serde_json::to_string(receipt).map_err(|_| UNAVAILABLE)?;
        transaction(db, true, |db| {
            // shortcut: direct owner posts only, until native wake and handoff admission land.
            // The prepared receipt and running attempt become visible together.
            exec(db, &[br#"
                UPDATE crew_turns AS t SET execution=json_remove(json_set(execution,
                    '$.status','running','$.attempt',?1,'$.started_at',?2,'$.ended_at',0,
                    '$.session_id',?3,'$.receipt',json(?4),'$.rev',json_extract(execution,'$.rev')+2),
                    '$.recalled_memory_ids')
                WHERE t.account=?5 AND t.thread_id=?6 AND t.agent_id=?7 AND t.id=?8
                    AND json_extract(execution,'$.status')='queued'
                    AND json_type(execution,'$.attempt')='integer' AND json_extract(execution,'$.attempt')=?1-1
                    AND json_type(execution,'$.rev')='integer' AND json_extract(execution,'$.rev') BETWEEN 1 AND 9223372036854775805
                    AND chain_depth=1 AND chain_root=t.id
                    AND EXISTS (SELECT 1 FROM crew_items i WHERE i.account=t.account AND i.thread_id=t.thread_id
                        AND i.seq=t.trigger_seq AND t.id='route:'||i.id AND i.author_kind='owner' AND i.kind='message')
                    AND NOT EXISTS (SELECT 1 FROM crew_turns r WHERE r.account=t.account AND r.thread_id=t.thread_id
                        AND json_extract(r.execution,'$.status')='running')
                "#,
                &integer(attempt.attempt), &integer(now_ms()?), &text_param(attempt.session), &text_param(&receipt),
                &text_param(attempt.account), &text_param(attempt.thread), &text_param(attempt.agent), &text_param(attempt.turn),
            ])?;
            if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? != Some(1) {
                return Err(NO_ATTEMPT);
            }
            attempt.trigger(db, true)?;
            Ok(())
        })?;
        let operation = crew_attempt_id(attempt.turn, attempt.attempt);
        Ok(Self {
            attempt,
            worker,
            operation,
            submitted: AtomicBool::new(false),
            stopped: Mutex::new(false),
        })
    }

    pub(super) fn submit(&self, prompt: &str) -> Result<(), Failure> {
        if self.attempt.revoked.load(Ordering::Acquire)
            || self.submitted.swap(true, Ordering::AcqRel)
        {
            return Err(NO_ATTEMPT);
        }
        let body = serde_json::json!({"text": prompt}).to_string();
        if let Err(failure) = self
            .worker
            .submit_crew_prompt(&self.operation, body.as_bytes())
        {
            // A missing response cannot tell us whether the worker queued the prompt.
            self.stop()?;
            return Err(failure);
        }
        Ok(())
    }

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

    pub(super) fn finish(&self, db: &mut Handle) -> Result<bool, Failure> {
        let stopped = self.stopped.lock().map_err(|_| UNAVAILABLE)?;
        if *stopped || !self.submitted.load(Ordering::Acquire) {
            return Err(NO_ATTEMPT);
        }
        transaction(db, true, |db| {
            let trigger = self.attempt.trigger(db, false)?;
            let Some(result) = outcome::read(db, self.attempt.session, &self.operation)? else {
                return Ok(false);
            };
            self.revoke();
            outcome::commit(db, &self.attempt, trigger, result)?;
            Ok(true)
        })
    }

    pub(super) fn stop(&self) -> Result<(), Failure> {
        {
            let mut stopped = self.stopped.lock().map_err(|_| UNAVAILABLE)?;
            *stopped = true;
            self.revoke();
        }
        self.worker.cancel_crew_prompt(&self.operation)
    }

    fn revoke(&self) {
        self.attempt.revoked.store(true, Ordering::Release);
    }
}

impl Drop for Dispatch<'_> {
    fn drop(&mut self) {
        self.revoke();
    }
}

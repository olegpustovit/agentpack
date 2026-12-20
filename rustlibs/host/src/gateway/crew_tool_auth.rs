use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use {subtle::ConstantTimeEq, zeroize::Zeroizing};

mod dispatch;
mod outcome;
mod wake;

pub(in crate::gateway) use dispatch::Dispatch;

#[cfg(all(test, unix))]
const INVALID_TOKEN: Failure = (401, "invalid_token");
use super::crew_threads::attempt::{Attempt, NO_ATTEMPT};

#[derive(Clone)]
pub(super) struct Delivery {
    bearer: Zeroizing<String>,
    proof: Option<Zeroizing<String>>,
    pub(super) operation: String,
}

impl Delivery {
    pub(super) fn capture(
        db: &mut Handle,
        chat: &str,
        bearer: &str,
        proof: Option<&str>,
    ) -> Result<Self, Failure> {
        let operation = match proof {
            Some(proof) => proof.split_once('.').map(|(op, _)| op.to_owned()),
            // Go workers forward only the authenticated chat bearer.
            None => active_prompt(db, chat)?,
        };
        Ok(Self {
            bearer: Zeroizing::new(bearer.to_owned()),
            proof: proof.map(|p| Zeroizing::new(p.to_owned())),
            operation: operation.unwrap_or_default(),
        })
    }

    pub(super) fn valid_for(
        &self,
        db: &mut Handle,
        home: &Path,
        chat: &str,
        operation: &str,
    ) -> bool {
        if self.operation.is_empty() || self.operation != operation {
            return false;
        }
        let Ok(worker) = worker_conversation::WorkerRecord::load(home, chat) else {
            return false;
        };
        if let Some(proof) = &self.proof {
            return worker.proves_crew_delivery(home, &self.bearer, operation, proof);
        }
        if worker.crew_delivery {
            return false;
        }
        let current = Zeroizing::new(
            worker_conversation::read_private_session_file(home, chat, "tools.token")
                .unwrap_or_default(),
        );
        bool::from(current.as_slice().ct_eq(self.bearer.as_bytes()))
            && active_prompt(db, chat).is_ok_and(|active| active.as_deref() == Some(operation))
    }
}

fn active_prompt(db: &mut Handle, chat: &str) -> Result<Option<String>, Failure> {
    // Capture once, before a tool or script can outlive its originating prompt.
    Ok(crew_threads::rows(db, "SELECT CASE WHEN kind='prompt' THEN coalesce(json_extract(body,'$.payload.queueId'),'') ELSE '' END
        FROM conversation_events WHERE session_id=? AND kind IN ('prompt','turn_end','agent_exit','crew_attempt_end')
        AND coalesce(json_extract(body,'$.payload._subagent'),'')=''
        AND (kind<>'prompt' OR json_extract(body,'$.payload.steered') IS NOT 1)
        ORDER BY seq DESC LIMIT 1", &[&text_param(chat)], 1, db_string)?.pop().filter(|id| !id.is_empty()))
}

impl Attempt<'_> {
    /// Ends a turn without a reply (Go's FinishCrewTurn for a failed or interrupted attempt). A
    /// running turn no live dispatcher owns keeps its attempt; a queued one the dispatcher could
    /// not admit counts this attempt, as Go's claim did before the chat started. The receipt is
    /// recorded only when the turn has none.
    pub(in crate::gateway) fn abandon(
        &self,
        db: &mut Handle,
        status: &str,
        receipt: Option<&str>,
    ) -> Result<(), Failure> {
        transaction(db, true, |db| {
            let at = integer(now_ms()?);
            exec(db, &[br#"
                UPDATE crew_turns SET execution=json_set(
                    CASE WHEN ?5 IS NULL OR json_type(execution,'$.receipt')='object' THEN execution
                        ELSE json_set(execution,'$.receipt',json(?5)) END,
                    '$.status',?1,'$.ended_at',?2,'$.rev',json_extract(execution,'$.rev')+1,'$.attempt',?3,
                    '$.started_at',CASE WHEN json_extract(execution,'$.status')='queued' THEN ?2 ELSE json_extract(execution,'$.started_at') END,
                    '$.session_id',CASE WHEN ?4='' THEN json_extract(execution,'$.session_id') ELSE ?4 END)
                WHERE account=?6 AND id=?7 AND thread_id=?8 AND agent_id=?9 AND (
                    json_extract(execution,'$.status')='queued' AND json_extract(execution,'$.attempt')=?3-1
                    OR json_extract(execution,'$.status')='running' AND json_extract(execution,'$.attempt')=?3)
                "#, &text_param(status), &at, &integer(self.attempt), &text_param(self.session),
                &receipt.map_or(vec![5], text_param), &text_param(self.account), &text_param(self.turn),
                &text_param(self.thread), &text_param(self.agent)])?;
            if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? != Some(1) {
                return Err(NO_ATTEMPT);
            }
            match wake::Run::from_turn(self.turn)? {
                Some(run) => {
                    let visible = self.visible(db)?;
                    run.finish(db, self, status, visible)
                }
                None => Ok(()),
            }
        })
    }

    fn visible(&self, db: &mut Handle) -> Result<bool, Failure> {
        integer_query(db, b"SELECT coalesce(json_extract(execution,'$.visible'),0) FROM crew_turns WHERE id=? AND account=? AND thread_id=?", &[&text_param(self.turn), &text_param(self.account), &text_param(self.thread)])
            .map(|value| value == Some(1)).map_err(|_| UNAVAILABLE)
    }

    /// Commits the waiting status in the same transaction as the agent's question.
    pub(in crate::gateway) fn needs_you(&self, db: &mut Handle) -> Result<(), Failure> {
        exec(db, &[br#"
            UPDATE crew_turns SET execution=json_set(execution,'$.status','needs_you','$.visible',json('true'),
                '$.rev',json_extract(execution,'$.rev')+1) WHERE id=? AND account=?
            "#, &text_param(self.turn), &text_param(self.account)])?;
        if let Some(run) = wake::Run::from_turn(self.turn)? {
            run.finish(db, self, "needs_you", true)?;
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
fn authenticate<'a>(home: &Path, request: &'a Request) -> Result<(&'a str, &'a str), Failure> {
    if request.method() != &Method::Post
        || request.url() != "/mcp"
        || !request
            .remote_addr()
            .is_some_and(|peer| peer.ip().is_loopback())
        || [
            "Origin",
            "Forwarded",
            "X-Forwarded-For",
            "X-Forwarded-Host",
            "X-Forwarded-Proto",
        ]
        .iter()
        .any(|name| unique_header(request, name) != Ok(None))
    {
        return Err(INVALID_TOKEN);
    }
    let token = unique_header(request, "Authorization")
        .ok()
        .flatten()
        .and_then(|header| header.strip_prefix("Bearer "))
        .ok_or(INVALID_TOKEN)?;
    let (session, secret) = token.split_once('.').ok_or(INVALID_TOKEN)?;
    if session.len() > 128 || secret.len() != 64 || !secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID_TOKEN);
    }
    let stored = Zeroizing::new(
        worker_conversation::read_private_session_file(home, session, "tools.token")
            .map_err(|_| INVALID_TOKEN)?,
    );
    if !bool::from(stored.as_slice().ct_eq(token.as_bytes())) {
        return Err(INVALID_TOKEN);
    }
    Ok((session, token))
}

#[cfg(all(test, unix))]
mod tests;

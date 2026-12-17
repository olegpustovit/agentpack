use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(all(test, unix))]
use {subtle::ConstantTimeEq, zeroize::Zeroizing};

mod dispatch;
mod outcome;
mod wake;

pub(in crate::gateway) use dispatch::Dispatch;

#[cfg(all(test, unix))]
const INVALID_TOKEN: Failure = (401, "invalid_token");
pub(in crate::gateway) const NO_ATTEMPT: Failure = (404, "no active Crew turn");

// Captured by the dispatcher when the attempt is admitted. Never populated from
// tool arguments or from whichever attempt happens to be running at call time.
pub(in crate::gateway) struct Attempt<'a> {
    pub(in crate::gateway) session: &'a str,
    pub(in crate::gateway) account: &'a str,
    pub(in crate::gateway) thread: &'a str,
    pub(in crate::gateway) agent: &'a str,
    pub(in crate::gateway) turn: &'a str,
    pub(in crate::gateway) attempt: i64,
    revoked: AtomicBool,
}

impl<'a> Attempt<'a> {
    pub(in crate::gateway) fn new(
        session: &'a str,
        account: &'a str,
        thread: &'a str,
        agent: &'a str,
        turn: &'a str,
        attempt: i64,
    ) -> Self {
        Self {
            session,
            account,
            thread,
            agent,
            turn,
            attempt,
            revoked: AtomicBool::new(false),
        }
    }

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
                Some(run) => run.finish(db, self, status, false),
                None => Ok(()),
            }
        })
    }

    #[cfg(all(test, unix))]
    fn read<T>(
        &self,
        db: &mut Handle,
        session: &str,
        read: impl FnOnce(&mut Handle, &Self, i64) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        if session != self.session || self.attempt <= 0 || self.revoked.load(Ordering::Acquire) {
            return Err(NO_ATTEMPT);
        }
        // Validate the captured attempt and perform the read on the same snapshot.
        transaction(db, false, |db| {
            let trigger = self.trigger(db, true)?;
            if self.revoked.load(Ordering::Acquire) {
                return Err(NO_ATTEMPT);
            }
            let result = read(db, self, trigger)?;
            if self.revoked.load(Ordering::Acquire) {
                return Err(NO_ATTEMPT);
            }
            Ok(result)
        })
    }

    pub(in crate::gateway) fn trigger(&self, db: &mut Handle, live: bool) -> Result<i64, Failure> {
        integer_query(db, br#"
                SELECT t.trigger_seq FROM crew_turns t
                JOIN crew_threads h ON h.id=t.thread_id AND h.account=t.account
                JOIN crew_members m ON m.thread_id=t.thread_id AND m.account=t.account AND m.agent_id=t.agent_id
                JOIN crew_agents a ON a.id=t.agent_id AND a.account=t.account
                JOIN sessions s ON s.id=?1
                JOIN users u ON u.incarnation=t.account
                JOIN local_node n ON n.id=1 AND n.node_id<>'' AND n.node_id=h.node_id AND n.node_id=s.node_id
                WHERE t.account=?2 AND t.thread_id=?3 AND t.agent_id=?4 AND t.id=?5
                  AND json_extract(t.execution,'$.status')='running'
                  AND json_type(t.execution,'$.attempt')='integer' AND json_extract(t.execution,'$.attempt')=?6
                  AND json_extract(t.execution,'$.session_id')=s.id AND json_type(t.execution,'$.receipt')='object'
                  AND t.trigger_seq>0 AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0
                  AND json_type(m.spec,'$.active')='true' AND coalesce(json_extract(a.spec,'$.retired_at'),0)=0
                  AND u.role='owner' AND u.disabled=0
                  AND s.transport='acp' AND s.archived_at=0
                  AND (?7=0 OR (s.tools=1 AND s.ended_at=0 AND s.closed_at=0))
                  AND CASE WHEN json_valid(s.started_by) THEN
                      json_extract(s.started_by,'$.incarnation')=u.incarnation AND json_extract(s.started_by,'$.user')=u.email END
                  AND CASE WHEN json_valid(s.crew_link) THEN
                      json_type(s.crew_link,'$.turn_chat')='true' AND json_extract(s.crew_link,'$.thread_id')=t.thread_id
                      AND json_extract(s.crew_link,'$.agent_id')=t.agent_id END
            "#, &[
                &text_param(self.session), &text_param(self.account), &text_param(self.thread),
                &text_param(self.agent), &text_param(self.turn), &integer(self.attempt), &integer(i64::from(live)),
            ]).map_err(|_| UNAVAILABLE)?.ok_or(NO_ATTEMPT)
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

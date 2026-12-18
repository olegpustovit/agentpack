use super::*;
use std::sync::atomic::AtomicBool;
#[cfg(all(test, unix))]
use std::sync::atomic::Ordering;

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
    pub(in crate::gateway) revoked: AtomicBool,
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

    #[cfg(all(test, unix))]
    pub(in crate::gateway) fn read<T>(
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
}

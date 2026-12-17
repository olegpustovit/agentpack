use super::*;
use serde::{Deserialize, Serialize};

pub(super) struct Run<'a> {
    id: &'a str,
    digest: &'a str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Wake {
    kind: String,
    expires_at: i64,
    #[serde(flatten)]
    runtime: Runtime,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Runtime {
    schedule_key: String,
    enabled: bool,
    next_due: i64,
    last_slot: String,
    last_status: String,
    last_run_at: i64,
    failures: i64,
    silent_runs: i64,
    active_turn: String,
    source_since: i64,
    ci_state: String,
}

impl<'a> Run<'a> {
    pub(super) fn from_turn(turn: &'a str) -> Result<Option<Self>, Failure> {
        let Some(rest) = turn.strip_prefix("wake:") else {
            return Ok(None);
        };
        let (id, digest) = rest.split_once(':').ok_or(NO_ATTEMPT)?;
        if id.is_empty()
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(NO_ATTEMPT);
        }
        Ok(Some(Self { id, digest }))
    }

    fn load(&self, db: &mut Handle, attempt: &Attempt<'_>) -> Result<Option<Wake>, Failure> {
        let mut wake = None;
        bound_rows(db, DB_PREPARE, br#"
            SELECT CASE WHEN coalesce(json_extract(runtime,'$.schedule_key'),'')=coalesce(json_extract(spec,'$.schedule_key'),'')
                THEN json_patch(spec,runtime)
                ELSE json_patch(spec,json_object(
                    'last_slot',coalesce(json_extract(runtime,'$.last_slot'),json_extract(spec,'$.last_slot')),
                    'last_run_at',coalesce(json_extract(runtime,'$.last_run_at'),json_extract(spec,'$.last_run_at')))) END
            FROM crew_wakes WHERE id=? AND account=? AND thread_id=? AND agent_id=?
            "#, &[&text_param(self.id), &text_param(attempt.account), &text_param(attempt.thread), &text_param(attempt.agent)], 1, |row| {
            wake = Some(serde_json::from_str::<Wake>(&db_string(row)?).map_err(|_| "invalid Crew wake")?);
            Ok(())
        }).map_err(|_| UNAVAILABLE)?;
        Ok(wake)
    }

    fn check_slot(
        &self,
        db: &mut Handle,
        attempt: &Attempt<'_>,
        slot: &str,
    ) -> Result<(), Failure> {
        if slot.is_empty() || slot.len() > 256 {
            return Err(NO_ATTEMPT);
        }
        let hash: String = Sha256::digest(slot.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if hash != self.digest {
            return Err(NO_ATTEMPT);
        }
        if integer_query(
            db,
            b"SELECT EXISTS(SELECT 1 FROM crew_wake_runs WHERE account=? AND wake_id=? AND slot=?)",
            &[
                &text_param(attempt.account),
                &text_param(self.id),
                &text_param(slot),
            ],
        )
        .map_err(|_| UNAVAILABLE)?
            != Some(1)
        {
            return Err(NO_ATTEMPT);
        }
        Ok(())
    }

    pub(super) fn ready(
        &self,
        db: &mut Handle,
        attempt: &Attempt<'_>,
        now: i64,
    ) -> Result<bool, Failure> {
        let Some(wake) = self.load(db, attempt)? else {
            return Ok(false);
        };
        if wake.runtime.active_turn != attempt.turn {
            return Ok(false);
        }
        self.check_slot(db, attempt, &wake.runtime.last_slot)?;
        Ok(wake.expires_at == 0 || wake.expires_at > now)
    }

    pub(super) fn finish(
        &self,
        db: &mut Handle,
        attempt: &Attempt<'_>,
        status: &str,
        visible: bool,
    ) -> Result<(), Failure> {
        let Some(Wake {
            kind, mut runtime, ..
        }) = self.load(db, attempt)?
        else {
            return Ok(());
        };
        if runtime.active_turn != attempt.turn {
            return Ok(());
        }
        self.check_slot(db, attempt, &runtime.last_slot)?;
        runtime.active_turn.clear();
        runtime.last_status = status.to_owned();
        match status {
            "failed" | "interrupted" => {
                runtime.failures = runtime.failures.checked_add(1).ok_or(UNAVAILABLE)?;
                runtime.silent_runs = 0;
            }
            "completed" => {
                runtime.failures = 0;
                runtime.silent_runs = if visible {
                    0
                } else {
                    runtime.silent_runs.checked_add(1).ok_or(UNAVAILABLE)?
                };
            }
            _ => {}
        }
        if runtime.failures >= 3
            || runtime.silent_runs >= 10
            || kind == "once" && runtime.next_due == 0
        {
            runtime.enabled = false;
        }
        let runtime = serde_json::to_string(&runtime).map_err(|_| UNAVAILABLE)?;
        exec(db, &[b"UPDATE crew_wakes SET runtime=? WHERE id=? AND account=? AND thread_id=? AND agent_id=?",
            &text_param(&runtime), &text_param(self.id), &text_param(attempt.account),
            &text_param(attempt.thread), &text_param(attempt.agent)])
    }
}

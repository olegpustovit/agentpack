use super::*;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
struct Selection {
    supplied: Option<Vec<Option<MemoryRef>>>,
    recalled: Option<Vec<Option<String>>>,
}

#[derive(Deserialize)]
struct MemoryRef {
    id: Option<String>,
}

pub(super) fn record(
    db: &mut Handle,
    attempt: &Attempt<'_>,
    reply_seq: i64,
    reply_id: &str,
    at: &[u8],
) -> Result<(), Failure> {
    let account = text_param(attempt.account);
    let thread = text_param(attempt.thread);
    let agent = text_param(attempt.agent);
    let mut selection = None;
    bound_rows(
        db,
        DB_PREPARE,
        br#"
        SELECT json_object('supplied',json_extract(execution,'$.receipt.memories'),
                           'recalled',json_extract(execution,'$.recalled_memory_ids'))
        FROM crew_turns WHERE id=? AND account=? AND thread_id=? AND agent_id=?
        "#,
        &[&text_param(attempt.turn), &account, &thread, &agent],
        1,
        |row| {
            selection = Some(
                serde_json::from_str::<Selection>(&db_string(row)?)
                    .map_err(|_| "invalid Crew memory selection")?,
            );
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let Selection { supplied, recalled } = selection.ok_or(NO_ATTEMPT)?;
    let supplied = supplied
        .iter()
        .flatten()
        .flatten()
        .filter_map(|m| m.id.as_deref());
    let recalled = recalled.iter().flatten().flatten().map(String::as_str);
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut recalled_ids = Vec::new();
    for (id, recalled) in supplied
        .map(|id| (id, false))
        .chain(recalled.map(|id| (id, true)))
    {
        if id.is_empty() || !seen.insert(id) {
            continue;
        }
        // Re-evaluate the audience at finish, because roster, project, and memory state can change after admission.
        exec(db, &[br#"
            INSERT INTO crew_memory_use(id,uses,last_used)
            SELECT m.id,1,?1 FROM crew_memories m
            JOIN crew_threads h ON h.id=?2 AND h.account=m.account
            WHERE m.id=?3 AND m.account=?4 AND json_extract(m.state,'$.status')='active'
                AND m.valid_from<=?1 AND (json_extract(m.state,'$.valid_to')=0 OR json_extract(m.state,'$.valid_to')>?1)
                AND ((m.scope='owner' AND m.scope_id='') OR (m.scope='thread' AND m.scope_id=h.id)
                    OR (m.scope='project' AND m.scope_id<>'' AND m.scope_id=json_extract(h.spec,'$.project_key'))
                    OR (m.scope='agent' AND m.scope_id=?5 AND 1=(SELECT count(*) FROM crew_members
                        WHERE account=m.account AND thread_id=h.id AND json_extract(spec,'$.active')=1)))
            ON CONFLICT(id) DO UPDATE SET uses=uses+1,last_used=max(last_used,excluded.last_used)
            "#, at, &thread, &text_param(id), &account, &agent])?;
        if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? == Some(1) {
            ids.push(id);
            if recalled {
                recalled_ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        return Ok(());
    }
    let mut body = serde_json::json!({"ids": ids});
    if !recalled_ids.is_empty() {
        body["recalled"] = serde_json::json!(recalled_ids);
    }
    let body = saved_sessions::escape_json(&body.to_string());
    if body.len() > MAX_REPLY_BYTES {
        return Err(UNAVAILABLE);
    }
    let seq = reply_seq.checked_add(1).ok_or(UNAVAILABLE)?;
    exec(db, &[br#"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,reply_to,op_id)
        VALUES(?,?,?,?,?,'system','memory_used',?,?,?)"#, &thread, &integer(seq), &text_param(&new_id()?),
        &account, at, &text_param(&body), &integer(reply_seq), &text_param(&format!("memory:used:{reply_id}"))])
}

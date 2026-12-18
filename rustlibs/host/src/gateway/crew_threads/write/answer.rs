use super::*;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    op_id: Option<String>,
    value: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(in crate::gateway::crew_threads) struct Transfer {
    #[serde(deserialize_with = "nullable")]
    pub to: String,
    #[serde(deserialize_with = "nullable")]
    pub from: String,
    #[serde(deserialize_with = "nullable")]
    pub objective: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub done_when: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub question: String,
    #[serde(deserialize_with = "nullable")]
    pub mode: String,
    #[serde(deserialize_with = "nullable")]
    pub turn_id: String,
    #[serde(
        deserialize_with = "nullable",
        skip_serializing_if = "String::is_empty"
    )]
    pub text: String,
}

fn valid_op(op: &str) -> bool {
    !op.is_empty() && op.len() <= 256 && op.trim() == op && !op.contains(':')
}

pub(in crate::gateway::crew_threads) enum Answer {
    Thread(String),
    Build(String, builds::Reservation),
}

// An owner's answer completes the waiting question turn and routes back to its agent.
pub(in super::super) fn answer(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    thread_id: &str,
    seq: &str,
) -> Result<Answer, Failure> {
    let (account, raw) = write_body(db, request, call)?;
    let id = text_param(thread_id);
    transaction(db, true, |db| {
        same_account(db, call, &account)?;
        let node = local_node(db)?;
        let thread = local_thread(db, &account, &id, &node)?;
        let input: Input = serde_json::from_slice::<Option<Input>>(&raw)
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        let (op_id, value) = (
            input.op_id.unwrap_or_default(),
            input.value.unwrap_or_default(),
        );
        if !valid_op(&op_id) || value.trim().is_empty() || value.len() > 4096 {
            return Err(INVALID);
        }
        let seq = seq
            .parse::<i64>()
            .ok()
            .filter(|seq| *seq > 0)
            .ok_or(INVALID)?;
        let question = item(db, &account, &id, "seq", &integer(seq))?.ok_or(NOT_FOUND)?;
        if question.kind == "build_request" || question.kind == "build" {
            let owner = std::str::from_utf8(&account[1..])
                .map_err(|_| crew_failure())?
                .to_owned();
            adopt(db, &account, &id, &text_param(&node), &thread)?;
            return builds::answer(db, &account, &id, question, &op_id, &value)
                .map(|build| Answer::Build(owner, build));
        }
        if question.kind != "question" {
            return Err(NOT_FOUND);
        }
        let body = saved_sessions::escape_json(&serde_json::json!({"value": value}).to_string());
        let op = text_param(&op_id);
        adopt(db, &account, &id, &text_param(&node), &thread)?;
        if let Some(prior) = item(db, &account, &id, "op_id", &op)? {
            if prior.kind != "answer"
                || prior.author_kind != "owner"
                || !prior.author_id.is_empty()
                || prior.reply_to != seq
                || !prior.to.as_ref().is_none_or(Vec::is_empty)
                || prior.body.get() != body
            {
                return Err(CONFLICT);
            }
            return routed(db, &account, &id, prior).map(Answer::Thread);
        }
        if thread.archived_ms != 0 {
            return Err(CONFLICT);
        }
        let turn = rows(
            db,
            &format!("{TURN} AND 'question:'||id=?"),
            &[&account, &id, &text_param(&question.op_id)],
            4,
            scan_turn,
        )?
        .pop()
        .ok_or(NOT_FOUND)?;
        if turn.execution.status != "needs_you" {
            return Err(CONFLICT);
        }
        let item_id = new_id()?;
        let seq_param = integer(
            high_water(db, &account, &id)?
                .checked_add(1)
                .ok_or(CONFLICT)?,
        );
        mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,reply_to,op_id)
            VALUES(?,?,?,?,?,'owner','answer',?,'[]',?,?)", &id, &seq_param, &text_param(&item_id), &account,
            &integer(now_ms()?), &text_param(&body), &integer(seq), &op])?;
        mutate(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.status','completed','$.ended_at',?,
            '$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND id=?", &integer(now_ms()?), &account, &text_param(&turn.id)])?;
        active_member(db, &account, &id, &turn.agent_id)?;
        enqueue(
            db,
            &account,
            &id,
            &text_param(&format!("route:{item_id}")),
            &text_param(&turn.agent_id),
            &seq_param,
            None,
        )?;
        let saved = item(db, &account, &id, "op_id", &op)?.ok_or_else(crew_failure)?;
        routed(db, &account, &id, saved).map(Answer::Thread)
    })
}

// Continue a chain stopped by its hop limit from the latest unconsumed cap notice.
pub(in super::super) fn resume(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    thread_id: &str,
) -> Result<String, Failure> {
    let (account, _) = write_body(db, request, call)?;
    let id = text_param(thread_id);
    transaction(db, true, |db| {
        same_account(db, call, &account)?;
        let node = local_node(db)?;
        let thread = local_thread(db, &account, &id, &node)?;
        let notice = rows(db, &format!("{ITEM} AND kind='notice' AND (op_id LIKE 'cap:%' OR op_id LIKE 'stopped:%') ORDER BY seq DESC LIMIT 1"),
            &[&account, &id], 11, scan_item)?.pop().ok_or(NOT_FOUND)?;
        if !notice.op_id.starts_with("cap:") {
            return Err(CONFLICT);
        }
        let transfer: Transfer =
            serde_json::from_str(notice.body.get()).map_err(|_| crew_failure())?;
        let previous = rows(db, "SELECT coalesce(json_extract(execution,'$.status'),'') FROM crew_turns WHERE account=? AND id=?",
            &[&account, &text_param(&transfer.turn_id)], 1, db_string)?.pop().ok_or(NOT_FOUND)?;
        if previous == "canceled" || previous == "interrupted" {
            return Err(CONFLICT);
        }
        let body = saved_sessions::escape_json(
            &serde_json::to_string(&transfer).map_err(|_| crew_failure())?,
        );
        let to = notice.to.clone().unwrap_or_default();
        let op = text_param(&format!("continue:{}", notice.id));
        adopt(db, &account, &id, &text_param(&node), &thread)?;
        if let Some(prior) = item(db, &account, &id, "op_id", &op)? {
            if prior.kind != "handoff"
                || prior.author_kind != "system"
                || !prior.author_id.is_empty()
                || prior.reply_to != notice.seq
                || prior.to.as_deref().unwrap_or_default() != to
                || prior.body.get() != body
            {
                return Err(CONFLICT);
            }
            return routed(db, &account, &id, prior);
        }
        if thread.archived_ms != 0 {
            return Err(CONFLICT);
        }
        for target in &to {
            active_member(db, &account, &id, target)?;
        }
        let item_id = new_id()?;
        let seq = integer(
            high_water(db, &account, &id)?
                .checked_add(1)
                .ok_or(CONFLICT)?,
        );
        mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,reply_to,op_id)
            VALUES(?,?,?,?,?,'system','handoff',?,?,?,?)", &id, &seq, &text_param(&item_id), &account, &integer(now_ms()?),
            &text_param(&body), &json_param(&to)?, &integer(notice.seq), &op])?;
        active_member(db, &account, &id, &transfer.to)?;
        enqueue(
            db,
            &account,
            &id,
            &text_param(&format!("route:{item_id}")),
            &text_param(&transfer.to),
            &seq,
            None,
        )?;
        let saved = item(db, &account, &id, "op_id", &op)?.ok_or_else(crew_failure)?;
        routed(db, &account, &id, saved)
    })
}

fn item(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    column: &str,
    value: &[u8],
) -> Result<Option<Item>, Failure> {
    Ok(rows(
        db,
        &format!("{ITEM} AND {column}=?"),
        &[account, thread, value],
        11,
        scan_item,
    )?
    .pop())
}

pub(in crate::gateway::crew_threads) fn routed(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    item: Item,
) -> Result<String, Failure> {
    let turn = rows(
        db,
        &format!("{TURN} AND id=?"),
        &[account, thread, &text_param(&format!("route:{}", item.id))],
        4,
        scan_turn,
    )?
    .pop()
    .ok_or(NOT_FOUND)?;
    render(&Posted {
        item,
        turn: turn.view(),
    })
}

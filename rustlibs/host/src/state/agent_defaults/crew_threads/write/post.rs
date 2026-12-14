use super::*;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    op_id: Option<String>,
    text: Option<String>,
    to: Option<Vec<Option<String>>>,
    reply_to: Option<i64>,
    images: Option<Vec<IgnoredAny>>,
}

#[derive(Serialize)]
struct Posted {
    item: Item,
    turn: TurnView,
}

pub(in super::super) fn post(
    db: &mut Handle,
    request: &mut Request,
    hash: Option<&[u8; 33]>,
    thread_id: &str,
) -> Result<String, Failure> {
    let (account, raw) = write_body(db, request, hash)?;
    let id = text_param(thread_id);
    transaction(db, true, |db| {
        same_account(db, hash, &account)?;
        let node = local_node(db)?;
        let thread = local_thread(db, &account, &id, &node)?;
        let input: Input = serde_json::from_slice::<Option<Input>>(&raw)
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        let text = input.text.unwrap_or_default();
        let op_id = input.op_id.unwrap_or_default();
        let to: Vec<_> = input
            .to
            .unwrap_or_default()
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect();
        let reply_to = input.reply_to.unwrap_or(0);
        // shortcut: attachments need the native Crew blob route and dispatch support.
        if text.trim().is_empty()
            || text.len() > 64 << 10
            || op_id.is_empty()
            || op_id.len() > 256
            || op_id.trim() != op_id
            || op_id.contains(':')
            || reply_to < 0
            || input.images.is_some_and(|images| !images.is_empty())
        {
            return Err(INVALID);
        }
        let body = saved_sessions::escape_json(&serde_json::json!({"text": text}).to_string());
        if body.len() > 64 << 10 {
            return Err(INVALID);
        }
        let op = text_param(&op_id);
        adopt(db, &account, &id, &text_param(&node), &thread)?;
        let previous = rows(
            db,
            &format!("{ITEM} AND op_id=?"),
            &[&account, &id, &op],
            11,
            scan_item,
        )?
        .pop();
        if let Some(item) = previous {
            if item.kind != "message"
                || item.author_kind != "owner"
                || !item.author_id.is_empty()
                || item.reply_to != reply_to
                || item.to.as_deref().unwrap_or_default() != to
                || item.body.get() != body
            {
                return Err(CONFLICT);
            }
            return posted(db, &account, &id, item);
        }
        if thread.archived_ms != 0 {
            return Err(CONFLICT);
        }
        let reply = if reply_to > 0 {
            Some(
                rows(
                    db,
                    &format!("{ITEM} AND seq=?"),
                    &[&account, &id, &integer(reply_to)],
                    11,
                    scan_item,
                )?
                .pop()
                .ok_or(NOT_FOUND)?,
            )
        } else {
            None
        };
        for target in &to {
            active_member(db, &account, &id, target)?;
        }
        let agent = match to.as_slice() {
            [agent] => agent.clone(),
            [] => match reply.filter(|item| item.author_kind == "agent") {
                Some(item) => item.author_id,
                None => rows(db, "SELECT i.author_id FROM crew_items i WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='question'
                    AND i.op_id IN (SELECT 'question:'||t.id FROM crew_turns t WHERE t.account=?1 AND t.thread_id=?2
                    AND json_extract(t.execution,'$.status')='needs_you') ORDER BY i.seq DESC LIMIT 1",
                    &[&account, &id], 1, db_string)?.pop().unwrap_or(thread.lead),
            },
            _ => return Err(INVALID),
        };
        active_member(db, &account, &id, &agent)?;
        // Follow-ups need the live dispatcher to preserve Build steering and acknowledgements.
        if integer_query(db, b"SELECT EXISTS(SELECT 1 FROM crew_turns WHERE account=?1 AND thread_id=?2
            AND json_extract(execution,'$.status')='running') OR EXISTS (
            SELECT 1 FROM crew_items i WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='build'
            AND json_extract(i.body,'$.session_id')<>''
            AND coalesce(nullif(json_extract(i.body,'$.agent_id'),''), CASE WHEN i.author_kind='agent' THEN i.author_id END)=?3
            AND json_extract(i.body,'$.state') IN ('unknown','starting','working','needs_you')
            AND NOT EXISTS (SELECT 1 FROM crew_items n WHERE n.account=i.account AND n.thread_id=i.thread_id
                AND n.kind='build' AND n.seq>i.seq AND json_extract(n.body,'$.session_id')=json_extract(i.body,'$.session_id')))",
            &[&account, &id, &text_param(&agent)]).map_err(|_| crew_failure())? == Some(1) {
            return Err(CONFLICT);
        }
        let seq = integer(
            high_water(db, &account, &id)?
                .checked_add(1)
                .ok_or(CONFLICT)?,
        );
        let item_id = new_id()?;
        mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,reply_to,op_id)
            VALUES(?,?,?,?,?,'owner','message',?,?,?,?)", &id, &seq, &text_param(&item_id), &account,
            &integer(now_ms()?), &text_param(&body), &json_param(&to)?, &integer(reply_to), &op])?;
        let turn_id = text_param(&format!("route:{item_id}"));
        mutate(db, &[br#"INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution)
            VALUES(?,?,?,?,?,?,1,'{"status":"queued","attempt":0,"session_id":"","started_at":0,"ended_at":0,"receipt":null,"usage":{"used":null,"size":null,"input":null,"output":null,"cost":null},"rev":1}')"#,
            &turn_id, &account, &id, &text_param(&agent), &seq, &turn_id])?;
        let item = rows(
            db,
            &format!("{ITEM} AND op_id=?"),
            &[&account, &id, &op],
            11,
            scan_item,
        )?
        .pop()
        .ok_or_else(crew_failure)?;
        posted(db, &account, &id, item)
    })
}

fn active_member(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    agent: &str,
) -> Result<(), Failure> {
    let found = integer_query(db, b"SELECT EXISTS(SELECT 1 FROM crew_members m JOIN crew_agents a
        ON a.account=m.account AND a.id=m.agent_id WHERE m.account=? AND m.thread_id=? AND m.agent_id=?
        AND json_extract(m.spec,'$.active')=1 AND coalesce(json_extract(a.spec,'$.retired_at'),0)=0)",
        &[account, thread, &text_param(agent)]).map_err(|_| crew_failure())?;
    if found != Some(1) {
        return Err(NOT_FOUND);
    }
    Ok(())
}

fn posted(db: &mut Handle, account: &[u8], thread: &[u8], item: Item) -> Result<String, Failure> {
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

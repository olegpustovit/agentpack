use super::*;
use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
use std::collections::HashSet;

mod answer;
mod post;
pub(super) use answer::{answer, resume, routed, Answer, Transfer};
pub(super) use post::{post, Posted};

pub(super) const CONFLICT: Failure = (409, "conflict");
pub(super) const OFFLINE: Failure = (503, "thread_offline");
const MAX_BODY: u64 = 128 << 10;

#[derive(Default)]
struct Edit {
    title: Option<String>,
    lead: Option<String>,
    project_key: Option<String>,
    harness: Option<String>,
    model: Option<String>,
    agents: Option<Vec<Option<String>>>,
    rev: i64,
}

impl<'de> Deserialize<'de> for Edit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Edit;

            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("a Crew thread edit")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Edit, A::Error> {
                let mut edit = Edit::default();
                // Match Go's case-insensitive field names and last-value behavior.
                while let Some(key) = fields.next_key::<String>()? {
                    match key.to_ascii_lowercase().as_str() {
                        "title" => edit.title = fields.next_value()?,
                        "lead" => edit.lead = fields.next_value()?,
                        "project_key" => edit.project_key = fields.next_value()?,
                        "harness" => edit.harness = fields.next_value()?,
                        "model" => edit.model = fields.next_value()?,
                        "agents" => edit.agents = fields.next_value()?,
                        "rev" => edit.rev = fields.next_value::<Option<i64>>()?.unwrap_or(edit.rev),
                        _ => {
                            fields.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(edit)
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

pub(super) fn write_body(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let caller = transaction(db, false, |db| account(db, call))?;
    let mut body = Vec::new();
    request
        .as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|_| INVALID)?;
    if body.len() as u64 > MAX_BODY {
        return Err(INVALID);
    }
    Ok((caller, body))
}

pub(super) fn same_account(db: &mut Handle, call: &Call, caller: &[u8]) -> Result<(), Failure> {
    if account(db, call)? != caller {
        return Err(NOT_FOUND);
    }
    Ok(())
}

pub(super) fn local_thread(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    node: &str,
) -> Result<Thread, Failure> {
    let thread = thread(db, account, id)?;
    if !thread.node_id.is_empty() && thread.node_id != node {
        return Err(OFFLINE);
    }
    Ok(thread)
}

pub(super) fn adopt(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    node: &[u8],
    thread: &Thread,
) -> Result<(), Failure> {
    if thread.node_id.is_empty() {
        mutate(
            db,
            &[
                b"UPDATE crew_threads SET node_id=? WHERE account=? AND id=? AND node_id=''",
                node,
                account,
                id,
            ],
        )?;
    }
    Ok(())
}

// Read and validate the body before taking the writer lock. Check the same
// caller again inside the transaction that assigns ownership and writes rows.
pub(super) fn save(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    id: Option<&str>,
) -> Result<String, Failure> {
    let creating = id.is_none() || *request.method() == Method::Put;
    let replay_id = id.filter(|_| creating);
    if replay_id.is_some_and(|id| {
        id.len() != 32 || !id.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    }) {
        return Err(INVALID);
    }
    let (account, body) = write_body(db, request, call)?;
    let edit = serde_json::from_slice::<Option<Edit>>(&body)
        .map(Option::unwrap_or_default)
        .map_err(|_| INVALID);
    transaction(db, true, |db| {
        same_account(db, call, &account)?;
        let edit = edit?;
        if let Some(id) = replay_id {
            match thread(db, &account, &text_param(id)) {
                Ok(mut existing) => {
                    existing.enrich(db, &account)?;
                    return render(&existing);
                }
                Err(NOT_FOUND) => {}
                Err(error) => return Err(error),
            }
        }
        render(&save_thread(db, &account, id, creating, edit)?)
    })
}

pub(super) fn new_agent_thread(
    db: &mut Handle,
    account: &[u8],
    title: String,
    agent: &str,
) -> Result<String, Failure> {
    let edit = Edit {
        title: Some(title),
        lead: Some(agent.into()),
        agents: Some(vec![Some(agent.into())]),
        ..Edit::default()
    };
    save_thread(db, account, None, true, edit).map(|thread| thread.id)
}

fn save_thread(
    db: &mut Handle,
    account: &[u8],
    id: Option<&str>,
    creating: bool,
    edit: Edit,
) -> Result<Thread, Failure> {
    let node = local_node(db)?;
    let mut thread = if let Some(id) = id.filter(|_| !creating) {
        local_thread(db, account, &text_param(id), &node)?
    } else {
        Thread::default()
    };
    let Edit {
        title,
        lead,
        project_key,
        harness,
        model,
        agents,
        rev,
    } = edit;
    if let Some(title) = title {
        thread.title = title;
    }
    if let Some(lead) = lead {
        thread.lead = lead;
    }
    if let Some(project_key) = project_key {
        thread.project_key = project_key;
    }
    if let Some(harness) = harness {
        if !matches!(
            harness.as_str(),
            "" | "claude" | "codex" | "cursor" | "opencode" | "grok" | "agy" | "omp"
        ) {
            return Err(INVALID);
        }
        thread.harness = harness;
    }
    if let Some(model) = model {
        thread.model = model;
    }
    if thread.title.len() > 512
        || thread.project_key.len() > 1024
        || agents.as_ref().is_some_and(|agents| agents.len() > 64)
    {
        return Err(INVALID);
    }
    if creating {
        if rev != 0 || agents.as_ref().is_none_or(Vec::is_empty) {
            return Err(INVALID);
        }
        thread.id = id.map_or_else(new_id, |id| Ok(id.to_owned()))?;
        thread.created_ms = now_ms()?;
        thread.created_at = date(thread.created_ms);
    } else if rev <= 0 {
        return Err(INVALID);
    } else if rev != thread.rev {
        return Err(CONFLICT);
    }
    let id = text_param(&thread.id);
    if !creating {
        adopt(db, account, &id, &text_param(&node), &thread)?;
    }
    thread.node_id = node;
    let current = Thread::members(db, &[account, &id])?;
    let agents = match agents {
        Some(agents) => agents.into_iter().map(Option::unwrap_or_default).collect(),
        None => current
            .iter()
            .filter(|member| member.active)
            .map(|member| member.agent_id.clone())
            .collect::<Vec<_>>(),
    };
    if thread.lead.is_empty() {
        thread.lead = agents.first().cloned().ok_or(INVALID)?;
    }
    if !agents.contains(&thread.lead) {
        return Err(INVALID);
    }
    let high = high_water(db, account, &id)?;
    if !(0..=high).contains(&thread.summary_through) {
        return Err(INVALID);
    }
    roster(db, account, &thread.id, current, &agents, high)?;
    thread.rev = revision(thread.rev)?;
    let spec = spec(&thread)?;
    if creating {
        mutate(
            db,
            &[
                b"INSERT INTO crew_threads(spec,id,account,created_at,node_id) VALUES(?,?,?,?,?)",
                &spec,
                &id,
                account,
                &integer(thread.created_ms),
                &text_param(&thread.node_id),
            ],
        )?;
    } else {
        update_spec(db, account, &id, &spec)?;
    }
    thread.enrich(db, account)?;
    Ok(thread)
}

pub(super) fn stop(
    db: &mut Handle,
    request: &mut Request,
    call: &Call,
    home: &std::path::Path,
    turns: &Dispatcher,
    id: &str,
    archive: bool,
) -> Result<(), Failure> {
    let (account, _) = write_body(db, request, call)?;
    // The worker can report its canceled outcome before acknowledging this request.
    let outcome = turns.slots.lock().map_err(|_| crew_failure())?
        .get(id).filter(|slot| text_param(&slot.account) == account)
        .map(|slot| slot.outcome.clone());
    let _guard = outcome.as_ref().map(|lock| lock.lock()).transpose().map_err(|_| crew_failure())?;
    let id = text_param(id);
    let target = transaction(db, false, |db| {
        same_account(db, call, &account)?;
        let node = local_node(db)?;
        let thread = local_thread(db, &account, &id, &node)?;
        if thread.archived_ms != 0 {
            return Ok(None);
        }
        stop_target(db, &account, &id, &text_param(&node))
    })?;
    if let Some(target) = &target {
        worker_conversation::cancel_crew_attempt(
            home,
            &target.session,
            &target.turn,
            target.attempt,
        )
        .map_err(|_| CONFLICT)?;
    }
    transaction(db, true, |db| {
        same_account(db, call, &account)?;
        let node = local_node(db)?;
        let mut thread = local_thread(db, &account, &id, &node)?;
        let node = text_param(&node);
        adopt(db, &account, &id, &node, &thread)?;
        if thread.archived_ms != 0 {
            return Ok(());
        }
        let current = stop_target(db, &account, &id, &node)?;
        if current.is_some() && current != target {
            return Err(CONFLICT);
        }
        let now = now_ms()?;
        mutate(db, &[
            b"UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,
                '$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND thread_id=?
                AND json_extract(execution,'$.status') IN ('queued','running','needs_you')",
            &integer(now), &account, &id,
        ])?;
        stop_notice(db, &account, &id)?;
        if archive {
            thread.archived_ms = now;
            thread.rev = revision(thread.rev)?;
            update_spec(db, &account, &id, &spec(&thread)?)?;
        }
        Ok(())
    })
}

#[derive(PartialEq, Eq)]
struct StopTarget {
    turn: String,
    session: String,
    attempt: i64,
}

fn stop_target(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    node: &[u8],
) -> Result<Option<StopTarget>, Failure> {
    if waiting_worker_required(db, account, id, node)? {
        return Err(CONFLICT);
    }
    let mut running = rows(db, "SELECT t.id,coalesce(json_extract(t.execution,'$.session_id'),''),
        coalesce(json_extract(t.execution,'$.attempt'),0), EXISTS (
            SELECT 1 FROM sessions s WHERE s.id=json_extract(t.execution,'$.session_id')
            AND s.node_id=?3 AND s.ended_at=0 AND s.archived_at=0 AND s.transport='acp'
            AND CASE WHEN json_valid(s.started_by) THEN json_extract(s.started_by,'$.incarnation')=?1 END
            AND CASE WHEN json_valid(s.crew_link) THEN json_extract(s.crew_link,'$.turn_chat')=1
                AND json_extract(s.crew_link,'$.thread_id')=?2
                AND json_extract(s.crew_link,'$.agent_id')=t.agent_id END)
        FROM crew_turns t WHERE t.account=?1 AND t.thread_id=?2
        AND json_extract(t.execution,'$.status')='running' LIMIT 2",
        &[account,id,node], 4, |row| Ok((StopTarget {
            turn: db_string(row)?, session: db_string(row)?, attempt: take_integer(row)?,
        }, sqlite_bool(row)?)))?;
    match (running.len(), running.pop()) {
        (0, _) => Ok(None),
        (1, Some((target, true))) if target.attempt > 0 => Ok(Some(target)),
        _ => Err(CONFLICT),
    }
}

fn waiting_worker_required(
    db: &mut Handle,
    account: &[u8],
    id: &[u8],
    node: &[u8],
) -> Result<bool, Failure> {
    let active = integer_query(db, b"SELECT EXISTS(
        SELECT 1 FROM crew_turns t WHERE t.account=?1 AND t.thread_id=?2
            AND json_extract(t.execution,'$.status')='needs_you' AND (
                EXISTS (SELECT 1 FROM sessions s WHERE s.node_id=?3 AND s.ended_at=0
                    AND CASE WHEN json_valid(s.crew_link) THEN
                        json_extract(s.crew_link,'$.turn_chat')=1 AND json_extract(s.crew_link,'$.thread_id')=?2 END)
                OR (coalesce(json_extract(t.execution,'$.session_id'),'')<>'' AND NOT EXISTS (
                    SELECT 1 FROM sessions s WHERE s.id=json_extract(t.execution,'$.session_id')
                    AND s.node_id=?3 AND s.ended_at>0
                    AND CASE WHEN json_valid(s.started_by) THEN json_extract(s.started_by,'$.incarnation')=?1 END
                    AND CASE WHEN json_valid(s.crew_link) THEN
                        json_extract(s.crew_link,'$.turn_chat')=1 AND json_extract(s.crew_link,'$.thread_id')=?2
                        AND json_extract(s.crew_link,'$.agent_id')=t.agent_id END))
            )
        )", &[account, id, node]).map_err(|_| crew_failure())?;
    Ok(active == Some(1))
}

fn stop_notice(db: &mut Handle, account: &[u8], id: &[u8]) -> Result<(), Failure> {
    let Some(notice) = rows(
        db,
        &format!(
            "{ITEM} AND kind='notice' AND (op_id LIKE 'cap:%'
        OR op_id LIKE 'stopped:%') ORDER BY seq DESC LIMIT 1"
        ),
        &[account, id],
        11,
        scan_item,
    )?
    .pop() else {
        return Ok(());
    };
    if !notice.op_id.starts_with("cap:") {
        return Ok(());
    }
    let by_op = format!("{ITEM} AND op_id=?");
    if !rows(
        db,
        &by_op,
        &[account, id, &text_param(&format!("continue:{}", notice.id))],
        11,
        scan_item,
    )?
    .is_empty()
    {
        return Ok(());
    }
    let op_id = format!("stopped:{}", notice.id);
    if op_id.len() > 256 {
        return Err(INVALID);
    }
    const BODY: &str = r#"{"text":"Stopped"}"#;
    let op_id = text_param(&op_id);
    if let Some(prior) = rows(db, &by_op, &[account, id, &op_id], 11, scan_item)?.pop() {
        if prior.kind == "notice"
            && prior.author_kind == "system"
            && prior.author_id.is_empty()
            && prior.reply_to == 0
            && prior.to.as_ref().is_none_or(Vec::is_empty)
            && prior.body.get() == BODY
        {
            return Ok(());
        }
        return Err(CONFLICT);
    }
    let seq = high_water(db, account, id)?
        .checked_add(1)
        .ok_or(CONFLICT)?;
    mutate(
        db,
        &[
            b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,op_id)
            VALUES(?,?,?,?,?,'system','notice',?,?)",
            id,
            &integer(seq),
            &text_param(&new_id()?),
            account,
            &integer(now_ms()?),
            &text_param(BODY),
            &op_id,
        ],
    )
}

fn update_spec(db: &mut Handle, account: &[u8], id: &[u8], spec: &[u8]) -> Result<(), Failure> {
    mutate(
        db,
        &[
            b"UPDATE crew_threads SET spec=? WHERE account=? AND id=?",
            spec,
            account,
            id,
        ],
    )
}

fn roster(
    db: &mut Handle,
    account: &[u8],
    thread: &str,
    current: Vec<Member>,
    agents: &[String],
    high: i64,
) -> Result<(), Failure> {
    let id = text_param(thread);
    let mut activated = HashSet::new();
    for agent in agents {
        let previous = current.iter().find(|member| &member.agent_id == agent);
        if previous.is_some_and(|member| member.active) || !activated.insert(agent) {
            continue;
        }
        let agent_id = text_param(agent);
        if integer_query(db, b"SELECT EXISTS(SELECT 1 FROM crew_members WHERE thread_id=? AND agent_id=? AND account<>?)", &[&id, &agent_id, account])
            .map_err(|_| crew_failure())? == Some(1) {
            return Err(NOT_FOUND);
        }
        #[derive(Default, Deserialize)]
        struct Agent {
            retired_at: Option<i64>,
        }
        let agent_row: Agent = rows(
            db,
            "SELECT spec FROM crew_agents WHERE account=? AND id=?",
            &[account, &agent_id],
            1,
            |row| decode(&db_string(row)?),
        )?
        .pop()
        .ok_or(NOT_FOUND)?;
        if agent_row.retired_at.unwrap_or_default() != 0 {
            return Err(CONFLICT);
        }
        let member = Member {
            thread_id: thread.into(),
            agent_id: agent.clone(),
            active: true,
            joined_seq: high.checked_add(1).ok_or(CONFLICT)?,
            rev: revision(previous.map_or(0, |member| member.rev))?,
        };
        mutate(db, &[b"INSERT INTO crew_members(spec,account,thread_id,agent_id) VALUES(?,?,?,?)\n            ON CONFLICT(thread_id,agent_id) DO UPDATE SET spec=excluded.spec", &json_param(&member)?, account, &id, &agent_id])?;
    }
    for mut member in current {
        if member.active && !agents.contains(&member.agent_id) {
            member.active = false;
            member.rev = revision(member.rev)?;
            mutate(db, &[b"UPDATE crew_members SET spec=? WHERE account=? AND thread_id=? AND agent_id=?", &json_param(&member)?, account, &id, &text_param(&member.agent_id)])?;
        }
    }
    Ok(())
}

pub(super) fn active_member(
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

// Queue a turn that starts its own chain, as Go's enqueueCrewTurn does for a new trigger.
pub(super) fn enqueue(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    turn: &[u8],
    agent: &[u8],
    seq: &[u8],
    chain: Option<(&[u8], i64)>,
) -> Result<(), Failure> {
    let (root, depth) = chain.unwrap_or((turn, 1));
    mutate(db, &[br#"INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution)
        VALUES(?,?,?,?,?,?,?,'{"status":"queued","attempt":0,"session_id":"","started_at":0,"ended_at":0,"receipt":null,"usage":{"used":null,"size":null,"input":null,"output":null,"cost":null},"rev":1}')"#,
        turn, account, thread, agent, seq, root, &integer(depth)])
}

pub(super) struct Draft<'a> {
    pub author_kind: &'a str,
    pub author_id: &'a str,
    pub kind: &'a str,
    pub body: &'a str,
    pub to: &'a [String],
    pub reply_to: i64,
    pub op: &'a str,
}

pub(super) fn append(
    db: &mut Handle,
    account: &[u8],
    thread: &[u8],
    item: Draft<'_>,
) -> Result<(Item, bool), Failure> {
    if item.op.is_empty() || item.op.len() > 256 || item.body.len() > 64 << 10 {
        return Err(INVALID);
    }
    let op = text_param(item.op);
    let find = |db: &mut Handle| -> Result<Option<Item>, Failure> {
        Ok(rows(
            db,
            &format!("{ITEM} AND op_id=?"),
            &[account, thread, &op],
            11,
            scan_item,
        )?
        .pop())
    };
    if let Some(prior) = find(db)? {
        if prior.kind != item.kind
            || prior.author_kind != item.author_kind
            || prior.author_id != item.author_id
            || prior.reply_to != item.reply_to
            || prior.to.as_deref().unwrap_or_default() != item.to
            || prior.body.get() != item.body
        {
            return Err(CONFLICT);
        }
        return Ok((prior, true));
    }
    let node = local_node(db)?;
    if local_thread(db, account, thread, &node)?.archived_ms != 0 {
        return Err(CONFLICT);
    }
    for agent in item.to {
        active_member(db, account, thread, agent)?;
    }
    let seq = high_water(db, account, thread)?
        .checked_add(1)
        .ok_or(CONFLICT)?;
    mutate(db, &[b"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,reply_to,op_id)
        VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", thread, &integer(seq), &text_param(&new_id()?), account,
        &integer(now_ms()?), &text_param(item.author_kind), &text_param(item.author_id), &text_param(item.kind),
        &text_param(item.body), &json_param(&item.to)?, &integer(item.reply_to), &op])?;
    Ok((find(db)?.ok_or_else(crew_failure)?, false))
}

pub(super) fn local_node(db: &mut Handle) -> Result<String, Failure> {
    rows(
        db,
        "SELECT node_id FROM local_node WHERE id=1",
        &[],
        1,
        db_string,
    )?
    .pop()
    .filter(|node| !node.is_empty())
    .ok_or_else(crew_failure)
}

pub(super) fn revision(rev: i64) -> Result<i64, Failure> {
    rev.checked_add(1).ok_or(CONFLICT)
}

pub(super) fn mutate(db: &mut Handle, input: &[&[u8]]) -> Result<(), Failure> {
    // The pinned DB's canonical triggers write the log and clocks in this transaction.
    execute(db, DB_EXEC, input).map_err(|_| crew_failure())
}

pub(super) fn json_param(value: &impl Serialize) -> Result<Vec<u8>, Failure> {
    let body = serde_json::to_string(value).map_err(|_| crew_failure())?;
    Ok(text_param(&saved_sessions::escape_json(&body)))
}

fn spec(thread: &Thread) -> Result<Vec<u8>, Failure> {
    #[derive(Serialize)]
    struct Spec<'a> {
        id: &'a str,
        created_at: i64,
        title: &'a str,
        lead: &'a str,
        project_key: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        harness: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        model: &'a str,
        archived_at: i64,
        summary: &'a str,
        summary_through: i64,
        rev: i64,
    }
    json_param(&Spec {
        id: &thread.id,
        created_at: thread.created_ms,
        title: &thread.title,
        lead: &thread.lead,
        project_key: &thread.project_key,
        harness: &thread.harness,
        model: &thread.model,
        archived_at: thread.archived_ms,
        summary: &thread.summary,
        summary_through: thread.summary_through,
        rev: thread.rev,
    })
}

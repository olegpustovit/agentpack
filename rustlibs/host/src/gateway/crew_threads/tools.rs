use super::*;
use crate::gateway::crew_tool_auth::{Attempt, NO_ATTEMPT};
use serde_json::json;
use std::sync::atomic::Ordering;
use worker_conversation::{crew_attempt_id, WorkerRecord};
use write::{Draft, Transfer};

// The MCP transport has already authenticated the chat bearer. The worker's separate
// proof binds the call to the specific attempt, even if a later one reuses this chat.
pub(in crate::gateway) fn mcp_tool(
    g: &mut Gateway,
    chat: &str,
    token: &str,
    proof: &str,
    name: &str,
    input: Value,
) -> Result<Value, String> {
    with_attempt(g, chat, token, proof, |db, attempt, trigger| match name {
        "ask_owner" => {
            ask_owner(db, attempt, trigger, input)?;
            Ok((json!({"asked":true}), true))
        }
        "ask_agent" | "handoff" => {
            transfer(db, attempt, trigger, name, input).map(|result| (result, false))
        }
        _ => Err(INVALID),
    })
}

pub(in crate::gateway) fn mcp_build(
    g: &mut Gateway,
    chat: &str,
    token: &str,
    proof: &str,
    input: Value,
) -> Result<builds::CrewBuildJob, String> {
    let (account, reservation) = with_attempt(g, chat, token, proof, |db, attempt, _| {
        Ok((
            (
                attempt.account.to_owned(),
                builds::request(db, attempt, input)?,
            ),
            false,
        ))
    })?;
    Ok(builds::CrewBuildJob::new(g, account, reservation))
}

fn with_attempt<T>(
    g: &mut Gateway,
    chat: &str,
    token: &str,
    proof: &str,
    call: impl FnOnce(&mut Handle, &Attempt<'_>, i64) -> Result<(T, bool), Failure>,
) -> Result<T, String> {
    let run = || {
        let worker = WorkerRecord::load(g.archive.home, chat).map_err(|_| NO_ATTEMPT)?;
        let slots = g.turns.slots.lock().map_err(|_| crew_failure())?;
        let mut cancel = None;
        let result = transaction(g.db, true, |db| {
            let mut matching = rows(db, "SELECT account,thread_id,agent_id,id,
                json_extract(execution,'$.attempt') FROM crew_turns WHERE json_extract(execution,'$.session_id')=?
                AND json_extract(execution,'$.status')='running' LIMIT 2", &[&text_param(chat)], 5,
                |row| Ok((db_string(row)?, db_string(row)?, db_string(row)?, db_string(row)?, take_integer(row)?)))?;
            if matching.len() != 1 {
                return Err(NO_ATTEMPT);
            }
            let (account, thread, agent, turn, number) = matching.pop().ok_or(NO_ATTEMPT)?;
            let slot = slots
                .get(&thread)
                .filter(|s| {
                    s.turn == turn && s.account == account && !s.cancel.load(Ordering::Acquire)
                })
                .ok_or(NO_ATTEMPT)?;
            let op = crew_attempt_id(&turn, number);
            if number <= 0 || !worker.proves_crew_delivery(g.archive.home, token, &op, proof)
                || integer_query(db, b"SELECT EXISTS(SELECT 1 FROM conversation_events WHERE session_id=? AND kind='crew_attempt_end'
                    AND json_extract(body,'$.payload.queueId')=?)", &[&text_param(chat), &text_param(&op)]).map_err(|_| crew_failure())? == Some(1)
            {
                return Err(NO_ATTEMPT);
            }
            let attempt = Attempt::new(chat, &account, &thread, &agent, &turn, number);
            let trigger = attempt.trigger(db, true)?;
            let (output, stop) = call(db, &attempt, trigger)?;
            if stop {
                cancel = Some(&slot.cancel);
            }
            Ok(output)
        })?;
        if let Some(cancel) = cancel {
            cancel.store(true, Ordering::Release);
        }
        g.turns.notify();
        Ok(result)
    };
    run().map_err(|failure: Failure| {
        let message = match failure {
            NO_ATTEMPT => "no active Crew turn for this chat: Crew tools work only while the turn that called them is running",
            NOT_FOUND => "crew record not found",
            INVALID => "invalid Crew tool input",
            builds::BUILDS_OFF => "builds are set to Never for this agent; ask the owner to change Builds in the agent's settings",
            builds::SCOPE => "that project or machine is excluded from this agent's Build scope; choose another from the Build scope or ask the owner",
            builds::NO_CHECKOUT => "no available checkout of this project on an eligible machine; use a project key from the Build scope or ask the owner to open the project on a machine",
            builds::BUILD_LIMIT => "this agent already has the maximum number of active Builds; send follow-ups to the running Build",
            _ => "crew tool failed",
        };
        replication::failure(&g.logs.hook.logs(), "mcp.crew_tool", message);
        message.to_owned()
    })
}

fn ask_owner(db: &mut Handle, b: &Attempt<'_>, trigger: i64, input: Value) -> Result<(), Failure> {
    #[derive(Deserialize)]
    struct Question {
        question: String,
        options: Option<Vec<String>>,
    }
    let Question { question, options } = serde_json::from_value(input).map_err(|_| INVALID)?;
    if question.trim().is_empty()
        || question.len() > 4096
        || options.as_ref().is_some_and(|options| {
            options.len() > 8
                || options
                    .iter()
                    .any(|option| option.trim().is_empty() || option.len() > 512)
        })
    {
        return Err(INVALID);
    }
    let body = body(&json!({"options":options,"question":question,"turn_id":b.turn}))?;
    write::append(
        db,
        &text_param(b.account),
        &text_param(b.thread),
        Draft {
            author_kind: "agent",
            author_id: b.agent,
            kind: "question",
            body: &body,
            to: &[],
            reply_to: trigger,
            op: &format!("question:{}", b.turn),
        },
    )?;
    b.needs_you(db)
}

fn transfer(
    db: &mut Handle,
    b: &Attempt<'_>,
    trigger: i64,
    name: &str,
    input: Value,
) -> Result<Value, Failure> {
    let mut request: Transfer = serde_json::from_value(input).map_err(|_| INVALID)?;
    request.mode = name.to_owned();
    request.turn_id = b.turn.to_owned();
    request.from = b.agent.to_owned();
    request.text.clear();
    if name == "ask_agent" {
        request.objective.clone_from(&request.question);
        request.done_when.clear();
    } else {
        request.question.clear();
    }
    if request.to.trim().is_empty()
        || request.to.len() > 256
        || request.objective.trim().is_empty()
        || request.objective.len() > 4096
        || request.done_when.len() > 4096
    {
        return Err(INVALID);
    }
    let (account, thread) = (text_param(b.account), text_param(b.thread));
    let (root, depth, count, repeats) = rows(db, "SELECT t.chain_root,t.chain_depth,count(c.id),
        coalesce(sum(c.agent_id=?4),0) FROM crew_turns t LEFT JOIN crew_turns c ON c.account=t.account
        AND c.thread_id=t.thread_id AND c.chain_root=t.chain_root WHERE t.account=?1 AND t.thread_id=?2 AND t.id=?3
        GROUP BY t.id", &[&account, &thread, &text_param(b.turn), &text_param(&request.to)], 4,
        |row| Ok((db_string(row)?, take_integer(row)?, take_integer(row)?, take_integer(row)?)))?.pop().ok_or(NO_ATTEMPT)?;
    let op = format!("handoff:{}", b.turn);
    let replay = integer_query(
        db,
        b"SELECT EXISTS(SELECT 1 FROM crew_items WHERE account=? AND thread_id=? AND op_id=?)",
        &[&account, &thread, &text_param(&op)],
    )
    .map_err(|_| crew_failure())?
        == Some(1);
    if !replay && repeats != 0 {
        return Err(write::CONFLICT);
    }
    let targets = [request.to.clone()];
    if depth >= 4 {
        request.text = "Stopped after 4 turns".into();
        write::append(
            db,
            &account,
            &thread,
            Draft {
                author_kind: "system",
                author_id: "",
                kind: "notice",
                body: &body(&request)?,
                to: &targets,
                reply_to: trigger,
                op: &format!("cap:{}", b.turn),
            },
        )?;
        return Ok(json!({"stopped":true}));
    }
    if !replay && (root.is_empty() || count != depth || depth < 1) {
        return Err(write::CONFLICT);
    }
    let (item, replay) = write::append(
        db,
        &account,
        &thread,
        Draft {
            author_kind: "agent",
            author_id: b.agent,
            kind: "handoff",
            body: &body(&request)?,
            to: &targets,
            reply_to: trigger,
            op: &op,
        },
    )?;
    if !replay {
        write::enqueue(
            db,
            &account,
            &thread,
            &text_param(&format!("route:{}", item.id)),
            &text_param(&request.to),
            &integer(item.seq),
            Some((&text_param(&root), depth + 1)),
        )?;
    }
    serde_json::from_str(&write::routed(db, &account, &thread, item)?).map_err(|_| crew_failure())
}

fn body(value: &impl Serialize) -> Result<String, Failure> {
    serde_json::to_string(value)
        .map(|s| saved_sessions::escape_json(&s))
        .map_err(|_| crew_failure())
}

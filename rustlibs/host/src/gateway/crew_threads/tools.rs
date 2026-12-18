use super::attempt::{Attempt, NO_ATTEMPT};
use super::*;
use crate::gateway::credentials::secrets::hex_encode;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;
use worker_conversation::{crew_attempt_id, WorkerRecord};
use write::{Draft, Transfer};

enum Effect {
    None,
    Visible,
    Progress(String),
    Skill,
    Wait,
}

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
    let home = g.archive.home;
    with_attempt(
        g,
        chat,
        token,
        proof,
        |db, attempt, trigger, slot| match name {
            "report_progress" => {
                let Text { text } = serde_json::from_value(input).map_err(|_| INVALID)?;
                if text.len() > 400 {
                    return Err(INVALID);
                }
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if text.is_empty()
                    || text.chars().count() > 100
                    || text.chars().any(char::is_control)
                {
                    return Err(INVALID);
                }
                let effect = if text == slot.progress {
                    Effect::None
                } else {
                    memory::screen_text(db, attempt.account, &[&text])?;
                    Effect::Progress(text)
                };
                Ok((json!({"ok": true}), effect))
            }
            "post_update" => {
                post_update(db, attempt, trigger, input)?;
                Ok((json!({"ok": true}), Effect::Visible))
            }
            "recall" | "remember" | "forget" | "save_skill" => {
                let result = memory::call(db, home, attempt, name, input)?;
                Ok((
                    result,
                    match name {
                        "recall" => Effect::None,
                        "save_skill" => Effect::Skill,
                        _ => Effect::Visible,
                    },
                ))
            }
            "update_charter" => {
                let (rev, changed) = update_charter(db, attempt, trigger, input)?;
                Ok((
                    json!({"rev": rev, "updated": changed}),
                    if changed {
                        Effect::Visible
                    } else {
                        Effect::None
                    },
                ))
            }
            "ask_owner" => {
                ask_owner(db, attempt, trigger, input)?;
                Ok((json!({"asked":true}), Effect::Wait))
            }
            "ask_agent" | "handoff" => {
                transfer(db, attempt, trigger, name, input).map(|result| (result, Effect::Visible))
            }
            _ => Err(INVALID),
        },
    )
}

pub(in crate::gateway) fn mcp_build(
    g: &mut Gateway,
    chat: &str,
    token: &str,
    proof: &str,
    input: Value,
) -> Result<builds::CrewBuildJob, String> {
    let (account, reservation) = with_attempt(g, chat, token, proof, |db, attempt, _, _| {
        Ok((
            (
                attempt.account.to_owned(),
                builds::request(db, attempt, input)?,
            ),
            Effect::Visible,
        ))
    })?;
    Ok(builds::CrewBuildJob::new(g, account, reservation))
}

fn with_attempt<T>(
    g: &mut Gateway,
    chat: &str,
    token: &str,
    proof: &str,
    call: impl FnOnce(&mut Handle, &Attempt<'_>, i64, &turns::Slot) -> Result<(T, Effect), Failure>,
) -> Result<T, String> {
    let run = || {
        let worker = WorkerRecord::load(g.archive.home, chat).map_err(|_| NO_ATTEMPT)?;
        let mut slots = g.turns.slots.lock().map_err(|_| crew_failure())?;
        let (result, thread, effect) = transaction(g.db, true, |db| {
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
            let (output, effect) = call(db, &attempt, trigger, slot)?;
            if matches!(effect, Effect::Visible | Effect::Skill) {
                exec(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.visible',json('true')) WHERE id=? AND account=? AND thread_id=? AND json_extract(execution,'$.visible') IS NOT 1", &text_param(&turn), &text_param(&account), &text_param(&thread)])?;
            }
            Ok((output, thread, effect))
        })?;
        if let Some(slot) = slots.get_mut(&thread) {
            match effect {
                Effect::Wait => slot.cancel.store(true, Ordering::Release),
                Effect::Progress(text) => slot.progress = text,
                Effect::Skill => slot.skill_saved = true,
                _ => {}
            }
        }
        g.turns.notify();
        Ok(result)
    };
    run().map_err(|failure: Failure| {
        let message = match failure {
            NO_ATTEMPT => "no active Crew turn for this chat: Crew tools work only while the turn that called them is running",
            NOT_FOUND => "crew record not found",
            INVALID => "invalid Crew tool input",
            CHARTER_OWNER => "charter edits require a turn triggered by the owner",
            (400, "memory_contains_credential") => "memory_contains_credential",
            (500, "memory_unavailable") => "memory_unavailable",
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

#[derive(Deserialize)]
struct Text {
    text: String,
}

fn post_update(
    db: &mut Handle,
    b: &Attempt<'_>,
    trigger: i64,
    input: Value,
) -> Result<(), Failure> {
    let Text { text } = serde_json::from_value(input).map_err(|_| INVALID)?;
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 600 {
        return Err(INVALID);
    }
    memory::screen_text(db, b.account, &[text])?;
    let prefix = format!("update:{}:", b.turn);
    let op = format!("{prefix}{}", hex_encode(&Sha256::digest(text)[..6]));
    let (account, thread) = (text_param(b.account), text_param(b.thread));
    let permitted = integer_query(db, b"SELECT count(*)<20 OR coalesce(max(op_id=?3),0) FROM crew_items WHERE account=?1 AND thread_id=?2 AND op_id GLOB ?4",
        &[&account, &thread, &text_param(&op), &text_param(&format!("{prefix}*"))]).map_err(|_| crew_failure())?;
    if permitted != Some(1) {
        return Err(INVALID);
    }
    write::append(
        db,
        &account,
        &thread,
        Draft {
            author_kind: "agent",
            author_id: b.agent,
            kind: "message",
            body: &body(&json!({"text":text,"turn_id":b.turn}))?,
            to: &[],
            reply_to: trigger,
            op: &op,
        },
    )?;
    Ok(())
}

const CHARTER_OWNER: Failure = (403, "charter_owner_trigger");

fn update_charter(
    db: &mut Handle,
    b: &Attempt<'_>,
    trigger: i64,
    input: Value,
) -> Result<(i64, bool), Failure> {
    #[derive(Deserialize)]
    struct Patch {
        name: Option<String>,
        job: Option<String>,
        instructions: Option<String>,
        hands_off: Option<String>,
        done_when: Option<String>,
        handles: Option<Vec<String>>,
    }
    let patch: Patch = serde_json::from_value(input).map_err(|_| INVALID)?;
    let (account, thread) = (text_param(b.account), text_param(b.thread));
    if integer_query(db, b"SELECT EXISTS(SELECT 1 FROM crew_items WHERE account=? AND thread_id=? AND seq=? AND author_kind='owner')", &[&account, &thread, &integer(trigger)]).map_err(|_| crew_failure())? != Some(1) {
        return Err(CHARTER_OWNER);
    }
    let mut agent = agents::agent(db, &account, b.agent)?;
    let mut previous = serde_json::Map::new();
    let mut updated = Vec::new();
    for (name, field, next) in [
        ("name", &mut agent.name, patch.name),
        ("job", &mut agent.job, patch.job),
        ("instructions", &mut agent.instructions, patch.instructions),
        ("hands_off", &mut agent.hands_off, patch.hands_off),
        ("done_when", &mut agent.done_when, patch.done_when),
    ] {
        if let Some(next) = next.filter(|next| next != field) {
            previous.insert(name.into(), Value::String(std::mem::replace(field, next)));
            updated.push(name.replace('_', " "));
        }
    }
    if let Some(handles) = patch
        .handles
        .filter(|handles| handles != agent.handles.as_deref().unwrap_or_default())
    {
        let old = agent.handles.replace(handles).unwrap_or_default();
        previous.insert("handles".into(), json!(old));
        updated.push("handles".into());
    }
    if updated.is_empty() {
        return Ok((agent.rev, false));
    }
    agents::validate(&agent)?;
    agents::update(db, &account, &mut agent)?;
    write::append(
        db,
        &account,
        &thread,
        Draft {
            author_kind: "agent",
            author_id: b.agent,
            kind: "notice",
            reply_to: trigger,
            to: &[],
            op: &format!("charter:{}", new_id()?),
            body: &body(
                &json!({"text":format!("{} updated its {}", prompt::bounded(&agent.name, 128), updated.join(", ")),"agent_id":b.agent,"previous":previous}),
            )?,
        },
    )?;
    Ok((agent.rev, true))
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

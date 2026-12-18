use super::*;
use crate::state::{obs::runtime::Runtime, scan_bound_rows};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TASK: &str = "gateway.crew_relay";
const LOOKBACK: i64 = 2000;
const TELL_RETRY: Duration = Duration::from_secs(30);

pub(in crate::gateway) fn spawn(
    home: std::path::PathBuf,
    stop: Arc<AtomicBool>,
    logs: Arc<Runtime>,
    turns: Dispatcher,
) -> wakes::Signal {
    let run_logs = logs.clone();
    let (wake, signals) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new()
        .name(TASK.into())
        .spawn(move || {
            let mut seen = HashMap::new();
            let mut db = None;
            let mut next_retry = Instant::now();
            while !stop.load(Ordering::Acquire) {
                if db.is_none() {
                    db = sessions::connection().ok();
                }
                if let Some(db) = db.as_mut() {
                    if relay(db, &mut seen).is_err() {
                        replication::failure(&run_logs, TASK, "relay Crew replies");
                    }
                    if Instant::now() >= next_retry {
                        next_retry = Instant::now() + TELL_RETRY;
                        if tell::retry(db, &home, &turns, &run_logs).is_err() {
                            replication::failure(&run_logs, TASK, "retry Crew posts");
                        }
                    }
                } else {
                    replication::failure(&run_logs, TASK, "open Crew relay state");
                }
                for _ in 0..12 {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if signals.recv_timeout(Duration::from_millis(250)).is_ok() {
                        next_retry = Instant::now();
                        break;
                    }
                }
            }
        })
        .is_err()
    {
        replication::failure(&logs, TASK, "start Crew reply relay");
        return wakes::Signal::default();
    }
    wakes::Signal(Some(wake))
}

fn relay(db: &mut Handle, seen: &mut HashMap<String, i64>) -> Result<(), Failure> {
    let chats = rows(db, "SELECT s.id,h.account,h.id,json_extract(s.crew_link,'$.agent_id'),s.last_seq
        FROM sessions s JOIN crew_threads h ON h.id=CASE WHEN json_valid(s.crew_link) THEN json_extract(s.crew_link,'$.thread_id') END
        AND h.account=CASE WHEN json_valid(s.started_by) THEN json_extract(s.started_by,'$.incarnation') END AND h.node_id=s.node_id
        JOIN users u ON u.incarnation=h.account AND u.role='owner' AND u.disabled=0
        WHERE s.node_id=(SELECT node_id FROM local_node WHERE id=1) AND s.archived_at=0
        AND CASE WHEN json_valid(s.crew_link) THEN json_type(s.crew_link,'$.turn_chat')='true' END
        AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0",
        &[], 5, |r| Ok((db_string(r)?, db_string(r)?,db_string(r)?,db_string(r)?,take_integer(r)?)))?;
    for (chat, account, thread, agent, last) in chats {
        let from = seen
            .entry(chat.clone())
            .or_insert_with(|| (last - LOOKBACK).max(0));
        if last > *from {
            *from = relay_chat(db, (&chat, &account, &thread, &agent), *from, last)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct ReplyText {
    seq: i64,
    queue: String,
    crew: bool,
    between: bool,
    text: String,
}

fn relay_chat(
    db: &mut Handle,
    (chat, account, thread, agent): (&str, &str, &str, &str),
    from: i64,
    last: i64,
) -> Result<i64, Failure> {
    const PAGE: i64 = 512;
    let mut resume = from;
    let mut cursor = from;
    let mut active: Option<ReplyText> = None;
    while cursor < last {
        let mut replies = Vec::new();
        let mut count = 0;
        scan_bound_rows(
            db,
            DB_PREPARE,
            b"SELECT seq,kind,CASE WHEN length(CAST(body AS BLOB))<=4194304 THEN body ELSE '{}' END
            FROM conversation_events WHERE session_id=? AND seq>? AND seq<=? ORDER BY seq LIMIT ?",
            &[
                &text_param(chat),
                &integer(cursor),
                &integer(last),
                &integer(PAGE),
            ],
            3,
            4_194_432,
            |r| {
                cursor = take_integer(r)?;
                count += 1;
                let kind = db_string(r)?;
                let body: Value =
                    serde_json::from_str(&db_string(r)?).map_err(|_| "invalid Crew chat event")?;
                let payload = &body["payload"];
                let queue = payload["queueId"].as_str().unwrap_or_default();
                let subagent = payload["_subagent"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty());
                let crew = queue.starts_with("crew-");
                let replace = crew || active.as_ref().is_none_or(|reply| !reply.crew);
                match kind.as_str() {
                    "prompt" if replace => {
                        active = Some(ReplyText {
                            seq: cursor,
                            queue: queue.to_owned(),
                            crew,
                            ..ReplyText::default()
                        })
                    }
                    "agent_exit" => active = None,
                    "dequeued_prompt" if active.as_ref().is_some_and(|r| r.queue == queue) => {
                        active = None
                    }
                    "turn_end" if !subagent => {
                        if let Some(reply) = active
                            .take()
                            .filter(|r| !r.crew && !r.text.trim().is_empty())
                        {
                            if matches!(
                                payload["stopReason"].as_str(),
                                Some("end_turn" | "completed")
                            ) {
                                replies.push(reply);
                            }
                        }
                    }
                    "agent_message_chunk" if !subagent => {
                        if let Some(reply) = active.as_mut().filter(|reply| !reply.crew) {
                            if reply.between {
                                reply.text.clear();
                            }
                            reply.between = false;
                            if let Some(s) = payload["text"]["text"].as_str() {
                                reply
                                    .text
                                    .push_str(prompt::bounded(s, (64 << 10) - reply.text.len()));
                            }
                        }
                    }
                    "agent_thought_chunk" | "tool_call" | "tool_call_update"
                        if !subagent
                            && !payload["toolCallId"]
                                .as_str()
                                .is_some_and(|id| id.starts_with("script-cell-")) =>
                    {
                        if let Some(reply) = active.as_mut() {
                            reply.between = true;
                        }
                    }
                    _ => {}
                }
                if active.is_none() {
                    resume = cursor;
                }
                Ok(true)
            },
        )
        .map_err(|_| crew_failure())?;
        for reply in replies {
            post(db, (chat, account, thread, agent), reply)?;
        }
        if count < PAGE {
            break;
        }
    }
    Ok(resume)
}

fn post(
    db: &mut Handle,
    (chat, account, id, agent): (&str, &str, &str, &str),
    reply: ReplyText,
) -> Result<(), Failure> {
    let (account, id) = (text_param(account), text_param(id));
    let text = prompt::bounded(reply.text.trim(), 32 << 10);
    let mut body = saved_sessions::escape_json(&serde_json::json!({"text":text}).to_string());
    if body.len() > 64 << 10 {
        body = saved_sessions::escape_json(
            &serde_json::json!({"text":prompt::bounded(text,10 << 10)}).to_string(),
        );
    }
    match transaction(db, true, |db| {
        let node = write::local_node(db)?;
        if write::local_thread(db, &account, &id, &node)?.archived_ms != 0 {
            return Ok(());
        }
        write::active_member(db, &account, &id, agent)?;
        write::append(
            db,
            &account,
            &id,
            write::Draft {
                author_kind: "agent",
                author_id: agent,
                kind: "message",
                body: &body,
                to: &[],
                reply_to: 0,
                op: &format!("wake:{chat}:{}", reply.seq),
            },
        )?;
        Ok(())
    }) {
        Err(NOT_FOUND | write::CONFLICT | write::OFFLINE) => Ok(()),
        result => result,
    }
}

use super::*;
use crate::state::scan_bound_rows;
use crew_threads::{high_water, new_id, rows, Usage};

mod memory;

const MAX_REPLY_BYTES: usize = 64 << 10;
const MAX_EVENT_BYTES: usize = 4 << 20;
// shortcut: cap the transcript while holding the writer lock, until finish can verify a prepared snapshot.
const MAX_TRANSCRIPT_BYTES: usize = 8 << 20;

pub(super) struct Outcome {
    pub(super) status: &'static str,
    usage: Usage,
    text: Vec<u8>,
    notice: bool,
}

impl Default for Outcome {
    fn default() -> Self {
        Self {
            status: "failed",
            usage: Usage::default(),
            text: Vec::new(),
            notice: false,
        }
    }
}

impl Outcome {
    fn failed_notice() -> Self {
        Self {
            notice: true,
            ..Self::default()
        }
    }
}

pub(super) fn read(
    db: &mut Handle,
    session: &str,
    operation: &str,
) -> Result<Option<Outcome>, Failure> {
    let id = text_param(session);
    let mut end = None;
    let marker = bound_rows(
        db,
        DB_PREPARE,
        br#"
        SELECT seq,json_extract(body,'$.payload.after'),json_extract(body,'$.payload.failed')
        FROM conversation_events WHERE session_id=? AND kind='crew_attempt_end'
            AND json_extract(body,'$.payload.queueId')=? LIMIT 2
        "#,
        &[&id, &text_param(operation)],
        3,
        |row| {
            let (seq, after, failed) = (take_integer(row)?, take_integer(row)?, sqlite_bool(row)?);
            if end.is_some() || after < 0 || seq <= after {
                return Err("invalid Crew terminal marker".into());
            }
            end = Some((seq, after, failed));
            Ok(())
        },
    );
    let end = marker.ok().and(end);
    let marked = end.is_some();
    let (end, start, failed) = match end {
        Some(marker) => marker,
        None => match unmarked(db, &id, operation)? {
            Boundary::Pending => return Ok(None),
            Boundary::Missing => return Ok(Some(Outcome::failed_notice())),
            Boundary::Ended { prompt, end } => (end, prompt - 1, false),
        },
    };
    let mut result = Outcome::default();
    let (mut started, mut ended, mut between, mut bytes) = (false, false, false, 0usize);
    let transcript = scan_bound_rows(db, DB_PREPARE, br#"
        SELECT kind,length(CAST(body AS BLOB)), CASE WHEN length(CAST(body AS BLOB))<=?1 THEN body ELSE '' END
        FROM conversation_events WHERE session_id=?2 AND seq>?3 AND seq<=?4 AND kind IN
        ('prompt','dequeued_prompt','turn_end','agent_exit','usage_update','agent_message_chunk',
         'agent_thought_chunk','tool_call','tool_call_update') ORDER BY seq
        "#, &[&integer(MAX_EVENT_BYTES as i64), &id, &integer(start), &integer(end)], 3,
        MAX_EVENT_BYTES + 128, |row| {
        let kind = db_string(row)?;
        let size = usize::try_from(take_integer(row)?).map_err(|_| "invalid Crew event size")?;
        bytes = bytes.saturating_add(size);
        if size > MAX_EVENT_BYTES || bytes > MAX_TRANSCRIPT_BYTES {
            return Err("Crew transcript exceeds finish budget".into());
        }
        let body: Value = serde_json::from_str(&db_string(row)?).map_err(|_| "invalid Crew event")?;
        let payload = &body["payload"];
        if payload["_subagent"].as_str().is_some_and(|subagent| !subagent.is_empty()) {
            return Ok(true);
        }
        let matching = payload["queueId"].as_str() == Some(operation);
        match kind.as_str() {
            "prompt" if matching && !started && !ended => started = true,
            "prompt" if matching || started && payload["steered"].as_bool() != Some(true) => {
                return Err("ambiguous Crew transcript boundary".into());
            }
            "dequeued_prompt" if matching => {
                ended = true;
                result.status = "failed";
            }
            "agent_exit" if !ended => ended = true,
            "turn_end" if started && ended && result.status == "completed" => {
                return Err("ambiguous Crew transcript end".into());
            }
            _ if !started || ended => {}
            "agent_message_chunk" => {
                if between {
                    result.text.clear();
                }
                between = false;
                if let Some(text) = payload["text"]["text"].as_str() {
                    result.text.extend(&text.as_bytes()[..text.len().min(MAX_REPLY_BYTES - result.text.len())]);
                }
            }
            "agent_thought_chunk" => between = true,
            "tool_call" | "tool_call_update" => {
                if !payload["toolCallId"].as_str().is_some_and(|id| id.starts_with("script-cell-")) {
                    between = true;
                }
            }
            "usage_update" => usage_update(&mut result.usage, payload),
            "turn_end" => {
                ended = true;
                let stop = payload["stopReason"].as_str();
                if !failed && matches!(stop, Some("end_turn" | "completed")) {
                    result.status = "completed";
                }
                if stop != Some("error") {
                    turn_usage(&mut result.usage, payload);
                }
            }
            _ => {}
        }
        Ok(true)
    });
    if transcript.is_err() || !ended && !failed {
        return Ok(Some(Outcome::failed_notice()));
    }
    result.notice = result.status == "failed" && !marked;
    Ok(Some(result))
}

enum Boundary {
    Pending,
    Missing,
    Ended { prompt: i64, end: i64 },
}

// Go workers persist ordinary ACP events and have no Crew-specific terminal marker.
fn unmarked(db: &mut Handle, session: &[u8], operation: &str) -> Result<Boundary, Failure> {
    let state = integer_query(
        db,
        b"SELECT CASE WHEN ended_at<>0 THEN 2
        WHEN conversation_state='idle' THEN 1 ELSE 0 END FROM sessions WHERE id=?",
        &[session],
    )
    .map_err(|_| UNAVAILABLE)?;
    if state == Some(0) {
        return Ok(Boundary::Pending);
    }
    let latest = rows(
        db,
        "SELECT seq,kind FROM conversation_events WHERE session_id=? AND kind IN
        ('queued_prompt','prompt','dequeued_prompt') AND json_extract(body,'$.payload.queueId')=?
        ORDER BY seq DESC LIMIT 1",
        &[session, &text_param(operation)],
        2,
        |r| Ok((take_integer(r)?, db_string(r)?)),
    )?
    .pop();
    match latest {
        Some((prompt, kind)) if kind == "prompt" => {
            let end = rows(db, "SELECT seq,kind FROM conversation_events WHERE session_id=? AND seq>?
                AND kind IN ('turn_end','agent_exit','prompt') AND coalesce(json_extract(body,'$.payload._subagent'),'')=''
                AND (kind<>'prompt' OR json_extract(body,'$.payload.steered') IS NOT 1)
                ORDER BY seq LIMIT 1", &[session, &integer(prompt)], 2,
                |r| Ok((take_integer(r)?, db_string(r)?)))?.pop();
            match end {
                Some((end, kind)) if kind == "turn_end" || kind == "agent_exit" => {
                    Ok(Boundary::Ended { prompt, end })
                }
                _ => Ok(Boundary::Missing),
            }
        }
        Some((_, kind)) if kind == "queued_prompt" && state == Some(1) => Ok(Boundary::Pending),
        _ => Ok(Boundary::Missing),
    }
}

fn usage_update(usage: &mut Usage, payload: &Value) {
    if let (Some(used), Some(size)) = (payload["used"].as_i64(), payload["size"].as_i64()) {
        if used >= 0 && size > 0 {
            usage.used = Some(used);
            usage.size = Some(size);
        }
    }
    if payload["cost"]["currency"].as_str() == Some("USD") {
        if let Some(amount) = payload["cost"]["amount"].as_f64() {
            let micros = (amount * 1e6).round();
            if (0.0..i64::MAX as f64).contains(&micros) {
                usage.cost = Some(micros / 1e6);
            }
        }
    }
}

fn turn_usage(usage: &mut Usage, payload: &Value) {
    let grok = payload["usage"].is_null();
    let counts = if grok {
        &payload["_meta"]["usage"]
    } else {
        &payload["usage"]
    };
    let count = |key| counts[key].as_i64().unwrap_or(0);
    let mut input = count("inputTokens");
    if grok {
        input = input.saturating_sub(count("cachedReadTokens")).max(0);
    }
    usage.input = (input >= 0).then_some(input);
    usage.output = count("outputTokens")
        .checked_add(count("thoughtTokens"))
        .filter(|out| *out >= 0);
}

pub(super) fn commit(
    db: &mut Handle,
    attempt: &Attempt<'_>,
    trigger: i64,
    result: Outcome,
) -> Result<(), Failure> {
    let account = text_param(attempt.account);
    let thread = text_param(attempt.thread);
    let turn = text_param(attempt.turn);
    let at = integer(now_ms()?);
    let text = String::from_utf8_lossy(&result.text);
    let reply = result.status == "completed" && !text.trim().is_empty();
    if reply {
        let sender = rows(db, "SELECT coalesce(json_extract(body,'$.from'),'') FROM crew_items WHERE account=? AND thread_id=? AND seq=? AND kind='handoff' AND json_extract(body,'$.mode')='ask_agent'", &[&account, &thread, &integer(trigger)], 1, db_string)?.pop().filter(|sender| !sender.is_empty());
        let targets = match &sender {
            Some(sender) => serde_json::json!([sender]).to_string(),
            None => "[]".to_owned(),
        };
        let text = if sender.is_some() {
            &text[..text.floor_char_boundary(4 << 10)]
        } else {
            &text
        };
        let encode = |text: &str| {
            saved_sessions::escape_json(
                &serde_json::json!({"text": text, "turn_id": attempt.turn}).to_string(),
            )
        };
        let mut body = encode(text);
        if body.len() > MAX_REPLY_BYTES {
            body = encode(&text[..text.floor_char_boundary(10 << 10)]);
        }
        let seq = high_water(db, &account, &thread)?
            .checked_add(1)
            .ok_or(UNAVAILABLE)?;
        let reply_id = new_id()?;
        exec(db, &[br#"INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,targets,reply_to,op_id)
            VALUES(?,?,?,?,?,'agent',?,'message',?,?,?,?)"#, &thread, &integer(seq), &text_param(&reply_id),
            &account, &at, &text_param(attempt.agent), &text_param(&body), &text_param(&targets), &integer(trigger),
            &text_param(&format!("final:{}", attempt.turn))])?;
        memory::record(db, attempt, seq, &reply_id, &at)?;
    }
    let notice = result.notice && result.status == "failed";
    if notice {
        crew_threads::turn_failed_notice(db, attempt, trigger)?;
    }
    let visible = reply || notice || attempt.visible(db)?;
    let usage = serde_json::to_string(&result.usage).map_err(|_| UNAVAILABLE)?;
    exec(db, &[br#"
        UPDATE crew_turns SET execution=json_set(
            CASE WHEN ?4=1 THEN json_set(execution,'$.visible',json('true')) ELSE execution END,
            '$.status',?1,'$.ended_at',?2,'$.usage',json(?3),'$.rev',json_extract(execution,'$.rev')+1)
        WHERE id=?5 AND account=?6 AND thread_id=?7 AND agent_id=?8
            AND json_extract(execution,'$.session_id')=?9
            AND json_extract(execution,'$.status')='running' AND json_extract(execution,'$.attempt')=?10
            AND json_type(execution,'$.rev')='integer' AND json_extract(execution,'$.rev') BETWEEN 1 AND 9223372036854775806
        "#, &text_param(result.status), &at, &text_param(&usage),
        &integer(i64::from(visible)), &turn, &account, &thread, &text_param(attempt.agent), &text_param(attempt.session), &integer(attempt.attempt)])?;
    if integer_query(db, b"SELECT changes()", &[]).map_err(|_| UNAVAILABLE)? != Some(1) {
        return Err(NO_ATTEMPT);
    }
    if let Some(run) = wake::Run::from_turn(attempt.turn)? {
        run.finish(db, attempt, result.status, visible)?;
    }
    Ok(())
}

use super::*;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;
use worker_conversation::{DispatchSlot, WorkerRecord};

// A steer can wait for a worker or peer. Keep the receiver free for that worker's tool calls.
pub(in crate::gateway) fn post(g: &mut Gateway, mut request: Request, call: &Call) {
    let prepare = (|| {
        let id = call.param("id")?;
        let (account, raw) = write::write_body(g.db, &mut request, call)?;
        let slot = DispatchSlot::take(&g.turns.posts, 8).ok_or((503, "too many Crew posts"))?;
        Ok::<_, Failure>((id, account, raw, slot))
    })();
    let (id, account, raw, slot) = match prepare {
        Ok(args) => args,
        Err(err) => return call.finish(request, respond(Err(err))),
    };
    let home = g.archive.home.to_owned();
    let turns = g.turns.clone();
    let logs = g.logs.hook.logs();
    let run_logs = logs.clone();
    if std::thread::Builder::new()
        .name("crew.post".into())
        .spawn(move || {
            let _slot = slot;
            let result = (|| {
                let mut db = sessions::connection().map_err(|_| crew_failure())?;
                // Go serializes posts and turn dispatch so the receipt sees the delivery outcome.
                let posted = post_local(&mut db, &home, &turns, &account, &id, &raw)?;
                render(&posted).map(Some)
            })();
            turns.notify();
            if matches!(result, Err((500..=599, _))) {
                replication::failure(&run_logs, "crew.post", "Crew post failed");
            }
            http::respond(
                request,
                respond(result).unwrap_or_else(|(status, msg)| error(status, msg)),
            );
        })
        .is_err()
    {
        replication::failure(&logs, "crew.post", "start Crew post");
    }
}

pub(super) fn post_local(
    db: &mut Handle,
    home: &Path,
    turns: &Dispatcher,
    account: &[u8],
    id: &str,
    body: &[u8],
) -> Result<write::Posted, Failure> {
    let _post = turns.posting.lock().map_err(|_| crew_failure())?;
    let mut posted = write::post(db, account, body, home, id)?;
    follow_up(db, home, turns, account, id, &mut posted)?;
    turns.notify();
    Ok(posted)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Target {
    session_id: String,
    title: String,
    machine: String,
}

#[derive(Serialize)]
struct Steer<'a> {
    session_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    title: &'a str,
    status: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    error: &'static str,
}

fn follow_up(
    db: &mut Handle,
    home: &Path,
    turns: &Dispatcher,
    account: &[u8],
    id: &str,
    posted: &mut write::Posted,
) -> Result<(), Failure> {
    let item = &posted.item;
    let turn = &mut posted.turn;
    let item_text = prompt::item_text(item);
    let text = item_text.trim();
    if turn.status != "queued" || text.is_empty() {
        return Ok(());
    }
    let id_param = text_param(id);
    let turn_id = text_param(&turn.id);
    if integer_query(db, b"SELECT coalesce(json_type(execution,'$.steer')='object',0) FROM crew_turns WHERE account=? AND id=?",
        &[account, &turn_id]).map_err(|_| crew_failure())? == Some(1) {
        return Ok(());
    }
    let active = turns
        .slots
        .lock()
        .map_err(|_| crew_failure())?
        .get(id)
        .filter(|slot| !slot.cancel.load(Ordering::Acquire) && text_param(&slot.account) == account)
        .map(|slot| slot.turn.clone());
    let build: Option<Target> = rows(db, "SELECT i.body FROM crew_items i WHERE i.account=?1 AND i.thread_id=?2 AND i.kind='build'
        AND json_type(i.body,'$.session_id')='text' AND json_extract(i.body,'$.session_id')<>''
        AND coalesce(nullif(json_extract(i.body,'$.agent_id'),''), CASE WHEN i.author_kind='agent' THEN i.author_id END)=?3
        AND json_extract(i.body,'$.state') IN ('unknown','starting','working','needs_you')
        AND NOT EXISTS (SELECT 1 FROM crew_items n WHERE n.account=i.account AND n.thread_id=i.thread_id
            AND n.kind='build' AND n.seq>i.seq AND json_extract(n.body,'$.session_id')=json_extract(i.body,'$.session_id'))
        ORDER BY i.seq DESC LIMIT 1", &[account, &id_param, &text_param(&turn.agent_id)], 1,
        |row| decode(&db_string(row)?))?.pop();
    let op = format!("crew-followup-{}", item.id);
    let mut notice = "Follow-up received.".to_owned();
    let mut steer = None;
    let mut canceled = false;
    if let Some(target) = build.as_ref() {
        let name = agents::agent(db, account, &turn.agent_id)
            .ok()
            .map(|a| a.name)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "your Crew agent".into());
        let text = format!("[Owner follow-up, relayed by {name}]\nThe owner sent this while you work on this Build. Apply it now if it changes your plan; if it is not about this Build, note it and continue.\n\n{text}");
        let delivery = deliver(db, home, account, target, &op, &text);
        let title = if target.title.is_empty() {
            "the Build".into()
        } else {
            format!("Build “{}”", target.title)
        };
        notice = match delivery.status {
            "steered" => format!("Passed to {title} now."),
            "queued" => format!("Queued for {title}. It reads this when its current step ends."),
            _ => format!("Couldn’t reach {title}: {}", delivery.error),
        };
        steer = Some(write::json_param(&delivery)?);
    } else if let Some(active) = &active {
        let session = rows(db, "SELECT json_extract(execution,'$.session_id') FROM crew_turns WHERE account=? AND thread_id=?
            AND id=? AND agent_id=? AND json_extract(execution,'$.status')='running'",
            &[account, &id_param, &text_param(active), &text_param(&turn.agent_id)], 1, db_string)?.pop().unwrap_or_default();
        if !session.is_empty() {
            let target = Target {
                session_id: session,
                ..Target::default()
            };
            let text = format!("[Owner follow-up, posted while you work]\nThe owner sent this during your current turn. First call tools.post_update with one to three sentences in your voice: what you understood and what you will do with it, naming the correction if it changes course. Then fold it into the work now. Your final reply covers it too, so no separate answer is needed. If this exact message reaches you again later, ignore it.\n\n{text}");
            canceled = deliver(db, home, account, &target, &op, &text).status == "steered";
        }
    }
    transaction(db, true, |db| {
        if let Some(steer) = &steer {
            write::mutate(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.steer',json(?),'$.rev',json_extract(execution,'$.rev')+1)
                WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued' AND json_extract(execution,'$.steer') IS NULL",
                steer, account, &turn_id])?;
        }
        if canceled {
            write::mutate(db, &[b"UPDATE crew_turns SET execution=json_set(execution,'$.status','canceled','$.ended_at',?,
                '$.rev',json_extract(execution,'$.rev')+1) WHERE account=? AND id=? AND json_extract(execution,'$.status')='queued'",
                &integer(now_ms()?), account, &turn_id])?;
            turn.status = "canceled".into();
        } else if active.is_some() && thread(db, account, &id_param)?.archived_ms == 0 {
            let op = format!("queued-follow-up:{}", item.id);
            let body =
                saved_sessions::escape_json(&serde_json::json!({"text": notice}).to_string());
            write::append(
                db,
                account,
                &id_param,
                write::Draft {
                    author_kind: "system",
                    author_id: "",
                    kind: "notice",
                    body: &body,
                    to: &[],
                    reply_to: item.seq,
                    op: &op,
                },
            )?;
        }
        Ok(())
    })
}

fn deliver<'a>(
    db: &mut Handle,
    home: &Path,
    account: &[u8],
    target: &'a Target,
    op: &str,
    text: &str,
) -> Steer<'a> {
    let mut result = Steer {
        session_id: &target.session_id,
        title: &target.title,
        status: "failed",
        error: "conversation unavailable",
    };
    let response = (|| {
        let (email, incarnation) = rows(db, "SELECT email,incarnation FROM users WHERE incarnation=? AND disabled=0 AND role='owner'",
            &[account], 2, |row| Ok((db_string(row)?, db_string(row)?))).ok()?.pop()?;
        let local = write::local_node(db).ok()?;
        let body = serde_json::json!({"text": text, "steer": true}).to_string();
        let session = saved_sessions::lookup(db, &target.session_id, true, "").ok()??;
        if session.archived_at.is_some()
            || !session.writable_by_account(&email, &incarnation, session.node_id == local)
        {
            return None;
        }
        if session.node_id == local {
            if !target.machine.is_empty() && target.machine != local {
                return None;
            }
            return WorkerRecord::load(home, &target.session_id)
                .ok()?
                .steer_prompt(op, body.as_bytes())
                .ok();
        }
        if session.node_id != target.machine {
            return None;
        }
        let address = mesh::resolve(db)(&target.machine)?;
        let path = percent_encoding::utf8_percent_encode(
            &target.session_id,
            percent_encoding::NON_ALPHANUMERIC,
        );
        let mut reply = lifecycle::local_client(Duration::from_secs(20))
            .post(format!(
                "http://{address}/api/sessions/{path}/conversation/prompt"
            ))
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", op)
            .header("X-Agentpack-User", email)
            .header("X-Agentpack-Incarnation", incarnation)
            .send(body.as_bytes())
            .ok()?;
        if reply.status().as_u16() != 200 {
            return None;
        }
        reply
            .body_mut()
            .with_config()
            .limit(4096)
            .read_to_vec()
            .ok()
    })();
    if let Some(reply) = response
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
        .filter(|reply| reply["accepted"] == true)
    {
        result.error = "";
        result.status = if reply["delivered"] == true
            || reply["queued"].as_str().unwrap_or_default().is_empty()
        {
            "steered"
        } else {
            "queued"
        };
    }
    result
}

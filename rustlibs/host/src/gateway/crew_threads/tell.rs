use super::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(in crate::gateway) fn prompt_mentions(
    db: &mut Handle,
    account: &str,
    text: &str,
) -> Result<Vec<Value>, Failure> {
    let mut agents = rows(
        db,
        "SELECT id,coalesce(json_extract(spec,'$.name'),'') FROM crew_agents WHERE account=?
         AND coalesce(json_extract(spec,'$.retired_at'),0)=0 ORDER BY created_at,id",
        &[&text_param(account)],
        2,
        |r| Ok((db_string(r)?, db_string(r)?)),
    )?;
    agents.retain(|(_, name)| !name.is_empty());
    agents.sort_by_key(|(_, name)| std::cmp::Reverse(name.len()));
    let mut seen = std::collections::BTreeSet::new();
    let mut mentions = Vec::new();
    for (at, _) in text.match_indices('@') {
        if at != 0 && !text[..at].ends_with(char::is_whitespace) {
            continue;
        }
        let tail = &text[at + 1..];
        if let Some((id, name)) = agents.iter().find(|(_, name)| {
            tail.get(..name.len())
                .is_some_and(|s| equal_fold(s, name))
                && !tail.as_bytes().get(name.len()).is_some_and(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')
                })
        }) {
            if seen.insert(id) {
                mentions.push(json!({"id":id,"name":name}));
            }
        }
    }
    Ok(mentions)
}

fn equal_fold(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        return left.eq_ignore_ascii_case(right);
    }
    regex::RegexBuilder::new(&format!(r"\A{}\z", regex::escape(right)))
        .case_insensitive(true)
        .build()
        .is_ok_and(|pattern| pattern.is_match(left))
}

pub(in crate::gateway) struct TellJob {
    home: PathBuf,
    turns: Dispatcher,
    logs: std::sync::Arc<crate::state::obs::runtime::Runtime>,
    op: String,
    name: String,
}

pub(in crate::gateway) fn mcp_tell(
    g: &mut Gateway,
    actor: &mcp::Actor,
    input: Value,
) -> Result<TellJob, String> {
    let chat = &actor.chat;
    if chat.is_empty() {
        return Err("tell_agent works from a chat".into());
    }
    let text = input["text"].as_str().unwrap_or_default().trim();
    if text.is_empty() || text.len() > 60 << 10 {
        return Err("text is required and must stay under 60 KiB".into());
    }
    if !actor.owner {
        return Err("ask the gateway owner to send the Crew message from their own chat".into());
    }
    let account = text_param(&actor.incarnation);
    let mut refused = String::new();
    let prepared = transaction(g.db, true, |db| {
        let source = rows(db, "SELECT coalesce(nullif(title,''),name),node_id FROM sessions
            WHERE id=? AND node_id=(SELECT node_id FROM local_node WHERE id=1) AND archived_at=0 AND crew_link=''
            AND json_extract(started_by,'$.incarnation')=? AND json_extract(started_by,'$.user')=?",
            &[&text_param(chat), &account, &text_param(&actor.email)], 2,
            |r| Ok((db_string(r)?,db_string(r)?)))?.pop().ok_or(NOT_FOUND)?;
        let wanted = input["agent"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .trim_start_matches('@');
        let owned = rows(
            db,
            "SELECT id,coalesce(json_extract(spec,'$.name'),'') FROM crew_agents WHERE account=?
            AND coalesce(json_extract(spec,'$.retired_at'),0)=0 ORDER BY created_at,id",
            &[&account],
            2,
            |r| Ok((db_string(r)?, db_string(r)?)),
        )?;
        let mut matches = owned
            .iter()
            .filter(|(id, name)| id == wanted || equal_fold(name, wanted));
        let Some((id, name)) = matches.next() else {
            let names = owned
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            refused = format!("no active Crew agent {wanted:?}; use the ID from the @mention guidance for an active agent ({names})");
            return Err(INVALID);
        };
        if matches.next().is_some() {
            refused = format!("more than one Crew agent is called {wanted:?}; pass its ID from the @mention guidance");
            return Err(write::CONFLICT);
        }
        let mention = rows(db, "SELECT coalesce('queue:'||nullif(json_extract(e.body,'$.payload.queueId'),''),'seq:'||e.seq)
            FROM conversation_events e, json_each(e.body,'$.payload.mentions') m WHERE e.session_id=?
            AND e.kind IN ('prompt','queued_prompt') AND json_extract(e.body,'$.payload.from') IS NULL
            AND CASE WHEN m.type='object' THEN json_extract(m.value,'$.id') END=? ORDER BY e.seq DESC LIMIT 1", &[&text_param(chat),&text_param(id)], 1, db_string)?.pop();
        let Some(mention) = mention else {
            refused = format!("ask the person to name @{name} in their own message in this chat before using tell_agent");
            return Err(NOT_FOUND);
        };
        let key = saved_sessions::escape_json(
            &json!([actor.incarnation, chat, id, mention, text]).to_string(),
        );
        let digest = Sha256::digest(key.as_bytes());
        let digest: String = digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let op = format!("tell-{digest}");
        if let Some(prior) = post(db, &op)? {
            if prior.chat != *chat || prior.agent != *id {
                return Err(write::CONFLICT);
            }
            return Ok((op, name.clone()));
        }
        let label = source
            .0
            .replace(['[', ']', '@'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let title = if label.is_empty() {
            "From a chat"
        } else {
            &label
        };
        let label = if label.is_empty() { chat } else { &label };
        let message = format!("{text}\n\nFrom [{label}](/sessions/{}/{chat})", source.1);
        if saved_sessions::escape_json(&json!({"text":message}).to_string()).len() > 64 << 10 {
            refused =
                "the Crew post exceeds 64 KiB after encoding; shorten the message and try again"
                    .into();
            return Err(INVALID);
        }
        let thread = rows(db, "SELECT h.id FROM crew_threads h JOIN crew_members m ON m.account=h.account AND m.thread_id=h.id
            WHERE h.account=?1 AND m.agent_id=?2 AND json_type(m.spec,'$.active')='true' AND coalesce(json_extract(h.spec,'$.archived_at'),0)=0
            ORDER BY EXISTS(SELECT 1 FROM crew_items b WHERE b.account=h.account AND b.thread_id=h.id AND b.kind='build'
                AND json_extract(b.body,'$.session_id')=?3) DESC,
                max(h.created_at,coalesce((SELECT i.at FROM crew_items i WHERE i.account=h.account AND i.thread_id=h.id
                    AND NOT(i.author_kind='system' AND i.kind='notice' AND i.op_id GLOB 'queued-follow-up:*') ORDER BY i.seq DESC LIMIT 1),0)) DESC,
                h.created_at DESC,h.id LIMIT 1", &[&account, &text_param(id), &text_param(chat)], 1, db_string)?.pop();
        let thread = match thread {
            Some(thread) => thread,
            None => write::new_agent_thread(db, &account, title.into(), id)?,
        };
        let stored_actor =
            json!({"kind":actor.kind,"account":true,"incarnation":actor.incarnation,"user":actor.email});
        write::mutate(db, &[b"INSERT INTO crew_tell_posts(op_id,chat_id,thread_id,agent_id,actor,text) VALUES(?,?,?,?,?,?) ON CONFLICT(op_id) DO NOTHING",
            &text_param(&op), &text_param(chat), &text_param(&thread), &text_param(id), &write::json_param(&stored_actor)?, &text_param(&message)])?;
        Ok((op, name.clone()))
    });
    let (op, name) = prepared.map_err(|_| {
        if refused.is_empty() {
            "could not confirm the Crew post; retry the same tell_agent call".into()
        } else {
            refused
        }
    })?;
    Ok(TellJob {
        home: g.archive.home.to_owned(),
        turns: g.turns.clone(),
        logs: g.logs.hook.logs(),
        op,
        name,
    })
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Actor {
    user: String,
    incarnation: String,
}

struct Post {
    chat: String,
    thread: String,
    agent: String,
    actor: String,
    text: String,
    seq: i64,
    failure: i64,
}

fn post(db: &mut Handle, op: &str) -> Result<Option<Post>, Failure> {
    Ok(rows(db, "SELECT chat_id,thread_id,agent_id,actor,text,seq,failure FROM crew_tell_posts WHERE op_id=?", &[&text_param(op)], 7,
        |r| Ok(Post { chat:db_string(r)?,thread:db_string(r)?,agent:db_string(r)?,actor:db_string(r)?,text:db_string(r)?,seq:take_integer(r)?,failure:take_integer(r)? }))?.pop())
}

impl TellJob {
    pub(in crate::gateway) fn finish(self) -> Result<Value, String> {
        let mut db = sessions::connection().map_err(|_| "could not open Crew post store")?;
        let post = post(&mut db, &self.op)
            .map_err(|e| e.1)?
            .ok_or("Crew post unavailable")?;
        let mut out = json!({"agent":self.name,"thread_id":post.thread,"link":format!("agentpack://agents/t/{}",post.thread),"status":"posted"});
        match deliver(&mut db, &self.home, &self.turns, &self.op, &post) {
            Ok(seq) => out["seq"] = json!(seq),
            Err((502..=504, _)) => {
                out["status"] = json!("queued");
                out["message"] = json!("The thread's gateway is unavailable. The message will be delivered when it reconnects.");
            }
            Err((_, reason)) => {
                replication::failure(&self.logs, "crew.tell_agent", reason);
                return Err(reason.into());
            }
        }
        Ok(out)
    }
}

pub(super) fn retry(
    db: &mut Handle,
    home: &Path,
    turns: &Dispatcher,
    logs: &crate::state::obs::runtime::Runtime,
) -> Result<(), Failure> {
    let ops = rows(
        db,
        "SELECT op_id FROM crew_tell_posts WHERE seq=0 AND failure=0 ORDER BY op_id",
        &[],
        1,
        db_string,
    )?;
    for op in ops {
        if let Some(post) = post(db, &op)? {
            if let Err((_, msg)) = deliver(db, home, turns, &op, &post) {
                replication::failure(logs, "crew.retry_post", msg);
            }
        }
    }
    Ok(())
}

fn deliver(
    db: &mut Handle,
    home: &Path,
    turns: &Dispatcher,
    op: &str,
    post: &Post,
) -> Result<i64, Failure> {
    if post.seq != 0 {
        return Ok(post.seq);
    }
    if post.failure != 0 {
        return Err(rejection(post.failure as u16));
    }
    let actor: Actor = decode(&post.actor).map_err(|_| crew_failure())?;
    let account = text_param(&actor.incarnation);
    let local = write::local_node(db)?;
    let result = (|| {
        if integer_query(db,b"SELECT EXISTS(SELECT 1 FROM users WHERE email=? AND incarnation=? AND role='owner' AND disabled=0)",
            &[&text_param(&actor.user), &account]).map_err(|_| crew_failure())? != Some(1) { return Err((403,"Crew post account unavailable")); }
        let owner = thread(db, &account, &text_param(&post.thread))?.node_id;
        let payload = json!({"op_id":op,"text":post.text,"to":[post.agent]}).to_string();
        if owner.is_empty() || owner == local {
            return steer::post_local(db, home, turns, &account, &post.thread, payload.as_bytes())
                .map(|result| result.item.seq);
        }
        let address = mesh::resolve(db)(&owner).ok_or(write::OFFLINE)?;
        let segment =
            percent_encoding::utf8_percent_encode(&post.thread, percent_encoding::NON_ALPHANUMERIC);
        let mut response = lifecycle::local_client(Duration::from_secs(10))
            .post(format!("http://{address}/api/crew/threads/{segment}/items"))
            .header("Content-Type", "application/json")
            .header("X-Agentpack-User", actor.user)
            .header("X-Agentpack-Incarnation", actor.incarnation)
            .send(payload.as_bytes())
            .map_err(|_| write::OFFLINE)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(rejection(status));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(128 << 10)
            .read_to_vec()
            .map_err(|_| write::OFFLINE)?;
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v["item"]["seq"].as_i64())
            .filter(|seq| *seq > 0)
            .ok_or_else(crew_failure)
    })();
    let (seq, status) = match result {
        Ok(seq) => (seq, 0),
        Err((status @ (400 | 401 | 403 | 404 | 409 | 413 | 422), _)) => (0, i64::from(status)),
        Err(err) => return Err(err),
    };
    write::mutate(db, &[b"UPDATE crew_tell_posts SET seq=?,failure=?,actor='',text='' WHERE op_id=? AND seq=0 AND (failure=0 OR ?>0)",
        &integer(seq), &integer(status), &text_param(op), &integer(seq)])?;
    if seq == 0 {
        Err(rejection(status as u16))
    } else {
        Ok(seq)
    }
}

fn rejection(status: u16) -> Failure {
    (status, match status {
        401 | 403 => "the gateway refused this account; check the owner's sign-in and mesh access",
        404 | 409 => "the Crew agent or thread is unavailable for new posts; check the thread and ask the person to mention the agent again",
        400 | 413 | 422 => "the Crew thread refused the post; shorten the message or check its contents and try again",
        502..=504 => "Crew thread gateway unavailable",
        _ => "could not confirm the Crew post; retry the same tell_agent call",
    })
}
